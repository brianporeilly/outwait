//! The outwait command-line interface, shared by the `outwait` and `ow` binaries.
//!
//! Both binaries call [`main`]; everything else is internal. See the
//! [design](https://github.com/brianporeilly/outwait/blob/main/docs/explanation/design.md) for the
//! planned commands.

use std::process::ExitCode;

use clap::Parser;
use tracing_subscriber::EnvFilter;

/// Environment variable that controls diagnostic logging (same syntax as `RUST_LOG`).
const LOG_ENV: &str = "OUTWAIT_LOG";

/// Run long commands in the background; read, search, wait on and kill them.
#[derive(Debug, Parser)]
#[command(name = "outwait", version, about, long_about = None)]
struct Cli {}

/// Entry point for both binaries.
pub fn main() -> ExitCode {
    let _cli = Cli::parse();
    init_logging();
    tracing::debug!(schema = outwait_core::SCHEMA_VERSION, "started");
    ExitCode::SUCCESS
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
