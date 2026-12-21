//! The outwait command-line interface, shared by the `outwait` and `ow` binaries.
//!
//! Both binaries call [`main`]; everything else is internal. See the
//! [design](https://github.com/brianporeilly/outwait/blob/main/docs/explanation/design.md) for the
//! planned commands.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use outwait_core::supervisor;
use tracing_subscriber::EnvFilter;

/// Environment variable that controls diagnostic logging (same syntax as `RUST_LOG`).
const LOG_ENV: &str = "OUTWAIT_LOG";

/// Run long commands in the background; read, search, wait on and kill them.
#[derive(Debug, Parser)]
#[command(name = "outwait", version, about, long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Supervise a job directory. Internal: `outwait run` starts this; don't run it yourself.
    #[command(name = "__supervise", hide = true)]
    Supervise {
        /// The job directory, with its `meta.json` already written.
        job_dir: PathBuf,
    },
}

/// Entry point for both binaries.
pub fn main() -> ExitCode {
    let cli = Cli::parse();
    init_logging();
    tracing::debug!(schema = outwait_core::SCHEMA_VERSION, "started");
    match cli.command {
        None => ExitCode::SUCCESS,
        Some(Command::Supervise { job_dir }) => supervise(&job_dir),
    }
}

/// The supervisor process: its stdout is the handshake pipe and its stderr is
/// `supervisor.log`, both set up by the launcher.
fn supervise(job_dir: &Path) -> ExitCode {
    if let Err(error) = supervisor::detach() {
        tracing::warn!(%error, "cannot start a new session; continuing in the caller's");
    }
    match supervisor::run(job_dir, &mut std::io::stdout()) {
        Ok(exit) => {
            tracing::debug!(?exit, "job ended");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("outwait __supervise: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Diagnostics go to stderr, off unless `OUTWAIT_LOG` is set; stdout carries results only.
fn init_logging() {
    let filter = EnvFilter::try_from_env(LOG_ENV).unwrap_or_else(|_| EnvFilter::new("off"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::Cli;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }
}
