//! Waiting on a job: for its exit, for a line of output to match, for it to go quiet, or for a
//! time limit; and [following](follow) its output as it is written.
//!
//! [`wait`] polls the job's state and follows its log from a cursor, so output written before
//! the wait began is matched too. Lines are matched in the [normalized](crate::normalize) form,
//! without color and uncut, so escape sequences never hide a match. When several conditions hold
//! at the same check, the first of these wins: [`Fired::FailMatch`], [`Fired::Match`],
//! [`Fired::Exit`], [`Fired::Lost`], [`Fired::Stall`], [`Fired::Timeout`], [`Fired::Cancelled`].

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use regex::Regex;
use serde::Serialize;

use crate::job::{JobDir, JobError, JobState, files};
use crate::log::LogError;
use crate::normalize::{Options, normalize};
use crate::sys::follow::Watcher;
use crate::view::{Follower, Line};

/// How long to give a job that exited without leftovers to finish draining.
const SETTLE: Duration = Duration::from_secs(1);

/// What to wait for. The job's exit always ends a wait.
#[derive(Debug, Clone, Default)]
pub struct Conditions {
    /// End when a line matches (`fired: match`).
    pub until: Option<Regex>,
    /// End when a line matches, as a failure (`fired: fail_match`).
    pub fail_on: Option<Regex>,
    /// End when the job has written nothing for this long during the wait (`fired: stall`).
    pub stall: Option<Duration>,
    /// End after this long (`fired: timeout`). `None`: no limit.
    pub timeout: Option<Duration>,
    /// Where in the log to start matching (0: the start).
    pub since: u64,
    /// End soon after another thread sets this (`fired: cancelled`).
    pub cancel: Option<Arc<AtomicBool>>,
}

/// Why a wait ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Fired {
    /// A line matched `fail_on`.
    FailMatch,
    /// A line matched `until`.
    Match,
    /// The command exited (or never started).
    Exit,
    /// The supervisor died without recording an exit.
    Lost,
    /// No output for the `stall` duration.
    Stall,
    /// The `timeout` passed.
    Timeout,
    /// `cancel` was set.
    Cancelled,
    /// The processes that aren't a job have ended ([`crate::outside`]).
    Ended,
    /// The file has content ([`crate::outside`]).
    Content,
}

/// How a wait ended.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Outcome {
    /// Why it ended.
    pub fired: Fired,
    /// The line that matched, for [`Fired::Match`] and [`Fired::FailMatch`].
    pub matched: Option<Line>,
    /// For [`Fired::Stall`]: the last unfinished line looks like a prompt waiting for input.
    pub likely_prompt: bool,
}

/// An error while waiting.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum WaitError {
    /// Reading the job's state failed.
    #[error(transparent)]
    Job(#[from] JobError),
    /// Reading the job's log failed.
    #[error(transparent)]
    Log(#[from] LogError),
}

const PLAIN: Options = Options {
    color: false,
    max_chars: 0,
};

/// Waits on the job in `dir` until one of `conditions` holds.
///
/// # Errors
///
/// [`WaitError`] if the job's state or log can't be read.
pub fn wait(dir: &JobDir, conditions: &Conditions) -> Result<Outcome, WaitError> {
    let started = Instant::now();
    let deadline = conditions.timeout.map(|timeout| started + timeout);
    let mut follower = Follower::new(&dir.file(files::LOG), conditions.since);
    let mut watcher = Watcher::new(dir.path());
    let mut last_output = started;
    let outcome = |fired, matched| Outcome {
        fired,
        matched,
        likely_prompt: false,
    };
    loop {
        // The state first: output written before an exit is then in the log when it's read.
        let state = dir.state()?;
        let mut matched = None;
        if follower.poll(|line| {
            if matched.is_none() {
                matched = check(conditions, line);
            }
        })? {
            last_output = Instant::now();
            watcher.saw_change();
        }
        if matched.is_none() {
            // A line still being written can match too, for example a prompt.
            matched = follower
                .partials()
                .into_iter()
                .find_map(|line| check(conditions, line));
        }
        if let Some((fired, line)) = matched {
            return Ok(outcome(fired, Some(line)));
        }
        match state {
            JobState::Exited { exit, draining } => {
                // Nothing was left behind, so the drain is a moment away; let it finish so the
                // report doesn't say "still draining" for a job that is simply over.
                if draining && exit.lingering.is_none() {
                    settle(dir);
                }
                return Ok(outcome(Fired::Exit, None));
            }
            JobState::Lost => return Ok(outcome(Fired::Lost, None)),
            _ => {}
        }
        let now = Instant::now();
        if conditions
            .stall
            .is_some_and(|stall| now.duration_since(last_output) >= stall)
        {
            let likely_prompt = follower
                .partials()
                .iter()
                .max_by_key(|line| line.ts_ns)
                .is_some_and(|line| looks_like_prompt(&normalize(&line.text, &PLAIN)));
            return Ok(Outcome {
                fired: Fired::Stall,
                matched: None,
                likely_prompt,
            });
        }
        if deadline.is_some_and(|deadline| now >= deadline) {
            return Ok(outcome(Fired::Timeout, None));
        }
        if conditions
            .cancel
            .as_ref()
            .is_some_and(|cancel| cancel.load(Ordering::Relaxed))
        {
            return Ok(outcome(Fired::Cancelled, None));
        }
        // Until something changes, a deadline passes, or the watcher's longest sleep (the job's
        // drain, a released lock, makes no file event).
        let mut pause = Duration::MAX;
        if let Some(deadline) = deadline {
            pause = pause.min(deadline - now);
        }
        if let Some(stall) = conditions.stall {
            pause = pause.min((last_output + stall).saturating_duration_since(now));
        }
        watcher.wait(pause);
    }
}

/// Follows the job's output from `since` until the job is drained (its output closed and no
/// process left), the job is lost, or `timeout` passes, calling `emit` for each line as it is
/// completed and, at the end, for lines left without a newline.
///
/// Returns why it ended: [`Fired::Exit`] once drained, [`Fired::Lost`] or [`Fired::Timeout`]; or
/// `None` if `emit` returned `false` to stop early.
///
/// # Errors
///
/// [`WaitError`] if the job's state or log can't be read.
pub fn follow(
    dir: &JobDir,
    since: u64,
    timeout: Option<Duration>,
    mut emit: impl FnMut(&Line) -> bool,
) -> Result<Option<Fired>, WaitError> {
    let deadline = timeout.map(|timeout| Instant::now() + timeout);
    let mut follower = Follower::new(&dir.file(files::LOG), since);
    let mut watcher = Watcher::new(dir.path());
    let mut stopped = false;
    loop {
        // The state first: once drained, everything is in the log when it's read.
        let state = dir.state()?;
        let progressed = follower.poll(|line| {
            if !stopped {
                stopped = !emit(&line);
            }
        })?;
        if stopped {
            return Ok(None);
        }
        if progressed {
            watcher.saw_change();
        }
        let fired = match state {
            JobState::Exited {
                draining: false, ..
            } => Some(Fired::Exit),
            JobState::Lost => Some(Fired::Lost),
            _ if deadline.is_some_and(|deadline| Instant::now() >= deadline) => {
                Some(Fired::Timeout)
            }
            _ => None,
        };
        if let Some(fired) = fired {
            for line in follower.partials() {
                if !emit(&line) {
                    return Ok(None);
                }
            }
            return Ok(Some(fired));
        }
        let pause = deadline.map_or(Duration::MAX, |deadline| {
            deadline.saturating_duration_since(Instant::now())
        });
        watcher.wait(pause);
    }
}

/// Which condition `line` meets, if any; `fail_on` first.
fn check(conditions: &Conditions, line: Line) -> Option<(Fired, Line)> {
    if conditions.fail_on.is_none() && conditions.until.is_none() {
        return None;
    }
    let fired = conditions.check(&normalize(&line.text, &PLAIN))?;
    Some((fired, line))
}

impl Conditions {
    /// Which condition a line's plain text meets, if any; `fail_on` first.
    pub(crate) fn check(&self, text: &str) -> Option<Fired> {
        let matches = |re: &Option<Regex>| re.as_ref().is_some_and(|re| re.is_match(text));
        if matches(&self.fail_on) {
            Some(Fired::FailMatch)
        } else if matches(&self.until) {
            Some(Fired::Match)
        } else {
            None
        }
    }
}

/// Waits up to [`SETTLE`] for a job to finish draining.
fn settle(dir: &JobDir) {
    let deadline = Instant::now() + SETTLE;
    while Instant::now() < deadline
        && matches!(dir.state(), Ok(JobState::Exited { draining: true, .. }))
    {
        thread::sleep(Duration::from_millis(5));
    }
}

/// Whether an unfinished line looks like a prompt waiting for input: it ends with `?`, `:` or
/// `>`, or asks for a password or a yes/no answer.
#[must_use]
pub fn looks_like_prompt(line: &str) -> bool {
    let line = line.trim_end();
    let lower = line.to_lowercase();
    line.ends_with(['?', ':', '>'])
        || lower.contains("password")
        || lower.contains("passphrase")
        || ["[y/n]", "(y/n)", "[yes/no]", "(yes/no)"]
            .iter()
            .any(|answer| lower.contains(answer))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts() {
        assert!(looks_like_prompt("Continue? "));
        assert!(looks_like_prompt("Password: "));
        assert!(looks_like_prompt("Proceed [Y/n] "));
        assert!(looks_like_prompt("Overwrite (yes/no)"));
        assert!(looks_like_prompt("Enter passphrase for key"));
        assert!(looks_like_prompt(">"));
        assert!(!looks_like_prompt("compiling 3/10"));
        assert!(!looks_like_prompt(""));
    }
}
