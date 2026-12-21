//! The JSON files in a job directory. Each carries `"v"`, the job directory schema version.

use std::collections::BTreeMap;
use std::process::ExitStatus;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Version of the job directory files, written as `"v"` in each of them.
pub const JOB_SCHEMA_VERSION: u32 = 1;

/// How the command's standard streams are connected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum IoMode {
    /// stdin is `/dev/null`; stdout and stderr are separate pipes.
    Pipes,
}

/// `meta.json`: what to run, written once before the supervisor starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Meta {
    /// Schema version, [`JOB_SCHEMA_VERSION`].
    pub v: u32,
    /// The job id, also the directory name.
    pub id: String,
    /// The `--name` the job was started with, if any.
    pub name: Option<String>,
    /// The command and its arguments.
    pub argv: Vec<String>,
    /// Absolute working directory of the command.
    pub cwd: String,
    /// Variables set for the command on top of the inherited environment.
    pub env: BTreeMap<String, String>,
    /// How the command's streams are connected.
    pub io: IoMode,
    /// Size at which the log starts a new segment, in bytes.
    pub segment_size: u64,
    /// Size cap of the log, in bytes.
    pub max_log: u64,
    /// When the job was created, in milliseconds since the Unix epoch.
    pub created_unix_ms: u64,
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
    },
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
