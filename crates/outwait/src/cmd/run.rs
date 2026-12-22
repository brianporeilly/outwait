//! `outwait run`.

use std::ffi::OsString;
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use clap::{Args, ValueEnum};
use outwait_core::job::{self, ColorEnv, IoMode, JobError, JobSpec};
use outwait_core::log::WriterOptions;

use super::wait::{WaitOptions, wait_and_report};
use crate::Failure;
use crate::units::{parse_duration, parse_size};

/// Start a command in the background and print its job id, or wait on it.
#[derive(Debug, Args)]
#[command(group(
    clap::ArgGroup::new("waiting").args(["wait", "until", "fail_on", "stall"]).multiple(true)
))]
#[command(group(
    clap::ArgGroup::new("wait_options").args(["timeout", "tail"]).multiple(true).requires("waiting")
))]
pub(crate) struct RunArgs {
    /// Name the job; its id becomes NAME-1, NAME-2, ...
    #[arg(long)]
    name: Option<String>,
    /// Set a variable for the command (repeatable).
    #[arg(long = "env", value_name = "KEY=VALUE", value_parser = parse_env)]
    env: Vec<(OsString, OsString)>,
    /// Working directory for the command (default: the current one).
    #[arg(long, value_name = "DIR")]
    cwd: Option<PathBuf>,
    /// How to connect the command: `hybrid` gives it a terminal on stdout and a pipe on stderr,
    /// `pty` one terminal for everything, `pipes` no terminal.
    #[arg(long, value_enum, default_value_t = IoArg::Hybrid, value_name = "MODE")]
    io: IoArg,
    /// Ask the command for no color (`off`) or for color everywhere (`force`), through its
    /// environment.
    #[arg(long, value_enum, default_value_t = ColorEnvArg::Default, value_name = "WHEN")]
    color_env: ColorEnvArg,
    /// Stop processes the command leaves behind, GRACE after it exits (default 5s).
    #[arg(
        long,
        value_name = "GRACE",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "5s",
        value_parser = parse_duration
    )]
    reap: Option<Duration>,
    /// Size cap of the output log (for example 256M); the start and the newest output are kept.
    #[arg(long, value_name = "SIZE", value_parser = parse_size)]
    max_log: Option<u64>,
    /// Wait for the command to exit and report as `outwait wait` does (`--until`, `--fail-on`
    /// and `--stall` wait too).
    #[arg(long)]
    wait: bool,
    #[command(flatten)]
    wait_options: WaitOptions,
    /// Print one JSON object.
    #[arg(long)]
    pub(crate) json: bool,
    /// The command and its arguments.
    #[arg(
        required = true,
        trailing_var_arg = true,
        allow_hyphen_values = true,
        value_name = "COMMAND"
    )]
    command: Vec<OsString>,
}

/// `--io`, see [`IoMode`].
#[derive(Debug, Clone, Copy, ValueEnum)]
enum IoArg {
    Hybrid,
    Pty,
    Pipes,
}

impl From<IoArg> for IoMode {
    fn from(arg: IoArg) -> Self {
        match arg {
            IoArg::Hybrid => Self::Hybrid,
            IoArg::Pty => Self::Pty,
            IoArg::Pipes => Self::Pipes,
        }
    }
}

/// `--color-env`, see [`ColorEnv`].
#[derive(Debug, Clone, Copy, ValueEnum)]
enum ColorEnvArg {
    Default,
    Off,
    Force,
}

impl From<ColorEnvArg> for ColorEnv {
    fn from(arg: ColorEnvArg) -> Self {
        match arg {
            ColorEnvArg::Default => Self::Default,
            ColorEnvArg::Off => Self::Off,
            ColorEnvArg::Force => Self::Force,
        }
    }
}

fn parse_env(text: &str) -> Result<(OsString, OsString), String> {
    match text.split_once('=') {
        Some((key, value)) if !key.is_empty() => Ok((key.into(), value.into())),
        _ => Err(format!("`{text}` is not KEY=VALUE")),
    }
}

/// The log's segment size for a cap: a sixteenth of it, between 64 KiB and 64 MiB.
fn segment_size(max_log: u64) -> u64 {
    (max_log / 16).clamp(64 << 10, 64 << 20)
}

pub(crate) fn run(args: RunArgs) -> Result<u8, Failure> {
    let state = job::state_dir()?;
    let cwd = match args.cwd {
        Some(cwd) => cwd,
        None => std::env::current_dir()?,
    };
    let mut spec = JobSpec::new(args.command, cwd);
    spec.name = args.name;
    spec.env = args.env;
    spec.reap = args.reap;
    spec.io = args.io.into();
    spec.color_env = args.color_env.into();
    if let Some(max_log) = args.max_log {
        spec.log = WriterOptions {
            segment_size: segment_size(max_log),
            max_log,
        };
    }
    let waits = args.wait || args.wait_options.has_condition();
    let program = std::env::current_exe()?;
    let started = match job::start(&state, &spec, &program) {
        Ok(started) => started,
        // The job exists and records the failure; `--wait` reports it like any other exit.
        Err(JobError::Spawn { id, .. }) if waits => {
            let dir = job::find(&state, &id)?;
            return wait_and_report(&dir, &args.wait_options, 0, args.json);
        }
        Err(error) => return Err(error.into()),
    };
    if waits {
        return wait_and_report(&started.dir, &args.wait_options, 0, args.json);
    }
    let mut out = std::io::stdout().lock();
    if args.json {
        #[derive(serde::Serialize)]
        struct Reply<'a> {
            v: u32,
            id: &'a str,
            pid: u32,
            state: &'static str,
            dir: &'a std::path::Path,
        }
        let reply = Reply {
            v: 1,
            id: &started.id,
            pid: started.pid,
            state: "running",
            dir: started.dir.path(),
        };
        serde_json::to_writer(&mut out, &reply)?;
        writeln!(out)?;
    } else {
        writeln!(out, "{}", started.id)?;
        writeln!(
            std::io::stderr(),
            "started {id} (pid {pid}); `ow wait {id}` waits for it, `ow read {id}` shows its output",
            id = started.id,
            pid = started.pid
        )?;
    }
    Ok(crate::exit::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_pairs() {
        assert_eq!(parse_env("A=1"), Ok(("A".into(), "1".into())));
        assert_eq!(parse_env("A="), Ok(("A".into(), String::new().into())));
        assert_eq!(parse_env("A=b=c"), Ok(("A".into(), "b=c".into())));
        assert!(parse_env("A").is_err());
        assert!(parse_env("=1").is_err());
    }

    #[test]
    fn segment_sizes() {
        assert_eq!(segment_size(1 << 30), 64 << 20);
        assert_eq!(segment_size(16 << 20), 1 << 20);
        assert_eq!(segment_size(1024), 64 << 10);
    }
}
