//! The outwait command-line interface, shared by the `outwait` and `ow` binaries.
//!
//! Both binaries call [`main`]; everything else is internal. The commands are described in the
//! [CLI reference](https://github.com/brianporeilly/outwait/blob/main/docs/reference/cli.md).

mod cmd;
mod display;
mod mcp;
mod name;
mod report;
mod shell;
mod shell_timeout;
mod suggest;
mod units;

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{ArgMatches, CommandFactory, FromArgMatches, Parser, Subcommand};
use outwait_core::job::JobError;
use outwait_core::log::LogError;
use outwait_core::supervisor;
use outwait_core::wait::WaitError;
use tracing_subscriber::EnvFilter;

use cmd::gc::GcArgs;
use cmd::kill::KillArgs;
use cmd::ls::LsArgs;
use cmd::read::ReadArgs;
use cmd::run::RunArgs;
use cmd::status::StatusArgs;
use cmd::suggest::SuggestArgs;
use cmd::wait::WaitArgs;
use cmd::watch::WatchArgs;
use mcp::McpArgs;

/// Environment variable that controls diagnostic logging (same syntax as `RUST_LOG`).
const LOG_ENV: &str = "OUTWAIT_LOG";

/// Exit codes ([ADR 0012](https://github.com/brianporeilly/outwait/blob/main/docs/explanation/decisions/0012-cli-exit-codes.md),
/// [ADR 0013](https://github.com/brianporeilly/outwait/blob/main/docs/explanation/decisions/0013-exit-codes-for-wait-conditions.md)).
pub(crate) mod exit {
    /// Success (and, for `wait`, a job that exited with 0 or a line that matched `--until`).
    pub(crate) const SUCCESS: u8 = 0;
    /// `kill`: some processes survived `SIGKILL`.
    pub(crate) const REMAINING: u8 = 1;
    /// `wait`: a line matched `--fail-on`.
    pub(crate) const FAIL_MATCH: u8 = 1;
    /// `suggest`: there is something to suggest.
    pub(crate) const SUGGESTED: u8 = 1;
    /// `suggest --hook`: refuse the tool call.
    pub(crate) const HOOK_REFUSES: u8 = 2;
    /// `wait`: the timeout passed, or `--stall` found the job quiet.
    pub(crate) const TIMEOUT: u8 = 124;
    /// outwait itself failed, including usage errors and lost jobs.
    pub(crate) const FAILURE: u8 = 125;
    /// The job's command couldn't be started.
    pub(crate) const NOT_STARTED: u8 = 127;

    /// 128 + the signal number, as shells report it.
    pub(crate) fn signal(signal: i32) -> u8 {
        u8::try_from(128 + signal).unwrap_or(FAILURE)
    }
}

/// Run long commands in the background; read, search, wait on and kill them.
#[derive(Debug, Parser)]
#[command(name = "outwait", version, about, long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    Run(RunArgs),
    Wait(WaitArgs),
    Status(StatusArgs),
    Read(ReadArgs),
    Watch(WatchArgs),
    Kill(KillArgs),
    Ls(LsArgs),
    Gc(GcArgs),
    Suggest(SuggestArgs),
    Mcp(McpArgs),
    /// Supervise a job directory. Internal: `outwait run` starts this; don't run it yourself.
    #[command(name = "__supervise", hide = true)]
    Supervise {
        /// The job directory, with its `meta.json` already written.
        job_dir: PathBuf,
    },
}

/// An error that reaches the user: a stable code, a message and the exit code.
#[derive(Debug)]
pub(crate) struct Failure {
    code: &'static str,
    message: String,
    exit: u8,
    /// The job concerned, when there is one.
    id: Option<String>,
    /// Whoever reads the output has stopped, as `head` does.
    unread: bool,
}

impl From<JobError> for Failure {
    fn from(error: JobError) -> Self {
        let (exit, id) = match &error {
            JobError::Spawn { id, .. } => (exit::NOT_STARTED, Some(id.clone())),
            JobError::SupervisorFailed { id, .. } => (exit::FAILURE, Some(id.clone())),
            _ => (exit::FAILURE, None),
        };
        Self {
            code: error.code(),
            message: error.to_string(),
            exit,
            id,
            unread: false,
        }
    }
}

impl From<WaitError> for Failure {
    fn from(error: WaitError) -> Self {
        match error {
            WaitError::Job(error) => error.into(),
            WaitError::Log(error) => error.into(),
            // `WaitError` is non-exhaustive.
            other => io::Error::other(other).into(),
        }
    }
}

impl From<LogError> for Failure {
    fn from(error: LogError) -> Self {
        Self {
            code: error.code(),
            message: error.to_string(),
            exit: exit::FAILURE,
            id: None,
            unread: false,
        }
    }
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self {
            code: "io",
            message: error.to_string(),
            exit: exit::FAILURE,
            id: None,
            unread: error.kind() == io::ErrorKind::BrokenPipe,
        }
    }
}

impl From<serde_json::Error> for Failure {
    fn from(error: serde_json::Error) -> Self {
        io::Error::from(error).into()
    }
}

/// The JSON form of a [`Failure`].
#[derive(Debug, serde::Serialize)]
pub(crate) struct ErrorReply {
    v: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    error: ErrorBody,
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct ErrorBody {
    code: &'static str,
    message: String,
}

impl Failure {
    /// Arguments that can't be used (the CLI's own parser reports its usage errors itself).
    fn invalid_arguments(message: impl Into<String>) -> Self {
        Self {
            code: "invalid_arguments",
            message: message.into(),
            exit: exit::FAILURE,
            id: None,
            unread: false,
        }
    }

    fn into_reply(self) -> ErrorReply {
        ErrorReply {
            v: 1,
            id: self.id.clone(),
            error: self.into_body(),
        }
    }

    fn into_body(self) -> ErrorBody {
        ErrorBody {
            code: self.code,
            message: self.message,
        }
    }

    /// The human message on stderr, or the JSON error object on stdout.
    fn print(self, json: bool) {
        if json {
            if let Ok(line) = serde_json::to_string(&self.into_reply()) {
                let _ = writeln!(io::stdout(), "{line}");
            }
        } else {
            let _ = writeln!(io::stderr(), "outwait: {}", self.message);
        }
    }
}

/// Options that may be given twice; the last one counts, so that a caller can add its own to a
/// command. Repeating any other single option, such as `--until`, stays an error: ignoring the first
/// one would lose what the caller asked for.
const LAST_COUNTS: [&str; 8] = [
    "timeout",
    "stall",
    "head",
    "tail",
    "max_bytes",
    "wait",
    "quiet",
    "json",
];

/// The command line, with [`LAST_COUNTS`] applied to every command.
fn command() -> clap::Command {
    Cli::command().mut_subcommands(|command| {
        command.mut_args(|arg| {
            let id = arg.get_id().clone();
            if LAST_COUNTS.contains(&id.as_str()) {
                arg.overrides_with(id)
            } else {
                arg
            }
        })
    })
}

/// Entry point for both binaries.
pub fn main() -> ExitCode {
    let parsed = command()
        .try_get_matches()
        .and_then(|matches: ArgMatches| Cli::from_arg_matches(&matches));
    let cli = match parsed {
        Ok(cli) => cli,
        Err(error) => {
            let _ = error.print();
            return ExitCode::from(if error.use_stderr() {
                exit::FAILURE
            } else {
                exit::SUCCESS
            });
        }
    };
    init_logging();
    tracing::debug!(schema = outwait_core::SCHEMA_VERSION, "started");
    let (json, result) = match cli.command {
        None => {
            let _ = Cli::command().print_help();
            return ExitCode::SUCCESS;
        }
        Some(Command::Supervise { job_dir }) => return supervise(&job_dir),
        Some(Command::Run(args)) => (args.json, cmd::run::run(args)),
        Some(Command::Wait(args)) => (args.json, cmd::wait::wait(&args)),
        Some(Command::Status(args)) => (args.json, cmd::status::status(&args)),
        Some(Command::Read(args)) => (
            args.json,
            cmd::read::read(&args).or_else(|failure| {
                // `ow read x | head` has shown all that was asked for.
                failure.unread.then_some(exit::SUCCESS).ok_or(failure)
            }),
        ),
        Some(Command::Watch(args)) => (args.json, cmd::watch::watch(&args)),
        Some(Command::Kill(args)) => (args.json, cmd::kill::kill(&args)),
        Some(Command::Ls(args)) => (args.json, cmd::ls::ls(&args)),
        Some(Command::Gc(args)) => (args.json, cmd::gc::gc(&args)),
        Some(Command::Suggest(args)) => (args.json, cmd::suggest::run(args)),
        Some(Command::Mcp(args)) => (false, Ok(mcp::serve(&args))),
    };
    match result {
        Ok(code) => ExitCode::from(code),
        Err(failure) => {
            let exit = failure.exit;
            failure.print(json);
            ExitCode::from(exit)
        }
    }
}

/// The supervisor process: its stdout is the handshake pipe and its stderr is
/// `supervisor.log`, both set up by the launcher.
fn supervise(job_dir: &Path) -> ExitCode {
    if let Err(error) = supervisor::detach() {
        tracing::warn!(%error, "cannot start a new session; continuing in the caller's");
    }
    match supervisor::run(job_dir, &mut io::stdout()) {
        Ok(exit) => {
            tracing::debug!(?exit, "job ended");
            ExitCode::SUCCESS
        }
        Err(error) => {
            let _ = writeln!(io::stderr(), "outwait __supervise: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Diagnostics go to stderr, off unless `OUTWAIT_LOG` is set; stdout carries results only.
fn init_logging() {
    let filter = EnvFilter::try_from_env(LOG_ENV).unwrap_or_else(|_| EnvFilter::new("off"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(io::stderr)
        .init();
}

#[cfg(test)]
mod tests {
    use super::command;

    #[test]
    fn cli_definition_is_valid() {
        command().debug_assert();
    }

    #[test]
    fn signal_exit_codes() {
        assert_eq!(super::exit::signal(9), 137);
        assert_eq!(super::exit::signal(15), 143);
    }
}
