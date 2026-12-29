//! The per-job supervisor: runs the command and records everything about it.
//!
//! The `outwait` binary becomes a supervisor when started as `outwait __supervise <job-dir>`
//! (see [`crate::job::start`]). It then calls [`detach`] and [`run`]. [`run`]:
//!
//! 1. takes the job directory's lock and holds it until it returns;
//! 2. starts the command from `meta.json` in its own process group, with its standard streams
//!    on a terminal, pipes or both ([`IoMode`]);
//! 3. writes the [`Handshake`] line, so the launcher can return;
//! 4. appends everything the command prints to the output log;
//! 5. when the command exits, records the exit in `events.jsonl` and then in `exit.json`, with
//!    any processes it left behind;
//! 6. keeps recording until the output is closed and none of the job's processes is left
//!    (stopping them first with `--reap`), then records `drained` and lets go of the lock.
//!
//! On Linux the supervisor is a child subreaper, so processes that leave the command's process
//! group are still found. See
//! [ADR 0011](https://github.com/brianporeilly/outwait/blob/main/docs/explanation/decisions/0011-a-job-ends-twice.md),
//! [ADR 0014](https://github.com/brianporeilly/outwait/blob/main/docs/explanation/decisions/0014-stdout-is-a-terminal-by-default.md)
//! and [ADR 0002](https://github.com/brianporeilly/outwait/blob/main/docs/explanation/decisions/0002-daemonless-per-job-supervisor.md).

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use rustix::process::Signal;

use crate::job::{
    ErrorInfo, Event, EventLine, ExitRecord, Handshake, IoMode, JOB_SCHEMA_VERSION, JobDir,
    JobError, Lingering, Meta, Resources, files, fsutil, tree,
};
use crate::log::{LogWriter, Stream, WriterOptions};
use crate::sys::pty::{self, Pty};
use crate::sys::wait::wait;
use crate::usage::Sampler;

/// Bytes read from a pipe at a time.
const READ_SIZE: usize = 64 * 1024;
/// Chunks queued between the pipe readers and the log writer (bounds memory if the disk stalls).
const QUEUE_LEN: usize = 64;
/// After the command exits, how long to wait for its pipes to close before recording the exit
/// with its output still open.
const SETTLE: Duration = Duration::from_millis(50);
/// The longest that wait gets when no process of the job is left (see `Supervised::run`).
const SETTLE_LIMIT: Duration = Duration::from_secs(1);
/// After the command exits, how often to look whether its processes are gone.
const TICK: Duration = Duration::from_millis(250);
/// With `--reap`, how long after `SIGTERM` to send `SIGKILL`.
const REAP_KILL_AFTER: Duration = Duration::from_secs(5);
/// Set for a command that writes to a terminal, unless the job sets them itself: a capable
/// terminal, but no pagers, which would wait for a key.
const TERMINAL_ENV: [(&str, &str); 3] = [
    ("TERM", "xterm-256color"),
    ("PAGER", "cat"),
    ("GIT_PAGER", "cat"),
];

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
    tree::become_subreaper();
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
    let log = LogWriter::create(
        &dir.file(files::LOG),
        WriterOptions {
            segment_size: meta.segment_size,
            max_log: meta.max_log,
        },
    )?;

    let Spawned {
        mut child,
        terminal,
        io,
    } = match spawn(&meta) {
        Ok(spawned) => spawned,
        Err(message) => {
            let error = ErrorInfo::new("spawn_failed", message);
            let exit = ExitRecord::failed(error.clone(), started.elapsed(), fsutil::now_unix_ms());
            finish(dir, &mut events, &exit)?;
            events.append(&Event::Drained {
                unix_ms: fsutil::now_unix_ms(),
            })?;
            send(&Handshake::Failed { error });
            return Ok(exit);
        }
    };
    let pid = child.id();
    let unix_ms = fsutil::now_unix_ms();
    events.append(&Event::Started {
        unix_ms,
        // Until the child is waited for, its pid can't be reused.
        identity: tree::identity(pid),
        pid,
        supervisor_pid: std::process::id(),
        io: Some(io),
    })?;
    send(&Handshake::Running { pid });

    let (sender, messages) = mpsc::sync_channel(QUEUE_LEN);
    let mut threads = Vec::new();
    let mut open_pipes = 0;
    let slave = terminal.map(|Pty { master, slave }| {
        let sender = sender.clone();
        let stream = if io == IoMode::Pty {
            Stream::Pty
        } else {
            Stream::Stdout
        };
        open_pipes += 1;
        threads.push(thread::spawn(move || {
            pump(master, stream, started, &sender);
        }));
        slave
    });
    if let Some(stdout) = child.stdout.take() {
        let sender = sender.clone();
        open_pipes += 1;
        threads.push(thread::spawn(move || {
            pump(stdout, Stream::Stdout, started, &sender);
        }));
    }
    if let Some(stderr) = child.stderr.take() {
        let sender = sender.clone();
        open_pipes += 1;
        threads.push(thread::spawn(move || {
            pump(stderr, Stream::Stderr, started, &sender);
        }));
    }
    {
        let sender = sender.clone();
        threads.push(thread::spawn(move || {
            let exited = wait(pid);
            // Held until now because macOS can discard output still in the terminal when the
            // command closes it last. Closing it here lets the reader see the end.
            drop(slave);
            let _ = sender.send(Message::Exited(exited));
        }));
    }
    // `sender` stays alive, so the channel never disconnects and every wait below is bounded
    // by a timeout or by a message that is sure to come.

    let mut job = Supervised {
        dir,
        events,
        log,
        log_failed: false,
        started,
        command: pid,
        reap_after: meta.reap_after_ms.map(Duration::from_millis),
        open_pipes,
        sampler: Sampler::start(pid),
    };
    let exit = job.run(&messages)?;
    drop(sender);
    for thread in threads {
        if thread.join().is_err() {
            tracing::error!("a supervisor thread panicked");
        }
    }
    Ok(exit)
}

/// A command that was started.
struct Spawned {
    child: Child,
    /// The terminal it writes to, if any.
    terminal: Option<Pty>,
    /// How its streams are really connected.
    io: IoMode,
}

/// How long the agent harness lets a shell line run, for waits. Nothing limits a job, so the command
/// doesn't inherit it.
const SHELL_TIMEOUT_ENV: &str = "OUTWAIT_SHELL_TIMEOUT";

/// Starts the job's command; the error is a message for the user.
fn spawn(meta: &Meta) -> Result<Spawned, String> {
    let (program, args) = meta.argv.split_first().ok_or("no command to run")?;
    let (io, terminal) = open_terminal(meta.io, pty::open)
        .map_err(|error| format!("cannot open a pseudo-terminal for `{program}`: {error}"))?;
    let failed = |error: io::Error| format!("cannot run `{program}`: {error}");
    let slave = || -> Result<Stdio, String> {
        match &terminal {
            Some(terminal) => terminal
                .slave
                .try_clone()
                .map(|fd: OwnedFd| fd.into())
                .map_err(failed),
            None => Ok(Stdio::piped()),
        }
    };
    let mut command = Command::new(program);
    command.args(args).current_dir(&meta.cwd);
    if terminal.is_some() {
        command.envs(TERMINAL_ENV);
    }
    let (set, remove) = meta.color_env.variables();
    for name in remove {
        command.env_remove(name);
    }
    command.envs(set.iter().copied());
    command.env_remove(SHELL_TIMEOUT_ENV);
    command.envs(&meta.env).stdout(slave()?);
    // Either way it leads its own process group, so the whole tree can be signalled at once.
    if io == IoMode::Pty {
        command.stdin(slave()?).stderr(slave()?);
        pty::control_terminal(&mut command);
    } else {
        command
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .process_group(0);
    }
    let child = command.spawn().map_err(failed)?;
    // Dropping `command` closes the supervisor's copies of the terminal.
    Ok(Spawned {
        child,
        terminal,
        io,
    })
}

/// Opens the terminal `wanted` needs. Without one, `hybrid` becomes `pipes`: a sandbox that
/// forbids terminals shouldn't stop jobs that didn't ask for one.
fn open_terminal(
    wanted: IoMode,
    open: impl FnOnce() -> io::Result<Pty>,
) -> io::Result<(IoMode, Option<Pty>)> {
    if wanted == IoMode::Pipes {
        return Ok((wanted, None));
    }
    match open() {
        Ok(terminal) => Ok((wanted, Some(terminal))),
        Err(error) if wanted == IoMode::Hybrid => {
            tracing::warn!(%error, "cannot open a pseudo-terminal; using pipes");
            Ok((IoMode::Pipes, None))
        }
        Err(error) => Err(error),
    }
}

/// What the supervisor threads report to the main loop.
enum Message {
    Chunk(Chunk),
    /// A pipe or the terminal reached end of file.
    Closed,
    /// The command exited.
    Exited(io::Result<(ExitStatus, Resources)>),
}

struct Supervised<'a> {
    dir: &'a JobDir,
    events: EventLog,
    log: LogWriter,
    log_failed: bool,
    started: Instant,
    command: u32,
    reap_after: Option<Duration>,
    open_pipes: usize,
    sampler: Sampler,
}

/// The command has exited; its exit is recorded once the pipes close, or once `SETTLE` passes
/// with processes left, or `SETTLE_LIMIT` passes without.
struct Pending {
    status: ExitStatus,
    usage: Resources,
    elapsed: Duration,
    ended_unix_ms: u64,
    settle_until: Instant,
    settle_limit: Instant,
}

impl Supervised<'_> {
    /// Records output until the command exits (recording its exit), then until the output
    /// is closed and none of its processes is left (recording `drained`).
    fn run(&mut self, messages: &mpsc::Receiver<Message>) -> Result<ExitRecord, JobError> {
        let mut pending: Option<Pending> = None;
        let mut exit: Option<(ExitRecord, Instant)> = None;
        let mut reaped = Reaped::None;
        let mut next_check = Instant::now();
        loop {
            let now = Instant::now();
            let message = match (&pending, &exit) {
                (Some(pending), _) => receive(
                    messages,
                    pending.settle_until.saturating_duration_since(now),
                ),
                (None, None) => messages.recv().ok(),
                (None, Some(_)) => receive(messages, next_check.saturating_duration_since(now)),
            };
            match message {
                Some(Message::Chunk(chunk)) => self.append(&chunk)?,
                Some(Message::Closed) => {
                    self.open_pipes -= 1;
                    next_check = Instant::now();
                }
                Some(Message::Exited(exited)) => {
                    let (status, mut usage) = exited.map_err(JobError::io(self.dir.path()))?;
                    usage.peak_rss_bytes = usage.peak_rss_bytes.max(self.sampler.peak());
                    pending = Some(Pending {
                        status,
                        usage,
                        elapsed: self.started.elapsed(),
                        ended_unix_ms: fsutil::now_unix_ms(),
                        settle_until: Instant::now() + SETTLE,
                        settle_limit: Instant::now() + SETTLE_LIMIT,
                    });
                }
                None => {}
            }

            let now = Instant::now();
            if let Some(done) = &mut pending
                && (self.open_pipes == 0 || now >= done.settle_until)
            {
                let members = self.members();
                // With no process left, the pipes are at end of file and a pipe reader is
                // just slow to see it; keep waiting a little rather than report open output.
                if self.open_pipes > 0 && members.is_empty() && now < done.settle_limit {
                    done.settle_until = now + SETTLE;
                } else if let Some(done) = pending.take() {
                    exit = Some((self.record_exit(&done, members)?, now));
                    next_check = now;
                }
            }
            let Some((record, exited_at)) = &exit else {
                continue;
            };
            if now < next_check {
                continue;
            }
            next_check = now + TICK;
            tree::reap_orphans();
            let members =
                tree::members(self.command, Some(std::process::id())).unwrap_or_else(|error| {
                    tracing::warn!(%error, "cannot list the job's processes");
                    Vec::new()
                });
            if self.open_pipes == 0 && members.is_empty() {
                self.events.append(&Event::Drained {
                    unix_ms: fsutil::now_unix_ms(),
                })?;
                return Ok(record.clone());
            }
            if let Some(after) = self.reap_after
                && !members.is_empty()
            {
                reaped = self.reap(reaped, *exited_at + after, &members)?;
            }
        }
    }

    fn append(&mut self, chunk: &Chunk) -> Result<(), JobError> {
        if let Err(error) = self.log.append(chunk.stream, chunk.ts_ns, &chunk.bytes) {
            tracing::error!(%error, "cannot write the output log");
            // Keep draining the pipes so the command never blocks on a full pipe.
            if !self.log_failed {
                self.log_failed = true;
                self.events.append(&Event::LogError {
                    unix_ms: fsutil::now_unix_ms(),
                    error: ErrorInfo::new(error.code(), error.to_string()),
                })?;
            }
        }
        Ok(())
    }

    /// The job's live processes, after reaping the zombies the supervisor inherited.
    fn members(&self) -> Vec<u32> {
        tree::reap_orphans();
        tree::members(self.command, Some(std::process::id())).unwrap_or_else(|error| {
            tracing::warn!(%error, "cannot list the job's processes");
            Vec::new()
        })
    }

    fn record_exit(&mut self, done: &Pending, pids: Vec<u32>) -> Result<ExitRecord, JobError> {
        let output_open = self.open_pipes > 0;
        let mut exit = ExitRecord::from_status(done.status, done.elapsed, done.ended_unix_ms);
        exit.lingering =
            (!pids.is_empty() || output_open).then_some(Lingering { pids, output_open });
        exit.usage = Some(done.usage);
        exit.killed = self.dir.file(files::KILL).exists();
        finish(self.dir, &mut self.events, &exit)?;
        Ok(exit)
    }

    /// `--reap`: `SIGTERM` once `due`, `SIGKILL` `REAP_KILL_AFTER` later.
    fn reap(&mut self, reaped: Reaped, due: Instant, members: &[u32]) -> Result<Reaped, JobError> {
        let now = Instant::now();
        let (signal, next) = match reaped {
            Reaped::None if now >= due => (Signal::TERM, Reaped::Term(now)),
            Reaped::Term(at) if now >= at + REAP_KILL_AFTER => (Signal::KILL, Reaped::Kill),
            other => return Ok(other),
        };
        tree::signal(self.command, members, signal);
        self.events.append(&Event::Reaped {
            unix_ms: fsutil::now_unix_ms(),
            signal: signal.as_raw(),
            pids: members.to_vec(),
        })?;
        Ok(next)
    }
}

#[derive(Debug, Clone, Copy)]
enum Reaped {
    None,
    Term(Instant),
    Kill,
}

/// Waits up to `timeout` for a message.
fn receive(messages: &mpsc::Receiver<Message>, timeout: Duration) -> Option<Message> {
    messages.recv_timeout(timeout).ok()
}

/// Records the exit: the event first, so `events.jsonl` is complete once `exit.json` exists.
fn finish(dir: &JobDir, events: &mut EventLog, exit: &ExitRecord) -> Result<(), JobError> {
    events.append(&Event::Exited {
        unix_ms: exit.ended_unix_ms,
        exit_code: exit.exit_code,
        signal: exit.signal,
        error: exit.error.clone(),
        lingering: exit.lingering.clone(),
        killed: exit.killed,
        usage: exit.usage,
    })?;
    fsutil::write_json_atomic(&dir.file(files::EXIT), exit)
}

struct Chunk {
    stream: Stream,
    ts_ns: u64,
    bytes: Vec<u8>,
}

fn pump(mut source: impl Read, stream: Stream, started: Instant, sink: &mpsc::SyncSender<Message>) {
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
                if sink.send(Message::Chunk(chunk)).is_err() {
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
    let _ = sink.send(Message::Closed);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_hybrid_falls_back_to_pipes() {
        let refuse = || Err(io::Error::from(io::ErrorKind::PermissionDenied));
        let (io, terminal) = open_terminal(IoMode::Hybrid, refuse).unwrap();
        assert_eq!(io, IoMode::Pipes);
        assert!(terminal.is_none());
        assert!(open_terminal(IoMode::Pty, refuse).is_err());
        let (io, _) = open_terminal(IoMode::Pipes, refuse).unwrap();
        assert_eq!(io, IoMode::Pipes);
    }
}
