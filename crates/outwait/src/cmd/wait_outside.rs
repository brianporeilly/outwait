//! `outwait wait --pid` and `--file`: waiting for what isn't a job.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use outwait_core::normalize::{Options, normalize};
use outwait_core::outside::{self, FileLine, Outcome, Target};
use outwait_core::view::Tail;
use outwait_core::wait::{Conditions, Fired};
use serde::Serialize;

use crate::units::format_duration;
use crate::{Failure, exit};

/// Lines are cut here in the output, as in a job's report.
const SHOWN: Options = Options {
    color: false,
    max_chars: 2000,
};

#[derive(Debug, Serialize)]
struct Reply<'a> {
    v: u32,
    fired: Fired,
    /// The processes that still run.
    #[serde(skip_serializing_if = "Option::is_none")]
    running: Option<&'a [u32]>,
    /// Processes that weren't waited for, because they run this command.
    #[serde(skip_serializing_if = "<[u32]>::is_empty")]
    own: &'a [u32],
    #[serde(skip_serializing_if = "Option::is_none")]
    file: Option<&'a Path>,
    /// The file's size; `null` if it doesn't exist.
    size: Option<u64>,
    #[serde(rename = "match", skip_serializing_if = "Option::is_none")]
    matched: Option<Match>,
    #[serde(skip_serializing_if = "Option::is_none")]
    likely_prompt: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stall_s: Option<f64>,
    timeout_s: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tail: Option<Vec<String>>,
}

#[derive(Debug, Serialize)]
struct Match {
    text: String,
    partial: bool,
    cursor: u64,
}

fn shown(line: &FileLine) -> String {
    normalize(line.text.as_bytes(), &SHOWN)
}

/// Waits, then prints how it ended.
pub(super) fn wait(
    pids: Option<Vec<u32>>,
    file: Option<PathBuf>,
    conditions: &Conditions,
    tail: Tail,
    json: bool,
) -> Result<u8, Failure> {
    let target = Target { pids, file };
    let outcome = outside::wait(&target, conditions, tail)?;
    let mut out = std::io::stdout().lock();
    if json {
        let reply = reply(&target, conditions, &outcome);
        serde_json::to_writer(&mut out, &reply)?;
        writeln!(out)?;
    } else {
        for line in &outcome.tail {
            writeln!(out, "{}", shown(line))?;
        }
        writeln!(out, "{}", summary(&target, conditions, &outcome))?;
        out.flush()?;
        notes(&target, &outcome)?;
    }
    Ok(match outcome.fired {
        Fired::FailMatch => exit::FAIL_MATCH,
        // The line it waited for never came.
        Fired::Ended if conditions.until.is_some() => exit::FAIL_MATCH,
        Fired::Timeout | Fired::Stall => exit::TIMEOUT,
        _ => exit::SUCCESS,
    })
}

fn reply<'a>(target: &'a Target, conditions: &Conditions, outcome: &'a Outcome) -> Reply<'a> {
    let is_stall = outcome.fired == Fired::Stall;
    let seconds = |limit: Option<Duration>| limit.map(|limit| limit.as_secs_f64());
    Reply {
        v: 1,
        fired: outcome.fired,
        running: target.pids.as_ref().map(|_| outcome.running.as_slice()),
        own: &outcome.own,
        file: target.file.as_deref(),
        size: outcome.size,
        matched: outcome.matched.as_ref().map(|line| Match {
            text: shown(line),
            partial: line.partial,
            cursor: line.end,
        }),
        likely_prompt: is_stall.then_some(outcome.likely_prompt),
        stall_s: seconds(conditions.stall).filter(|_| is_stall),
        timeout_s: seconds(conditions.timeout),
        tail: target
            .file
            .as_ref()
            .map(|_| outcome.tail.iter().map(shown).collect()),
    }
}

/// One line that says how it ended.
fn summary(target: &Target, conditions: &Conditions, outcome: &Outcome) -> String {
    let file = target
        .file
        .as_ref()
        .map_or_else(String::new, |file| file.display().to_string());
    let after = |limit: Option<Duration>| format_duration(limit.unwrap_or_default().as_secs_f64());
    let line = outcome.matched.as_ref().map_or_else(String::new, shown);
    let mut text = match outcome.fired {
        Fired::Match => format!("matched `{line}` in {file}"),
        Fired::FailMatch => format!("failure matched `{line}` in {file}"),
        Fired::Content => format!("{file} has content"),
        Fired::Stall => format!("nothing new in {file} for {}", after(conditions.stall)),
        Fired::Timeout => format!("timed out waiting after {}", after(conditions.timeout)),
        _ if conditions.until.is_some() => {
            format!("no process is left, and no line of {file} matched")
        }
        _ => "no process is left; the exit code can't be known".to_owned(),
    };
    if !outcome.running.is_empty() {
        text.push_str(": still running: ");
        text.push_str(&list(&outcome.running));
    }
    if target.file.is_some() && outcome.size.is_none() {
        text.push_str("; the file doesn't exist");
    }
    if outcome.likely_prompt {
        text.push_str("; it looks like it is waiting for input");
    }
    text
}

fn notes(target: &Target, outcome: &Outcome) -> std::io::Result<()> {
    let mut err = std::io::stderr().lock();
    if !outcome.own.is_empty() {
        writeln!(
            err,
            "note: didn't wait for pid {}, which runs this command",
            list(&outcome.own)
        )?;
    }
    if let (Some(line), Some(file)) = (&outcome.matched, &target.file) {
        writeln!(
            err,
            "note: `--file {} --since {}` waits on what comes after this line",
            file.display(),
            line.end
        )?;
    }
    Ok(())
}

fn list(pids: &[u32]) -> String {
    let pids: Vec<String> = pids.iter().map(u32::to_string).collect();
    pids.join(", ")
}
