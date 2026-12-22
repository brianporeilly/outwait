//! `outwait wait`.

use std::io::Write;
use std::time::Duration;

use clap::Args;
use outwait_core::job::JobDir;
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
enum Timeout {
    After(Duration),
    Never,
}

fn parse_timeout(text: &str) -> Result<Timeout, String> {
    if text == "none" {
        Ok(Timeout::Never)
    } else {
        parse_duration(text).map(Timeout::After)
    }
}

/// How much output a wait's report includes by default, in bytes: it often goes straight into a
/// model's context.
pub(crate) const DEFAULT_MAX_BYTES: usize = 16 << 10;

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
    /// How many of the last lines of output to include, or `all`.
    #[arg(long, value_name = "N|all", default_value = "10", value_parser = parse_tail)]
    tail: usize,
    /// Include at most about this much output, leaving out the oldest lines; 0 for no limit.
    #[arg(long, value_name = "SIZE", default_value = "16K", value_parser = parse_max_bytes)]
    max_bytes: usize,
}

impl WaitOptions {
    /// Whether a condition other than the exit was given, which makes `run` wait.
    pub(crate) fn has_condition(&self) -> bool {
        self.until.is_some() || self.fail_on.is_some() || self.stall.is_some()
    }
}

/// Wait until a job's command exits, or a condition holds, then report.
///
/// Ends at the first of: a line matching `--fail-on`, a line matching `--until`, the command's
/// exit, `--stall` without output, and `--timeout` (9 minutes unless set; `none`: no limit).
/// Lines are matched as `read` shows them, without color, from `--since` on. Exits with the
/// command's exit code (128+N if signal N ended it, 127 if it couldn't start), 0 for `--until`,
/// 1 for `--fail-on`, 124 for a stall or timeout and 125 if outwait failed.
#[derive(Debug, Args)]
pub(crate) struct WaitArgs {
    /// Job id, or a name for that name's latest job.
    id: String,
    #[command(flatten)]
    options: WaitOptions,
    /// Match output from this cursor on (from an earlier `wait`, `read` or `status`).
    #[arg(long, value_name = "CURSOR", default_value_t = 0)]
    since: u64,
    /// Print one JSON object.
    #[arg(long)]
    pub(crate) json: bool,
}

pub(crate) fn wait(args: &WaitArgs) -> Result<u8, Failure> {
    wait_and_report(
        &super::find(&args.id)?,
        &args.options,
        args.since,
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
    let timeout = match options.timeout {
        Some(Timeout::Never) => None,
        Some(Timeout::After(timeout)) => Some(timeout),
        None => Some(DEFAULT_TIMEOUT),
    };
    let conditions = Conditions {
        until: options.until.clone(),
        fail_on: options.fail_on.clone(),
        stall: options.stall,
        timeout,
        since,
        cancel: None,
    };
    let (outcome, report) = wait_report(
        dir,
        &conditions,
        TailLimit {
            lines: options.tail,
            max_bytes: options.max_bytes,
            json,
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
