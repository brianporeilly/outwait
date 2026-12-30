//! `outwait run`.

use std::ffi::OsString;
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use clap::{Args, ValueEnum};
use outwait_core::job::{self, ColorEnv, IoMode, JobDir, JobError, JobSpec};
use outwait_core::log::WriterOptions;
use serde::Serialize;

use super::wait::{WaitOptions, hint_if_interrupted, wait_and_report};
use crate::units::{parse_duration, parse_size};
use crate::{Failure, name};

/// Start a command in the background and print its job id, or wait on it.
#[derive(Debug, Args)]
pub(crate) struct RunArgs {
    /// Name the job; its id becomes NAME-1, NAME-2, ... Default: a name from the command, such as
    /// `cargo-test`.
    #[arg(long)]
    name: Option<String>,
    /// Tag the job, to find it with `ls --tag` and `kill --tag` (repeat, or separate with commas).
    /// Tags in `OUTWAIT_TAGS` are added.
    #[arg(long, value_name = "TAG", value_delimiter = ',', value_parser = super::parse_tag)]
    tag: Vec<String>,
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
    /// Leave out the hint on stderr, so that only the job id is printed. With `--wait`, don't say
    /// which job runs while waiting or when interrupted.
    #[arg(long)]
    quiet: bool,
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

/// The JSON reply when `run` doesn't wait.
#[derive(Debug, Serialize)]
pub(crate) struct Reply {
    v: u32,
    id: String,
    short_id: Option<String>,
    pid: u32,
    state: &'static str,
    dir: PathBuf,
}

/// Tags every job started with it in the environment, separated by commas.
const TAGS_VARIABLE: &str = "OUTWAIT_TAGS";

/// The tags in [`TAGS_VARIABLE`].
fn inherited_tags() -> Result<Vec<String>, Failure> {
    let value = std::env::var_os(TAGS_VARIABLE).unwrap_or_default();
    let value = value.to_string_lossy();
    value
        .split(',')
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .map(|tag| {
            super::parse_tag(tag).map_err(|error| {
                let mut failure = Failure::from(error);
                failure.message = format!("{TAGS_VARIABLE}: {}", failure.message);
                failure
            })
        })
        .collect()
}

/// Fails if `timeout` would stop the command: a job is there to go on when a wait ends.
fn refuse_time_limit(command: &[&str]) -> Result<(), Failure> {
    let Some((start, end)) = name::time_limit(command) else {
        return Ok(());
    };
    let limit = quoted(&command[start..end]);
    let without = quoted(&[&command[..start], &command[end..]].concat());
    let in_shell = quoted(&["sh", "-c", &quoted(command)]);
    Err(Failure {
        code: "time_limit",
        message: format!(
            "`{limit}` would stop the command itself, and its work would be lost. Nothing was started. Give the \
             job the command `{without}` instead: when a wait ends first, the job goes on. Only if the \
             command must be stopped after that time, give it `{in_shell}`"
        ),
        exit: crate::exit::FAILURE,
        id: None,
        unread: false,
    })
}

/// The words as a shell line.
fn quoted(words: &[&str]) -> String {
    let is_plain = |b: u8| b.is_ascii_alphanumeric() || b"_-./:=@%+,".contains(&b);
    let words: Vec<String> = words
        .iter()
        .map(|word| {
            if !word.is_empty() && word.bytes().all(is_plain) {
                (*word).to_owned()
            } else {
                format!("'{}'", word.replace('\'', r"'\''"))
            }
        })
        .collect();
    words.join(" ")
}

/// Starts a job, with the tags in the environment added to its own. If its command can't be started, the job records that; when `waits`, that isn't
/// an error (and there is no reply), because the wait reports it like any other exit.
pub(crate) fn start(mut spec: JobSpec, waits: bool) -> Result<(JobDir, Option<Reply>), Failure> {
    spec.tags.extend(inherited_tags()?);
    let words: Vec<_> = spec
        .argv
        .iter()
        .map(|word| word.to_string_lossy())
        .collect();
    let words: Vec<&str> = words.iter().map(AsRef::as_ref).collect();
    refuse_time_limit(&words)?;
    if spec.name.is_none() {
        spec.name = Some(name::of(&words));
        spec.name_from_command = true;
    }
    let state = job::state_dir()?;
    match job::start(&state, &spec, &std::env::current_exe()?) {
        Ok(started) => {
            // Reaps the supervisor when the job ends, for a caller that lives on (`outwait mcp`).
            let mut supervisor = started.supervisor;
            std::thread::spawn(move || supervisor.wait());
            let reply = Reply {
                v: 1,
                id: started.id,
                short_id: started.dir.meta()?.short_id().map(Into::into),
                pid: started.pid,
                state: "running",
                dir: started.dir.path().to_owned(),
            };
            Ok((started.dir, Some(reply)))
        }
        Err(JobError::Spawn { id, .. }) if waits => Ok((job::find(&state, &id)?, None)),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn run(args: RunArgs) -> Result<u8, Failure> {
    let waits = args.wait || args.wait_options.has_condition();
    if !waits && let Some(option) = args.wait_options.only_for_waits() {
        return Err(Failure::invalid_arguments(format!(
            "`{option}` needs `--wait`: without it, `ow run` returns as soon as the command has started. Nothing was started"
        )));
    }
    let (cwd, started_from) = match args.cwd {
        Some(cwd) => (cwd, std::env::current_dir().ok()),
        None => (std::env::current_dir()?, None),
    };
    let mut spec = JobSpec::new(args.command, cwd);
    spec.started_from = started_from;
    spec.name = args.name;
    spec.tags = args.tag.into_iter().collect();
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
    if waits {
        // Before the job starts, so a mistake in them doesn't leave one running.
        let conditions = args.wait_options.conditions(0)?;
        let (dir, _) = start(spec, waits)?;
        if !args.quiet {
            hint_if_interrupted(&dir)?;
        }
        // JSON may be read together with stderr.
        let announce = !args.json && !args.quiet;
        return wait_and_report(&dir, &args.wait_options, &conditions, args.json, announce);
    }
    let (_, Some(reply)) = start(spec, waits)? else {
        return Err(std::io::Error::other("the job has no id").into());
    };
    let mut out = std::io::stdout().lock();
    if args.json {
        serde_json::to_writer(&mut out, &reply)?;
        writeln!(out)?;
    } else {
        writeln!(out, "{}", reply.id)?;
        if !args.quiet {
            writeln!(
                std::io::stderr(),
                "started {id} (pid {pid}); `ow wait {id}` waits for it, `ow read {id}` shows its output",
                id = reply.id,
                pid = reply.pid
            )?;
        }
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
