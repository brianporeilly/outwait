//! `outwait wait`.

use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use clap::Args;
use outwait_core::job::JobDir;
use outwait_core::view::Tail;
use outwait_core::wait::{self, Conditions, Fired, Outcome};
use regex::Regex;

use crate::Failure;
use crate::display::ColorChoice;
use crate::report::{Report, TailLimit};
use crate::units::{parse_duration, parse_size};

/// How long `wait` waits without `--timeout`: under the 10-minute limit that agent harnesses
/// commonly put on a tool call, so a waiting agent gets control back and can call `wait` again.
const DEFAULT_TIMEOUT: Duration = Duration::from_mins(9);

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
    /// Stop waiting after this long, or `none` for no limit [default: 9m]. Exits with 124 and
    /// leaves the job running.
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

    fn conditions(&self, since: u64) -> Conditions {
        let timeout = match self.timeout {
            Some(Timeout::Never) => None,
            Some(Timeout::After(timeout)) => Some(timeout),
            None => Some(DEFAULT_TIMEOUT),
        };
        Conditions {
            until: self.until.clone(),
            fail_on: self.fail_on.clone(),
            stall: self.stall,
            timeout,
            since,
            cancel: None,
        }
    }
}

/// Wait until a job's command exits, or a condition holds, then report.
///
/// Ends at the first of: a line matching `--fail-on`, a line matching `--until`, the command's
/// exit, `--stall` without output, and `--timeout` (9 minutes unless set; `none`: no limit).
/// Lines are matched as `read` shows them, without color, from `--since` on. Exits with the
/// command's exit code (128+N if signal N ended it, 127 if it couldn't start), 0 for `--until`,
/// 1 for `--fail-on`, 124 for a stall or timeout and 125 if outwait failed.
///
/// `--pid` and `--file` wait for something that `ow run` didn't start: for processes to end, or for
/// a line in a file. The exit code of such a process can't be known; prefer `ow run`.
#[derive(Debug, Args)]
pub(crate) struct WaitArgs {
    /// Job id, or a name for that name's latest job.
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
        return wait_and_report(&super::find(id)?, options, args.since, args.json);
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
        &options.conditions(args.since),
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

/// Waits on the job, then prints the report.
pub(crate) fn wait_and_report(
    dir: &JobDir,
    options: &WaitOptions,
    since: u64,
    json: bool,
) -> Result<u8, Failure> {
    let conditions = options.conditions(since);
    let lines = options.tail.unwrap_or(DEFAULT_TAIL);
    let (outcome, report) = wait_report(
        dir,
        &conditions,
        TailLimit {
            lines,
            max_bytes: options.max_bytes.unwrap_or(DEFAULT_MAX_BYTES),
            json,
            errors: error_lines(options.errors, lines),
        },
    )?;
    let (mut out, mut err) = (std::io::stdout().lock(), std::io::stderr().lock());
    if json {
        report.print_json(&mut out)?;
        return Ok(report.wait_exit_code());
    }
    report.print_human(&mut out, &mut err, ColorChoice::Auto.resolve(false))?;
    let id = &report.id;
    match outcome.fired {
        Fired::Timeout | Fired::Stall => {
            let default = if outcome.fired == Fired::Timeout && options.timeout.is_none() {
                " (the default; `--timeout none` waits until it exits)"
            } else {
                ""
            };
            writeln!(
                err,
                "note: {id} is still running; `ow wait {id}` waits again{default}"
            )?;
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
