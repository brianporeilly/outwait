//! Job directories: where a job's command, output, events and exit status live.
//!
//! The layout is a versioned contract, described in the
//! [job directory reference](https://github.com/brianporeilly/outwait/blob/main/docs/reference/job-directory.md).
//! [`create`] makes a directory and its `meta.json`; [`start`] does that and launches a detached
//! supervisor ([`crate::supervisor`]) for it; [`JobDir::state`] tells running, finished and lost
//! jobs apart.

mod find;
pub(crate) mod fsutil;
mod ids;
mod kill;
mod records;
mod store;
pub(crate) mod tree;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs::{File, TryLockError};
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

pub use find::{Found, MIN_SHORT_ID_LEN, find, find_in, project_of};
pub use ids::{MAX_NAME_LEN, validate_name, validate_tag};
pub use kill::{KillOptions, KillReport, Signal, kill};
pub use records::{
    ColorEnv, ErrorInfo, Event, EventLine, ExitRecord, Handshake, IoMode, JOB_SCHEMA_VERSION,
    KillRequest, Lingering, Meta, Resources,
};
pub use store::{GcOptions, GcReport, Removed, Usage, gc, list};

use crate::log::{LogError, WriterOptions};

/// Environment variable naming the state directory.
pub const STATE_DIR_ENV: &str = "OUTWAIT_DIR";
/// Subdirectory of the state directory that holds one directory per job.
pub const JOBS_DIR: &str = "jobs";
/// The hidden subcommand that turns the `outwait` binary into a supervisor.
pub const SUPERVISE_SUBCOMMAND: &str = "__supervise";

/// File names inside a job directory.
pub mod files {
    /// What to run; written before the supervisor starts.
    pub const META: &str = "meta.json";
    /// How the job ended; present once it has.
    pub const EXIT: &str = "exit.json";
    /// One JSON object per line: started, exited, errors.
    pub const EVENTS: &str = "events.jsonl";
    /// Locked by the supervisor for as long as it runs.
    pub const LOCK: &str = "lock";
    /// The output log segments.
    pub const LOG: &str = "log";
    /// The supervisor's own diagnostics (its stderr).
    pub const SUPERVISOR_LOG: &str = "supervisor.log";
    /// Written by `outwait kill` before it signals a running command.
    pub const KILL: &str = "kill.json";
}

/// An error creating, starting or inspecting a job.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum JobError {
    /// The file system refused an operation.
    #[error("cannot access {}: {source}", path.display())]
    Io {
        /// The file or directory involved.
        path: PathBuf,
        /// The underlying error.
        source: io::Error,
    },
    /// A job file isn't valid JSON of the expected shape.
    #[error("{} is not a valid job file: {source}", path.display())]
    Json {
        /// The file.
        path: PathBuf,
        /// The parse error.
        source: serde_json::Error,
    },
    /// A job file uses a schema version this build can't read.
    #[error("{} uses job schema version {version}, which this outwait can't read", path.display())]
    UnsupportedVersion {
        /// The file.
        path: PathBuf,
        /// The version found.
        version: u32,
    },
    /// The output log failed.
    #[error(transparent)]
    Log(#[from] LogError),
    /// None of `OUTWAIT_DIR`, `XDG_STATE_HOME` and `HOME` is set.
    #[error("no state directory: set OUTWAIT_DIR or HOME")]
    NoStateDir,
    /// A job name doesn't follow the rules of [`validate_name`].
    #[error(
        "invalid job name `{name}`: use 1 to {MAX_NAME_LEN} letters, digits, `_`, `.` or `-`, starting with a letter or digit"
    )]
    InvalidName {
        /// The rejected name.
        name: String,
    },
    /// A tag doesn't follow the rules of [`validate_tag`].
    #[error(
        "invalid tag `{tag}`: use 1 to {MAX_NAME_LEN} letters, digits, `_`, `.` or `-`, starting with a letter or digit"
    )]
    InvalidTag {
        /// The rejected tag.
        tag: String,
    },
    /// The command to run is empty.
    #[error("no command to run")]
    EmptyCommand,
    /// An argument, path or variable isn't valid UTF-8, which job files can't store yet.
    #[error("{what} is not valid UTF-8")]
    NotUtf8 {
        /// Which value.
        what: String,
    },
    /// The job directory already has a supervisor (or had one).
    #[error("{} already has a supervisor", path.display())]
    AlreadySupervised {
        /// The job directory.
        path: PathBuf,
    },
    /// The command couldn't be started; the job is recorded as failed.
    #[error("job {id}: {message}")]
    Spawn {
        /// The job id.
        id: String,
        /// Why.
        message: String,
    },
    /// The start of a short id fits several jobs.
    #[error("`{start}` is the start of several short ids: {}", matching.join(", "))]
    Ambiguous {
        /// The start looked up.
        start: String,
        /// The short ids it fits, with the job ids, newest first.
        matching: Vec<String>,
    },
    /// No job has this id or name, or a short id that starts like this.
    #[error("no job `{id}`")]
    NotFound {
        /// The id or name looked up.
        id: String,
    },
    /// The job's processes couldn't be listed (`/proc` on Linux, `ps` elsewhere).
    #[error("cannot list processes: {source}")]
    ProcessList {
        /// The underlying error.
        source: io::Error,
    },
    /// The supervisor failed before the command started; the job is recorded as failed.
    #[error("job {id}: the supervisor failed: {message}")]
    SupervisorFailed {
        /// The job id.
        id: String,
        /// Why.
        message: String,
    },
}

impl JobError {
    /// A stable, `snake_case` identifier for the error, for JSON output.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Io { .. } => "job_io",
            Self::Json { .. } => "job_bad_json",
            Self::UnsupportedVersion { .. } => "job_unsupported_version",
            Self::Log(error) => error.code(),
            Self::NoStateDir => "no_state_dir",
            Self::InvalidName { .. } => "invalid_name",
            Self::InvalidTag { .. } => "invalid_tag",
            Self::EmptyCommand => "empty_command",
            Self::NotUtf8 { .. } => "not_utf8",
            Self::AlreadySupervised { .. } => "already_supervised",
            Self::Spawn { .. } => "spawn_failed",
            Self::ProcessList { .. } => "process_list_failed",
            Self::NotFound { .. } => "job_not_found",
            Self::Ambiguous { .. } => "ambiguous_id",
            Self::SupervisorFailed { .. } => "supervisor_failed",
        }
    }

    pub(crate) fn io(path: &Path) -> impl FnOnce(io::Error) -> Self + '_ {
        move |source| Self::Io {
            path: path.into(),
            source,
        }
    }

    pub(crate) fn json(path: &Path) -> impl FnOnce(serde_json::Error) -> Self + '_ {
        move |source| Self::Json {
            path: path.into(),
            source,
        }
    }
}

/// Where job state lives: `$OUTWAIT_DIR`, else `$XDG_STATE_HOME/outwait`, else
/// `$HOME/.local/state/outwait`.
///
/// # Errors
///
/// [`JobError::NoStateDir`] if none of those variables is usable.
pub fn state_dir() -> Result<PathBuf, JobError> {
    state_dir_from(|key| std::env::var_os(key))
}

fn state_dir_from(var: impl Fn(&str) -> Option<OsString>) -> Result<PathBuf, JobError> {
    let set = |key| {
        var(key)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    if let Some(dir) = set(STATE_DIR_ENV) {
        return Ok(dir);
    }
    // The XDG spec says relative paths are invalid and must be ignored.
    if let Some(dir) = set("XDG_STATE_HOME").filter(|dir| dir.is_absolute()) {
        return Ok(dir.join("outwait"));
    }
    if let Some(home) = set("HOME") {
        return Ok(home.join(".local/state/outwait"));
    }
    Err(JobError::NoStateDir)
}

/// What to run.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct JobSpec {
    /// The command and its arguments.
    pub argv: Vec<OsString>,
    /// Working directory; made absolute when the job is created.
    pub cwd: PathBuf,
    /// The directory the job is started from, if it isn't `cwd`: [`find_in`] finds the job from there
    /// too.
    pub started_from: Option<PathBuf>,
    /// Variables to set for the command on top of the inherited environment.
    pub env: Vec<(OsString, OsString)>,
    /// Optional name; the id becomes `<name>-<n>`.
    pub name: Option<String>,
    /// Whether `name` was made from the command, so that [`gc`] treats the job as one without a name.
    pub name_from_command: bool,
    /// Tags to find the job by, among others with the same tag.
    pub tags: BTreeSet<String>,
    /// Log segment size and cap.
    pub log: WriterOptions,
    /// With `Some`, stop processes the command leaves behind this long after it exits
    /// (`--reap`).
    pub reap: Option<Duration>,
    /// How the command's streams are connected.
    pub io: IoMode,
    /// Whether the command's environment asks it for color (`--color-env`); [`JobSpec::env`]
    /// wins.
    pub color_env: ColorEnv,
}

impl JobSpec {
    /// Runs `argv` in `cwd`, unnamed, with no extra variables, the default log limits and I/O mode.
    pub fn new(
        argv: impl IntoIterator<Item = impl Into<OsString>>,
        cwd: impl Into<PathBuf>,
    ) -> Self {
        Self {
            argv: argv.into_iter().map(Into::into).collect(),
            cwd: cwd.into(),
            started_from: None,
            env: Vec::new(),
            name: None,
            name_from_command: false,
            tags: BTreeSet::new(),
            log: WriterOptions::default(),
            reap: None,
            io: IoMode::default(),
            color_env: ColorEnv::default(),
        }
    }
}

/// A job directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobDir {
    path: PathBuf,
}

/// Where a job is in its life, derived from its files and the supervisor's lock.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum JobState {
    /// The directory exists but no supervisor has taken it yet.
    Starting,
    /// The supervisor holds the lock: the command runs, or its output is still being drained.
    Running,
    /// The command is over; `exit.json` says how. While `draining`, the supervisor is still
    /// recording output or waiting for processes the command left behind
    /// ([ADR 0011](https://github.com/brianporeilly/outwait/blob/main/docs/explanation/decisions/0011-a-job-ends-twice.md)).
    Exited {
        /// How the command ended.
        exit: ExitRecord,
        /// Whether the supervisor is still running.
        draining: bool,
    },
    /// The supervisor is gone without recording an exit (it was killed or crashed).
    Lost,
}

/// What became of the command of a [`JobState::Lost`] job, from [`JobDir::lost_command`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LostCommand {
    /// It is still running, but nothing records its output.
    Running {
        /// Its process and those in its group or below it.
        pids: Vec<u32>,
    },
    /// Neither it nor its process group is there any more. Processes that left the group
    /// can't be found.
    Gone,
    /// These processes are in its process group, but it can't be confirmed that they belong to
    /// the job.
    Unknown {
        /// The processes; empty if they couldn't be listed.
        pids: Vec<u32>,
    },
}

impl JobDir {
    /// Refers to an existing job directory; nothing is checked until it is read.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// The directory.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A file or directory inside the job directory, usually one of [`files`].
    #[must_use]
    pub fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    /// Reads `meta.json`.
    ///
    /// # Errors
    ///
    /// [`JobError::Io`] (including a missing file), [`JobError::Json`] or
    /// [`JobError::UnsupportedVersion`].
    pub fn meta(&self) -> Result<Meta, JobError> {
        let path = self.file(files::META);
        let meta: Meta = fsutil::read_json(&path)?.ok_or_else(|| {
            JobError::io(&path)(io::Error::new(io::ErrorKind::NotFound, "no meta.json"))
        })?;
        check_version(&path, meta.v)?;
        Ok(meta)
    }

    /// Reads `exit.json`; `Ok(None)` while the job hasn't ended.
    ///
    /// # Errors
    ///
    /// [`JobError::Io`], [`JobError::Json`] or [`JobError::UnsupportedVersion`].
    pub fn exit(&self) -> Result<Option<ExitRecord>, JobError> {
        let path = self.file(files::EXIT);
        let exit: Option<ExitRecord> = fsutil::read_json(&path)?;
        if let Some(exit) = &exit {
            check_version(&path, exit.v)?;
        }
        Ok(exit)
    }

    /// Works out the job's state.
    ///
    /// # Errors
    ///
    /// Any error from [`JobDir::exit`], or [`JobError::Io`] for the lock file.
    pub fn state(&self) -> Result<JobState, JobError> {
        let early_exit = self.exit()?;
        let supervised = self.supervisor_alive()?;
        let exit = match early_exit {
            Some(exit) => Some(exit),
            // The supervisor writes exit.json before it lets go of the lock, so look again
            // now that the lock is free.
            None if supervised == Some(false) => self.exit()?,
            None => None,
        };
        Ok(match (exit, supervised) {
            (Some(exit), supervised) => JobState::Exited {
                exit,
                draining: supervised == Some(true),
            },
            (None, None) => JobState::Starting,
            (None, Some(true)) => JobState::Running,
            (None, Some(false)) => JobState::Lost,
        })
    }

    /// `Some(true)` while the supervisor holds the lock, `Some(false)` once it has let go,
    /// `None` before it took it.
    fn supervisor_alive(&self) -> Result<Option<bool>, JobError> {
        let path = self.file(files::LOCK);
        let lock = match File::open(&path) {
            Ok(lock) => lock,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(JobError::io(&path)(error)),
        };
        match lock.try_lock_shared() {
            Err(TryLockError::WouldBlock) => Ok(Some(true)),
            Err(TryLockError::Error(error)) => Err(JobError::io(&path)(error)),
            Ok(()) => Ok(Some(false)),
        }
    }

    /// Reads `events.jsonl`, skipping lines it can't parse: event types from newer versions,
    /// and a last line that is still being written.
    ///
    /// # Errors
    ///
    /// [`JobError::Io`], except that a missing file reads as no events.
    pub fn events(&self) -> Result<Vec<Event>, JobError> {
        let path = self.file(files::EVENTS);
        let text = match std::fs::read(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(JobError::io(&path)(error)),
        };
        Ok(text
            .split(|&byte| byte == b'\n')
            .filter_map(|line| serde_json::from_slice::<EventLine>(line).ok())
            .filter(|line| line.v == JOB_SCHEMA_VERSION)
            .map(|line| line.event)
            .collect())
    }

    /// The command's and the supervisor's process ids, from the `started` event; `None` if
    /// the command never started.
    ///
    /// # Errors
    ///
    /// As [`JobDir::events`].
    pub fn pids(&self) -> Result<Option<(u32, u32)>, JobError> {
        Ok(self.events()?.into_iter().find_map(|event| match event {
            Event::Started {
                pid,
                supervisor_pid,
                ..
            } => Some((pid, supervisor_pid)),
            _ => None,
        }))
    }

    /// For a [`JobState::Lost`] job, whose supervisor can't tell any more: whether its command is
    /// still running.
    ///
    /// # Errors
    ///
    /// As [`JobDir::events`].
    pub fn lost_command(&self) -> Result<LostCommand, JobError> {
        let started = self.events()?.into_iter().find_map(|event| match event {
            Event::Started { pid, identity, .. } => Some((pid, identity)),
            _ => None,
        });
        let Some((command, recorded)) = started else {
            return Ok(LostCommand::Gone);
        };
        let pids = match tree::members(command, None) {
            Ok(pids) if pids.is_empty() => return Ok(LostCommand::Gone),
            Ok(pids) => pids,
            Err(error) => {
                tracing::warn!(%error, "cannot list processes");
                return Ok(LostCommand::Unknown { pids: Vec::new() });
            }
        };
        Ok(judge(
            pids,
            recorded.as_deref(),
            tree::identity(command).as_deref(),
            tree::place().as_deref(),
        ))
    }

    /// Records a failure as the job's exit, unless an exit is already recorded.
    pub(crate) fn record_failure(
        &self,
        error: ErrorInfo,
        elapsed: Duration,
    ) -> Result<ExitRecord, JobError> {
        if let Some(exit) = self.exit()? {
            return Ok(exit);
        }
        let exit = ExitRecord::failed(error, elapsed, fsutil::now_unix_ms());
        fsutil::write_json_atomic(&self.file(files::EXIT), &exit)?;
        Ok(exit)
    }
}

fn check_version(path: &Path, version: u32) -> Result<(), JobError> {
    if version == JOB_SCHEMA_VERSION {
        Ok(())
    } else {
        Err(JobError::UnsupportedVersion {
            path: path.into(),
            version,
        })
    }
}

/// Whether `pids`, found through the command's pid, are the job's: `recorded` is the command's
/// identity from when it started, `current` that of the process with its pid now, and `place` where
/// we are ([`tree::place`]).
fn judge(
    pids: Vec<u32>,
    recorded: Option<&str>,
    current: Option<&str>,
    place: Option<&str>,
) -> LostCommand {
    match (recorded, current) {
        (Some(recorded), Some(current)) if recorded == current => LostCommand::Running { pids },
        // Its pid belongs to another process now, which can't happen while its group exists.
        (Some(_), Some(_)) => LostCommand::Gone,
        // The machine or the container has restarted since.
        (Some(recorded), None) if place.is_some_and(|place| !recorded.starts_with(place)) => {
            LostCommand::Gone
        }
        _ => LostCommand::Unknown { pids },
    }
}

/// Creates a job directory under `state_dir` and writes its `meta.json`. Nothing runs yet.
///
/// # Errors
///
/// [`JobError::EmptyCommand`], [`JobError::InvalidName`], [`JobError::InvalidTag`], [`JobError::NotUtf8`] or
/// [`JobError::Io`].
pub fn create(state_dir: &Path, spec: &JobSpec) -> Result<JobDir, JobError> {
    if spec.argv.is_empty() {
        return Err(JobError::EmptyCommand);
    }
    if let Some(name) = &spec.name {
        validate_name(name)?;
    }
    for tag in &spec.tags {
        validate_tag(tag)?;
    }
    let argv = spec
        .argv
        .iter()
        .enumerate()
        .map(|(i, arg)| utf8(arg, || format!("argument {i}")))
        .collect::<Result<Vec<_>, _>>()?;
    let cwd = std::path::absolute(&spec.cwd).map_err(JobError::io(&spec.cwd))?;
    let cwd = utf8(cwd.as_os_str(), || "the working directory".to_owned())?;
    let env = spec
        .env
        .iter()
        .map(|(key, value)| {
            let key = utf8(key, || "an environment variable name".to_owned())?;
            let value = utf8(value, || format!("the value of {key}"))?;
            Ok((key, value))
        })
        .collect::<Result<BTreeMap<_, _>, JobError>>()?;

    let jobs = state_dir.join(JOBS_DIR);
    fsutil::create_dir_all(&jobs)?;
    let (id, path) = ids::allocate(&jobs, spec.name.as_deref())?;
    let short_id = if spec.name.is_some() {
        ids::random_id()
    } else {
        id.clone()
    };
    let meta = Meta {
        v: JOB_SCHEMA_VERSION,
        id,
        short_id: Some(short_id),
        name: spec.name.clone(),
        name_from_command: spec.name_from_command,
        tags: spec.tags.clone(),
        argv,
        cwd,
        // Only helps to find the job, so it isn't worth failing for.
        started_from: spec
            .started_from
            .as_ref()
            .and_then(|dir| dir.to_str().map(str::to_owned)),
        env,
        io: spec.io,
        segment_size: spec.log.segment_size,
        max_log: spec.log.max_log,
        created_unix_ms: fsutil::now_unix_ms(),
        reap_after_ms: spec
            .reap
            .map(|after| u64::try_from(after.as_millis()).unwrap_or(u64::MAX)),
        color_env: spec.color_env,
    };
    fsutil::write_json_atomic(&path.join(files::META), &meta)?;
    Ok(JobDir { path })
}

fn utf8(value: &OsStr, what: impl FnOnce() -> String) -> Result<String, JobError> {
    value
        .to_str()
        .map(str::to_owned)
        .ok_or_else(|| JobError::NotUtf8 { what: what() })
}

/// A job whose command is running under a detached supervisor.
#[derive(Debug)]
#[non_exhaustive]
pub struct Started {
    /// The job id.
    pub id: String,
    /// The job directory.
    pub dir: JobDir,
    /// Process id of the command, which is also its process group id.
    pub pid: u32,
    /// The supervisor process. It runs on its own: dropping this neither waits for nor kills
    /// it. Long-lived callers that start many jobs may wait on it to reap it.
    pub supervisor: Child,
}

/// Creates a job and starts it: launches `program __supervise <job-dir>` detached, and returns
/// once the supervisor holds the lock and the command is running.
///
/// `program` is the `outwait` binary (the running one, from [`std::env::current_exe`], in the
/// CLI).
///
/// # Errors
///
/// Any error from [`create`]; [`JobError::Spawn`] if the command can't be started, or
/// [`JobError::SupervisorFailed`] if the supervisor can't. In both of those cases the job
/// directory stays, with the error recorded in `exit.json`.
pub fn start(state_dir: &Path, spec: &JobSpec, program: &Path) -> Result<Started, JobError> {
    let dir = create(state_dir, spec)?;
    let id = dir.meta()?.id;
    let failed = |message: String| -> Result<Started, JobError> {
        dir.record_failure(
            ErrorInfo::new("supervisor_failed", message.clone()),
            Duration::ZERO,
        )?;
        Err(JobError::SupervisorFailed {
            id: id.clone(),
            message,
        })
    };

    let diagnostics = fsutil::create_new(&dir.file(files::SUPERVISOR_LOG))?;
    let spawned = Command::new(program)
        .arg(SUPERVISE_SUBCOMMAND)
        .arg(dir.path())
        // Never hand the caller's stdio to the supervisor: a harness reading our output
        // would otherwise wait for the job to end.
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(diagnostics)
        .spawn();
    let mut supervisor = match spawned {
        Ok(child) => child,
        Err(error) => return failed(format!("cannot run {}: {error}", program.display())),
    };

    let mut line = String::new();
    if let Some(stdout) = supervisor.stdout.take() {
        // A read error is handled like an empty line below.
        let _ = BufReader::new(stdout).read_line(&mut line);
    }
    match serde_json::from_str::<Handshake>(&line) {
        Ok(Handshake::Running { pid }) => Ok(Started {
            id,
            dir,
            pid,
            supervisor,
        }),
        Ok(Handshake::Failed { error }) => {
            // The supervisor exits right after reporting; reap it.
            let _ = supervisor.wait();
            if error.code == "spawn_failed" {
                Err(JobError::Spawn {
                    id,
                    message: error.message,
                })
            } else {
                Err(JobError::SupervisorFailed {
                    id,
                    message: error.message,
                })
            }
        }
        Err(_) => {
            let status = supervisor.wait().map_err(JobError::io(dir.path()))?;
            failed(format!(
                "it exited ({status}) before the command started; see {}",
                dir.file(files::SUPERVISOR_LOG).display()
            ))
        }
    }
}
