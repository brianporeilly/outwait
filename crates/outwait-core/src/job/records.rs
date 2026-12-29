//! The JSON files in a job directory. Each carries `"v"`, the job directory schema version.

use std::collections::{BTreeMap, BTreeSet};
use std::process::ExitStatus;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Version of the job directory files, written as `"v"` in each of them.
pub const JOB_SCHEMA_VERSION: u32 = 1;

/// How the command's standard streams are connected.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum IoMode {
    /// stdin is `/dev/null`, stdout a terminal and stderr a pipe. The terminal isn't the
    /// command's controlling terminal. The default.
    #[default]
    Hybrid,
    /// All three are one terminal, which is also the controlling terminal.
    Pty,
    /// stdin is `/dev/null`; stdout and stderr are separate pipes.
    Pipes,
}

/// Whether the command's environment asks it for color.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum ColorEnv {
    /// Leaves it to the inherited environment and to whether the output is a terminal.
    #[default]
    Default,
    /// Asks programs not to use color.
    Off,
    /// Asks programs to use color even where they don't write to a terminal.
    Force,
}

impl ColorEnv {
    /// The variables to set, and the inherited ones to remove because they say the opposite.
    pub(crate) fn variables(
        self,
    ) -> (
        &'static [(&'static str, &'static str)],
        &'static [&'static str],
    ) {
        match self {
            Self::Default => (&[], &[]),
            Self::Off => (
                &[
                    ("NO_COLOR", "1"),
                    ("CLICOLOR", "0"),
                    ("CARGO_TERM_COLOR", "never"),
                    ("TERM", "dumb"),
                ],
                &["CLICOLOR_FORCE", "FORCE_COLOR"],
            ),
            Self::Force => (
                &[
                    ("CLICOLOR", "1"),
                    ("CLICOLOR_FORCE", "1"),
                    ("FORCE_COLOR", "1"),
                    ("CARGO_TERM_COLOR", "always"),
                    ("TERM", "xterm-256color"),
                ],
                &["NO_COLOR"],
            ),
        }
    }
}

/// `meta.json`: what to run, written once before the supervisor starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Meta {
    /// Schema version, [`JOB_SCHEMA_VERSION`].
    pub v: u32,
    /// The job id, also the directory name.
    pub id: String,
    /// Random characters that no other job has: see [`Meta::short_id`].
    #[serde(default)]
    pub(crate) short_id: Option<String>,
    /// The job's name, if it has one.
    pub name: Option<String>,
    /// Whether the name was made from the command, because none was given.
    #[serde(default)]
    pub name_from_command: bool,
    /// The tags the job was started with, to find it by.
    #[serde(default)]
    pub tags: BTreeSet<String>,
    /// The command and its arguments.
    pub argv: Vec<String>,
    /// Absolute working directory of the command.
    pub cwd: String,
    /// The directory the job was started from, if that wasn't `cwd`.
    #[serde(default)]
    pub started_from: Option<String>,
    /// Variables set for the command on top of the inherited environment.
    pub env: BTreeMap<String, String>,
    /// How the command's streams should be connected; [`Event::Started`] says how they are.
    pub io: IoMode,
    /// Size at which the log starts a new segment, in bytes.
    pub segment_size: u64,
    /// Size cap of the log, in bytes.
    pub max_log: u64,
    /// When the job was created, in milliseconds since the Unix epoch.
    pub created_unix_ms: u64,
    /// With `--reap`: how long after the command exits to stop the processes it left behind,
    /// in milliseconds. `None` reports them without stopping them.
    #[serde(default)]
    pub reap_after_ms: Option<u64>,
    /// Whether the command's environment asks it for color; [`Meta::env`] wins.
    #[serde(default)]
    pub color_env: ColorEnv,
}

impl Meta {
    /// The job's short id: 8 random characters. Unlike a number, it isn't used again after the job
    /// is removed. `None` for named jobs from before short ids.
    #[must_use]
    pub fn short_id(&self) -> Option<&str> {
        // Jobs without a name have always had such an id.
        let unnamed = self.name.is_none().then_some(self.id.as_str());
        self.short_id.as_deref().or(unnamed)
    }
}

/// `exit.json`: how the job ended. Its presence means the job is over.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ExitRecord {
    /// Schema version, [`JOB_SCHEMA_VERSION`].
    pub v: u32,
    /// The command's exit code, if it exited normally.
    pub exit_code: Option<i32>,
    /// The signal number that ended the command, if a signal did.
    pub signal: Option<i32>,
    /// Whether the command dumped core.
    pub core_dumped: bool,
    /// Time from the supervisor starting the command to recording its exit.
    pub elapsed_ms: u64,
    /// When the exit was recorded, in milliseconds since the Unix epoch.
    pub ended_unix_ms: u64,
    /// Why the job ended without the command running to completion, if it did.
    pub error: Option<ErrorInfo>,
    /// What the command left behind when it exited, if anything.
    #[serde(default)]
    pub lingering: Option<Lingering>,
    /// Whether `outwait kill` stopped the command.
    #[serde(default)]
    pub killed: bool,
    /// What the command and its processes used, if it ran.
    #[serde(default)]
    pub usage: Option<Resources>,
}

/// What a job used up to its command's exit
/// ([ADR 0018](https://github.com/brianporeilly/outwait/blob/main/docs/explanation/decisions/0018-peak-memory-is-sampled.md)).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Resources {
    /// The most resident memory its processes had at one time, added up, in bytes. Sampled, so a
    /// short peak can be missed, but never less than that of the largest process.
    pub peak_rss_bytes: u64,
    /// CPU time in user mode, of the command and the processes it waited for.
    pub user_ms: u64,
    /// CPU time in the kernel, of the same.
    pub system_ms: u64,
}

/// Processes and output still open when the command exited
/// ([ADR 0011](https://github.com/brianporeilly/outwait/blob/main/docs/explanation/decisions/0011-a-job-ends-twice.md)).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Lingering {
    /// Process ids of the job's processes still running, sorted.
    pub pids: Vec<u32>,
    /// Whether something still held the command's stdout or stderr open.
    pub output_open: bool,
}

impl ExitRecord {
    pub(crate) fn from_status(status: ExitStatus, elapsed: Duration, ended_unix_ms: u64) -> Self {
        use std::os::unix::process::ExitStatusExt;
        Self {
            v: JOB_SCHEMA_VERSION,
            exit_code: status.code(),
            signal: status.signal(),
            core_dumped: status.core_dumped(),
            elapsed_ms: millis(elapsed),
            ended_unix_ms,
            error: None,
            lingering: None,
            killed: false,
            usage: None,
        }
    }

    pub(crate) fn failed(error: ErrorInfo, elapsed: Duration, ended_unix_ms: u64) -> Self {
        Self {
            v: JOB_SCHEMA_VERSION,
            exit_code: None,
            signal: None,
            core_dumped: false,
            elapsed_ms: millis(elapsed),
            ended_unix_ms,
            error: Some(error),
            lingering: None,
            killed: false,
            usage: None,
        }
    }
}

/// A machine-readable error: a stable `code` and a human `message`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ErrorInfo {
    /// Stable, `snake_case` identifier, for example `spawn_failed`.
    pub code: String,
    /// Explanation for people; may change between versions.
    pub message: String,
}

impl ErrorInfo {
    pub(crate) fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
        }
    }
}

/// The one line the supervisor writes to its stdout once the command is running (or failed to
/// start), so the launcher knows the lock is held before it returns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Handshake {
    /// The command is running as `pid`, which is also its process group id.
    Running {
        /// Process id of the command.
        pid: u32,
    },
    /// The job ended before the command ran; `exit.json` has the same error.
    Failed {
        /// What went wrong.
        error: ErrorInfo,
    },
}

/// One line of `events.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Event {
    /// The command started. Log timestamps count from this moment.
    Started {
        /// When, in milliseconds since the Unix epoch.
        unix_ms: u64,
        /// Process id of the command, also its process group id.
        pid: u32,
        /// Process id of the supervisor.
        supervisor_pid: u32,
        /// How the command's streams are connected: [`Meta::io`], or [`IoMode::Pipes`] instead
        /// of [`IoMode::Hybrid`] if no terminal was available.
        #[serde(default)]
        io: Option<IoMode>,
        /// Tells the command from a later process with the same id, if the system could say.
        /// Opaque: only good for comparing.
        #[serde(default)]
        identity: Option<String>,
    },
    /// The supervisor couldn't write output to the log; output from here on is lost.
    LogError {
        /// When, in milliseconds since the Unix epoch.
        unix_ms: u64,
        /// What went wrong.
        error: ErrorInfo,
    },
    /// The job ended; the fields repeat `exit.json`.
    Exited {
        /// When, in milliseconds since the Unix epoch.
        unix_ms: u64,
        /// See [`ExitRecord::exit_code`].
        exit_code: Option<i32>,
        /// See [`ExitRecord::signal`].
        signal: Option<i32>,
        /// See [`ExitRecord::error`].
        error: Option<ErrorInfo>,
        /// See [`ExitRecord::lingering`].
        #[serde(default)]
        lingering: Option<Lingering>,
        /// See [`ExitRecord::killed`].
        #[serde(default)]
        killed: bool,
        /// See [`ExitRecord::usage`].
        #[serde(default)]
        usage: Option<Resources>,
    },
    /// With `--reap`, the supervisor signalled the processes the command left behind.
    Reaped {
        /// When, in milliseconds since the Unix epoch.
        unix_ms: u64,
        /// The signal number sent.
        signal: i32,
        /// The processes signalled.
        pids: Vec<u32>,
    },
    /// The output is closed and no process of the job is left: the job is completely over.
    /// Always the last line.
    Drained {
        /// When, in milliseconds since the Unix epoch.
        unix_ms: u64,
    },
}

/// `kill.json`: written by `outwait kill` before it signals a job whose command is running.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct KillRequest {
    /// Schema version, [`JOB_SCHEMA_VERSION`].
    pub v: u32,
    /// The first signal sent.
    pub signal: i32,
    /// When, in milliseconds since the Unix epoch.
    pub unix_ms: u64,
}

/// An [`Event`] with its schema version, as written to the file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct EventLine {
    /// Schema version, [`JOB_SCHEMA_VERSION`].
    pub v: u32,
    /// The event.
    #[serde(flatten)]
    pub event: Event,
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}
