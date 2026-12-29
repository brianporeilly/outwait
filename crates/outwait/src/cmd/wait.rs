//! `outwait wait`.

use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use clap::Args;
use outwait_core::interrupt;
use outwait_core::job::{JobDir, JobState};
use outwait_core::view::Tail;
use outwait_core::wait::{self, Conditions, Fired, Outcome};
use regex::Regex;

use crate::Failure;
use crate::display::ColorChoice;
use crate::report::{Report, TailLimit};
use crate::shell_timeout;
use crate::units::{parse_duration, parse_size};

/// How long `wait` waits without `--timeout` or a known limit of the shell: under the 10-minute limit that agent harnesses
/// commonly put on a tool call, so a waiting agent gets control back and can call `wait` again.
const DEFAULT_TIMEOUT: Duration = Duration::from_mins(9);

/// After this long, a waiting `run` says which job it waits on.
const ANNOUNCE_AFTER: Duration = Duration::from_secs(10);

/// A `--timeout` value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Timeout {
    After(Duration),
    Never,
}

pub(crate) fn parse_timeout(text: &str) -> Result<Timeout, String> {
    if text == "none" {
        Ok(Timeout::Never)
    } else {
        parse_duration(text).map(Timeout::After)
    }
}

/// How much output a wait's report includes by default, in bytes: it often goes straight into a
/// model's context.
pub(crate) const DEFAULT_MAX_BYTES: usize = 16 << 10;

/// How many lines a wait's report ends with by default.
pub(crate) const DEFAULT_TAIL: usize = 10;

/// How many lines a failed command's report has by default for those that look like errors.
const DEFAULT_ERRORS: usize = 30;

/// How many lines to include for errors, if `errors` was asked for. Without a tail, no output was
/// wanted.
pub(crate) fn error_lines(errors: Option<usize>, tail: usize) -> usize {
    errors.unwrap_or(if tail == 0 { 0 } else { DEFAULT_ERRORS })
}

fn parse_tail(text: &str) -> Result<usize, String> {
    if text == "all" {
        Ok(usize::MAX)
    } else {
        text.parse()
            .map_err(|_| format!("`{text}` is not a number of lines or `all`"))
    }
}

fn parse_max_bytes(text: &str) -> Result<usize, String> {
    parse_size(text).map(|size| usize::try_from(size).unwrap_or(usize::MAX))
}

/// Options shared by `wait` and `run`.
#[derive(Debug, Args)]
pub(crate) struct WaitOptions {
    /// Stop waiting when a line of output matches this regular expression (exits with 0).
    #[arg(long, value_name = "REGEX")]
    pub(crate) until: Option<Regex>,
    /// Stop waiting when a line of output matches this regular expression, as a failure (exits
    /// with 1). Checked before `--until`.
    #[arg(long, value_name = "REGEX")]
    pub(crate) fail_on: Option<Regex>,
    /// Stop waiting when the job has written nothing for this long (exits with 124).
    #[arg(long, value_name = "DURATION", value_parser = parse_duration)]
    pub(crate) stall: Option<Duration>,
    /// Stop waiting after this long, or `none` for no limit [default: shortly before
    /// `OUTWAIT_SHELL_TIMEOUT`, or 9m]. Exits with 124 and leaves the job running.
    #[arg(long, value_name = "DURATION|none", value_parser = parse_timeout)]
    timeout: Option<Timeout>,
    /// How many of the last lines of output to include, or `all` [default: 10].
    #[arg(long, value_name = "N|all", value_parser = parse_tail)]
    tail: Option<usize>,
    /// If the command failed, also include the first lines before those that look like errors: at
    /// most N with the lines around them; 0 for none [default: 30, or 0 with `--tail 0`]. If
    /// no line does, the last lines of stderr.
    #[arg(long, value_name = "N")]
    errors: Option<usize>,
    /// Include at most about this much output, leaving out the oldest lines; 0 for no limit
    /// [default: 16K].
    #[arg(long, value_name = "SIZE", value_parser = parse_max_bytes)]
    max_bytes: Option<usize>,
}

impl WaitOptions {
    /// Whether a condition other than the exit was given, which makes `run` wait.
    pub(crate) fn has_condition(&self) -> bool {
        self.until.is_some() || self.fail_on.is_some() || self.stall.is_some()
    }

    /// The first option given that has no effect unless `run` waits.
    pub(crate) fn only_for_waits(&self) -> Option<&'static str> {
        [
            (self.timeout.is_some(), "--timeout"),
            (self.tail.is_some(), "--tail"),
            (self.errors.is_some(), "--errors"),
            (self.max_bytes.is_some(), "--max-bytes"),
        ]
        .into_iter()
        .find_map(|(given, option)| given.then_some(option))
    }

    pub(crate) fn conditions(&self, since: u64) -> Result<Conditions, Failure> {
        let timeout = match self.timeout {
            Some(Timeout::Never) => None,
            Some(Timeout::After(timeout)) => Some(timeout),
            None => shell_timeout::from_env()?
                .map_or(Some(DEFAULT_TIMEOUT), shell_timeout::longest_wait),
        };
        Ok(Conditions {
            until: self.until.clone(),
            fail_on: self.fail_on.clone(),
            stall: self.stall,
            timeout,
            since,
            cancel: None,
        })
    }
}

/// Wait until a job's command exits, or a condition holds, then report.
///
/// Ends at the first of: a line matching `--fail-on`, a line matching `--until`, the command's
/// exit, `--stall` without output, and `--timeout` (`none`: no limit). Without `--timeout`,
/// waits until shortly before the limit in `OUTWAIT_SHELL_TIMEOUT`, or 9 minutes.
/// Lines are matched as `read` shows them, without color, from `--since` on. Exits with the
/// command's exit code (128+N if signal N ended it, 127 if it couldn't start), 0 for `--until`,
/// 1 for `--fail-on`, 124 for a stall or timeout and 125 if outwait failed.
///
/// `--pid` and `--file` wait for something that `ow run` didn't start: for processes to end, or for
/// a line in a file. The exit code of such a process can't be known; prefer `ow run`.
#[derive(Debug, Args)]
pub(crate) struct WaitArgs {
    /// Job id, the start of a short id, or a name for that name's latest job, in this project first.
    #[arg(required_unless_present_any = ["pid", "file"], conflicts_with_all = ["pid", "file"])]
    id: Option<String>,
    /// Wait until none of these processes runs, for example `--pid $(pgrep -f 'make test')`. With
    /// `--file` and `--until`, exits with 1 if they end before a line matches.
    #[arg(long, value_name = "PID", num_args = 0..)]
    pid: Option<Vec<u32>>,
    /// Match `--until` and `--fail-on` against this file, which needn't exist yet, and use its
    /// growth for `--stall`. Without these and `--pid`, wait until it has content.
    #[arg(long, value_name = "FILE")]
    file: Option<PathBuf>,
    #[command(flatten)]
    options: WaitOptions,
    /// Match output from this cursor on (from an earlier `wait`, `read` or `status`); a
    /// byte offset with `--file`.
    #[arg(long, value_name = "CURSOR", default_value_t = 0)]
    since: u64,
    /// Print one JSON object.
    #[arg(long)]
    pub(crate) json: bool,
}

pub(crate) fn wait(args: &WaitArgs) -> Result<u8, Failure> {
    let options = &args.options;
    if let Some(id) = &args.id {
        let conditions = options.conditions(args.since)?;
        let dir = super::find_from_here(id, args.json)?;
        hint_if_interrupted(&dir)?;
        return wait_and_report(&dir, options, &conditions, args.json, false);
    }
    if args.file.is_none() && options.has_condition() {
        return Err(Failure::invalid_arguments(
            "`--until`, `--fail-on` and `--stall` need `--file` or a job",
        ));
    }
    let tail = Tail {
        lines: options.tail.unwrap_or(DEFAULT_TAIL),
        bytes: options.max_bytes.unwrap_or(DEFAULT_MAX_BYTES),
    };
    super::wait_outside::wait(
        args.pid.clone(),
        args.file.clone(),
        &options.conditions(args.since)?,
        tail,
        args.json,
    )
}

/// Waits on the job, then reports on it with the end of its output.
pub(crate) fn wait_report(
    dir: &JobDir,
    conditions: &Conditions,
    tail: TailLimit,
) -> Result<(Outcome, Report), Failure> {
    let outcome = wait::wait(dir, conditions)?;
    let mut report = Report::build(dir, Some(outcome.fired), Some(tail))?;
    report.set_wait(&outcome, conditions.timeout, conditions.stall);
    Ok((outcome, report))
}

/// If this process is interrupted, says on stderr that the job goes on, and how to get back to it.
/// Many people expect Ctrl-C to stop the command.
pub(crate) fn hint_if_interrupted(dir: &JobDir) -> Result<(), Failure> {
    let (id, dir) = (dir.meta()?.id, dir.clone());
    interrupt::before_exit(move || {
        if !matches!(dir.state(), Ok(JobState::Running)) {
            return;
        }
        let mut err = std::io::stderr();
        // The terminal shows `^C` at the start of the line.
        let line = if err.is_terminal() { "\n" } else { "" };
        // Nothing to do if stderr is gone.
        let _ = writeln!(
            err,
            "{line}note: only the wait was stopped, {id} is still running; `ow wait {id}` waits again, \
             `ow watch {id}` follows its output, `ow kill {id}` stops it"
        );
    })?;
    Ok(())
}

/// Runs `wait`, and if it takes a while, first says on stderr which job it waits on. If the harness
/// kills this process, that is all that the agent gets to see.
fn announcing<T>(id: &str, timeout: Option<Duration>, wait: impl FnOnce() -> T) -> T {
    let after = timeout.map_or(ANNOUNCE_AFTER, |timeout| ANNOUNCE_AFTER.min(timeout / 2));
    let (done, is_done) = mpsc::channel::<()>();
    thread::scope(|scope| {
        scope.spawn(move || {
            if is_done.recv_timeout(after) == Err(RecvTimeoutError::Timeout) {
                // Nothing to do if stderr is gone; the wait goes on.
                let _ = writeln!(
                    std::io::stderr(),
                    "note: running as {id}; if this call is cut off, `ow wait {id}` waits for it"
                );
            }
        });
        let result = wait();
        drop(done);
        result
    })
}

/// Waits on the job, then prints the report. `announce` is for a caller that hasn't seen its id.
pub(crate) fn wait_and_report(
    dir: &JobDir,
    options: &WaitOptions,
    conditions: &Conditions,
    json: bool,
    announce: bool,
) -> Result<u8, Failure> {
    let lines = options.tail.unwrap_or(DEFAULT_TAIL);
    let tail = TailLimit {
        lines,
        max_bytes: options.max_bytes.unwrap_or(DEFAULT_MAX_BYTES),
        json,
        errors: error_lines(options.errors, lines),
    };
    let wait = || wait_report(dir, conditions, tail);
    let (outcome, report) = if announce {
        announcing(&dir.meta()?.id, conditions.timeout, wait)
    } else {
        wait()
    }?;
    let (mut out, mut err) = (std::io::stdout().lock(), std::io::stderr().lock());
    if json {
        report.print_json(&mut out)?;
        return Ok(report.wait_exit_code());
    }
    report.print_human(&mut out, &mut err, ColorChoice::Auto.resolve(false))?;
    let id = &report.id;
    match outcome.fired {
        Fired::Timeout => {
            if options.timeout.is_none() && conditions.timeout == Some(DEFAULT_TIMEOUT) {
                writeln!(
                    err,
                    "note: 9 minutes is the default; `--timeout none` waits until it exits"
                )?;
            }
        }
        Fired::Match | Fired::FailMatch => {
            if let Some(line) = &outcome.matched {
                writeln!(
                    err,
                    "note: `ow wait {id} --since {}` waits on what comes after this line",
                    line.end
                )?;
            }
        }
        _ => {}
    }
    Ok(report.wait_exit_code())
}
