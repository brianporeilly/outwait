//! The per-job supervisor: runs the command and records everything about it.
//!
//! The `outwait` binary becomes a supervisor when started as `outwait __supervise <job-dir>`
//! (see [`crate::job::start`]). It then calls [`detach`] and [`run`]. [`run`]:
//!
//! 1. takes the job directory's lock and holds it until it returns;
//! 2. starts the command from `meta.json` in its own process group, with stdin from `/dev/null`
//!    and stdout and stderr on pipes;
//! 3. writes the [`Handshake`] line, so the launcher can return;
//! 4. appends everything the command prints to the output log, until both pipes close (which
//!    also waits for background processes that inherited them);
//! 5. records the exit in `events.jsonl` and then in `exit.json`.
//!
//! See [ADR 0002](https://github.com/brianporeilly/outwait/blob/main/docs/explanation/decisions/0002-daemonless-per-job-supervisor.md).

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Instant;

use crate::job::fsutil;
use crate::job::{
    ErrorInfo, Event, EventLine, ExitRecord, Handshake, JOB_SCHEMA_VERSION, JobDir, JobError, files,
};
use crate::log::{LogWriter, Stream, WriterOptions};

/// Bytes read from a pipe at a time.
const READ_SIZE: usize = 64 * 1024;
/// Chunks queued between the pipe readers and the log writer (bounds memory if the disk stalls).
const QUEUE_LEN: usize = 64;

/// Starts a new session, so the supervisor has no controlling terminal and isn't signalled
/// when the terminal that started the job closes or is interrupted.
///
/// Call it first thing in the supervisor process. Fails if the process already leads a process
/// group, which a process started normally by [`std::process::Command`] doesn't.
///
/// # Errors
///
/// The `setsid` error.
pub fn detach() -> io::Result<()> {
    rustix::process::setsid().map(drop).map_err(io::Error::from)
}

/// Supervises the job in `dir` until the command exits and its output is recorded.
///
/// Writes the [`Handshake`] as one JSON line to `handshake` once the command runs or has failed
/// to start; errors writing it are ignored, since the launcher may have gone away.
///
/// # Errors
///
/// [`JobError::AlreadySupervised`] if the directory already had a supervisor; otherwise only
/// errors that stopped the job from being recorded, after trying to record them as its exit.
pub fn run(dir: &Path, handshake: &mut impl Write) -> Result<ExitRecord, JobError> {
    let dir = JobDir::new(dir);
    let _lock = take_lock(&dir)?;
    let started = Instant::now();
    let mut handshake_sent = false;
    let mut send = |message: &Handshake| {
        if !handshake_sent {
            handshake_sent = true;
            let _ = write_handshake(handshake, message);
        }
    };
    let result = supervise(&dir, started, &mut send);
    match result {
        Ok(exit) => Ok(exit),
        Err(error) => {
            let info = ErrorInfo::new(error.code(), error.to_string());
            send(&Handshake::Failed {
                error: ErrorInfo::new("supervisor_failed", info.message.clone()),
            });
            dir.record_failure(info, started.elapsed())?;
            Err(error)
        }
    }
}

/// Holds the job's lock for as long as it lives.
#[derive(Debug)]
struct Lock(#[expect(dead_code, reason = "held for its lock, never read")] File);

fn take_lock(dir: &JobDir) -> Result<Lock, JobError> {
    let path = dir.file(files::LOCK);
    if path.exists() {
        return Err(JobError::AlreadySupervised {
            path: dir.path().into(),
        });
    }
    // Lock a temporary file and then rename it, so a reader never finds `lock` unlocked
    // while the supervisor is starting.
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = std::path::PathBuf::from(tmp);
    let file = match fsutil::create_new(&tmp) {
        Ok(file) => file,
        Err(JobError::Io { source, .. }) if source.kind() == io::ErrorKind::AlreadyExists => {
            return Err(JobError::AlreadySupervised {
                path: dir.path().into(),
            });
        }
        Err(error) => return Err(error),
    };
    file.lock().map_err(JobError::io(&tmp))?;
    fs::rename(&tmp, &path).map_err(JobError::io(&path))?;
    Ok(Lock(file))
}

fn supervise(
    dir: &JobDir,
    started: Instant,
    send: &mut impl FnMut(&Handshake),
) -> Result<ExitRecord, JobError> {
    let meta = dir.meta()?;
    let mut events = EventLog {
        file: fsutil::open_append(&dir.file(files::EVENTS))?,
        path: dir.file(files::EVENTS),
    };
    let mut log = LogWriter::create(
        &dir.file(files::LOG),
        WriterOptions {
            segment_size: meta.segment_size,
            max_log: meta.max_log,
        },
    )?;

    let (program, args) = meta.argv.split_first().ok_or(JobError::EmptyCommand)?;
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(&meta.cwd)
        .envs(&meta.env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Its own process group, so the whole tree can be signalled at once.
        .process_group(0);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let error = ErrorInfo::new("spawn_failed", format!("cannot run `{program}`: {error}"));
            let exit = ExitRecord::failed(error.clone(), started.elapsed(), fsutil::now_unix_ms());
            finish(dir, &mut events, &exit)?;
            send(&Handshake::Failed { error });
            return Ok(exit);
        }
    };
    let pid = child.id();
    events.append(&Event::Started {
        unix_ms: fsutil::now_unix_ms(),
        pid,
    })?;
    send(&Handshake::Running { pid });

    let (sender, chunks) = mpsc::sync_channel(QUEUE_LEN);
    let mut pumps = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        let sender = sender.clone();
        pumps.push(thread::spawn(move || {
            pump(stdout, Stream::Stdout, started, &sender);
        }));
    }
    if let Some(stderr) = child.stderr.take() {
        let sender = sender.clone();
        pumps.push(thread::spawn(move || {
            pump(stderr, Stream::Stderr, started, &sender);
        }));
    }
    drop(sender);

    let mut log_failed = false;
    for chunk in chunks {
        if let Err(error) = log.append(chunk.stream, chunk.ts_ns, &chunk.bytes) {
            tracing::error!(%error, "cannot write the output log");
            // Keep draining the pipes so the command never blocks on a full pipe.
            if !log_failed {
                log_failed = true;
                events.append(&Event::LogError {
                    unix_ms: fsutil::now_unix_ms(),
                    error: ErrorInfo::new(error.code(), error.to_string()),
                })?;
            }
        }
    }
    for pump in pumps {
        if pump.join().is_err() {
            tracing::error!("a pipe reader panicked");
        }
    }

    let status = child.wait().map_err(JobError::io(dir.path()))?;
    let exit = ExitRecord::from_status(status, started.elapsed(), fsutil::now_unix_ms());
    finish(dir, &mut events, &exit)?;
    Ok(exit)
}

/// Records the exit: the event first, so `events.jsonl` is complete once `exit.json` exists.
fn finish(dir: &JobDir, events: &mut EventLog, exit: &ExitRecord) -> Result<(), JobError> {
    events.append(&Event::Exited {
        unix_ms: exit.ended_unix_ms,
        exit_code: exit.exit_code,
        signal: exit.signal,
        error: exit.error.clone(),
    })?;
    fsutil::write_json_atomic(&dir.file(files::EXIT), exit)
}

struct Chunk {
    stream: Stream,
    ts_ns: u64,
    bytes: Vec<u8>,
}

fn pump(mut source: impl Read, stream: Stream, started: Instant, sink: &mpsc::SyncSender<Chunk>) {
    let mut buf = vec![0; READ_SIZE];
    loop {
        match source.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let chunk = Chunk {
                    stream,
                    ts_ns: u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX),
                    bytes: buf[..n].to_vec(),
                };
                if sink.send(chunk).is_err() {
                    break;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => {
                tracing::error!(%error, ?stream, "cannot read the command's output");
                break;
            }
        }
    }
}

struct EventLog {
    file: File,
    path: std::path::PathBuf,
}

impl EventLog {
    /// Appends one line with a single write, so concurrent readers never see half a line
    /// (except while the write is in progress).
    fn append(&mut self, event: &Event) -> Result<(), JobError> {
        let line = EventLine {
            v: JOB_SCHEMA_VERSION,
            event: event.clone(),
        };
        let mut bytes = serde_json::to_vec(&line).map_err(JobError::json(&self.path))?;
        bytes.push(b'\n');
        self.file
            .write_all(&bytes)
            .map_err(JobError::io(&self.path))
    }
}

fn write_handshake(out: &mut impl Write, message: &Handshake) -> io::Result<()> {
    let mut line = serde_json::to_vec(message).map_err(io::Error::other)?;
    line.push(b'\n');
    out.write_all(&line)?;
    out.flush()
}
