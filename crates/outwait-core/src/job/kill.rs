//! Stopping a job's processes (`outwait kill`).

use std::str::FromStr;
use std::thread;
use std::time::{Duration, Instant};

use super::{
    JOB_SCHEMA_VERSION, JobDir, JobError, JobState, KillRequest, LostCommand, files, fsutil, tree,
};

/// How often to look whether signalled processes are gone.
const POLL: Duration = Duration::from_millis(20);
/// How long to wait for processes to die after `SIGKILL`.
const AFTER_KILL: Duration = Duration::from_secs(2);

/// A signal `outwait kill` can send.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Signal {
    /// `SIGTERM` (15): ask to stop.
    Term,
    /// `SIGINT` (2): as Ctrl-C.
    Int,
    /// `SIGHUP` (1): as a closed terminal.
    Hup,
    /// `SIGKILL` (9): stop at once; can't be caught.
    Kill,
}

impl Signal {
    /// The signal number.
    #[must_use]
    pub fn number(self) -> i32 {
        self.to_rustix().as_raw()
    }

    /// The name without `SIG`, for example `TERM`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Term => "TERM",
            Self::Int => "INT",
            Self::Hup => "HUP",
            Self::Kill => "KILL",
        }
    }

    pub(crate) fn to_rustix(self) -> rustix::process::Signal {
        match self {
            Self::Term => rustix::process::Signal::TERM,
            Self::Int => rustix::process::Signal::INT,
            Self::Hup => rustix::process::Signal::HUP,
            Self::Kill => rustix::process::Signal::KILL,
        }
    }
}

/// Parses `TERM`, `SIGTERM`, `term` or `15` (and likewise for the others).
impl FromStr for Signal {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let upper = text.to_ascii_uppercase();
        let name = upper.strip_prefix("SIG").unwrap_or(&upper);
        [Self::Term, Self::Int, Self::Hup, Self::Kill]
            .into_iter()
            .find(|signal| signal.name() == name || signal.number().to_string() == name)
            .ok_or_else(|| format!("unknown signal `{text}`: use TERM, INT, HUP or KILL"))
    }
}

/// How to stop a job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct KillOptions {
    /// The first signal.
    pub signal: Signal,
    /// How long to wait after the first signal before sending `SIGKILL` to what is left.
    pub grace: Duration,
}

impl Default for KillOptions {
    /// `SIGTERM`, then `SIGKILL` after 10 seconds.
    fn default() -> Self {
        Self {
            signal: Signal::Term,
            grace: Duration::from_secs(10),
        }
    }
}

impl KillOptions {
    /// `signal`, then `SIGKILL` after `grace`.
    #[must_use]
    pub fn new(signal: Signal, grace: Duration) -> Self {
        Self { signal, grace }
    }
}

/// What [`kill`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct KillReport {
    /// Processes sent the first signal.
    pub signalled: Vec<u32>,
    /// Processes still alive after the grace period, sent `SIGKILL`.
    pub escalated: Vec<u32>,
    /// Processes still alive at the end (normally none).
    pub remaining: Vec<u32>,
}

/// Stops every process of a job: the running command, or what it left behind
/// ([ADR 0011](https://github.com/brianporeilly/outwait/blob/main/docs/explanation/decisions/0011-a-job-ends-twice.md)).
///
/// Sends `options.signal`, waits up to `options.grace` for the processes to go, then sends
/// `SIGKILL` to what is left. If the command is still running, writes `kill.json` first so its
/// exit is recorded as killed. Once the processes are gone, waits briefly (up to 2 s) for the
/// supervisor to record the exit and finish draining. Returns at once with an empty report if
/// nothing of the job is running.
///
/// A job whose supervisor is gone (`lost`) is found by its process group only. Processes that turn
/// out not to be the job's are left alone; in doubt ([`LostCommand::Unknown`]) they are stopped.
///
/// # Errors
///
/// Errors reading the job directory or writing `kill.json`, and [`JobError::ProcessList`] if
/// the job's processes can't be listed. Failing to signal a process is not an error; it shows
/// in [`KillReport::remaining`].
pub fn kill(dir: &JobDir, options: &KillOptions) -> Result<KillReport, JobError> {
    let state = dir.state()?;
    let supervisor_alive = match &state {
        JobState::Starting
        | JobState::Exited {
            draining: false, ..
        } => {
            return Ok(KillReport::default());
        }
        JobState::Running | JobState::Exited { draining: true, .. } => true,
        JobState::Lost => {
            if dir.lost_command()? == LostCommand::Gone {
                return Ok(KillReport::default());
            }
            false
        }
    };
    let Some((command, supervisor)) = dir.pids()? else {
        return Ok(KillReport::default());
    };
    let supervisor = supervisor_alive.then_some(supervisor);
    let mut report = KillReport {
        signalled: tree::members(command, supervisor)
            .map_err(|source| JobError::ProcessList { source })?,
        ..KillReport::default()
    };
    // While waiting, a failed listing counts as "still there", so it ends in `remaining`
    // rather than in a false all-clear.
    let last = std::cell::RefCell::new(report.signalled.clone());
    let members = || {
        let now = tree::members(command, supervisor).unwrap_or_else(|_| last.borrow().clone());
        last.replace(now.clone());
        now
    };
    if report.signalled.is_empty() {
        return Ok(report);
    }
    if matches!(state, JobState::Running | JobState::Lost) {
        let request = KillRequest {
            v: JOB_SCHEMA_VERSION,
            signal: options.signal.number(),
            unix_ms: fsutil::now_unix_ms(),
        };
        fsutil::write_json_atomic(&dir.file(files::KILL), &request)?;
    }
    tree::signal(command, &report.signalled, options.signal.to_rustix());
    let left = wait_until_gone(&members, options.grace);
    if left.is_empty() || options.signal == Signal::Kill {
        report.remaining = left;
    } else {
        tree::signal(command, &left, rustix::process::Signal::KILL);
        report.escalated = left;
        report.remaining = wait_until_gone(&members, AFTER_KILL);
    }
    if report.remaining.is_empty() && supervisor_alive {
        wait_for_supervisor(dir);
    }
    Ok(report)
}

/// Gives the supervisor a moment to record the exit and the drain, so a `status` right after
/// `kill` sees the job settled. Not finishing in time is not an error.
fn wait_for_supervisor(dir: &JobDir) {
    let deadline = Instant::now() + AFTER_KILL;
    while Instant::now() < deadline {
        match dir.state() {
            Ok(JobState::Running | JobState::Exited { draining: true, .. }) => {
                thread::sleep(POLL);
            }
            _ => return,
        }
    }
}

fn wait_until_gone(members: &impl Fn() -> Vec<u32>, limit: Duration) -> Vec<u32> {
    let deadline = Instant::now() + limit;
    loop {
        let left = members();
        if left.is_empty() || Instant::now() >= deadline {
            return left;
        }
        thread::sleep(POLL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_signals() {
        for text in ["TERM", "term", "SIGTERM", "sigterm", "15"] {
            assert_eq!(text.parse(), Ok(Signal::Term), "{text}");
        }
        assert_eq!("KILL".parse(), Ok(Signal::Kill));
        assert_eq!("2".parse(), Ok(Signal::Int));
        assert_eq!("hup".parse(), Ok(Signal::Hup));
        assert!("USR1".parse::<Signal>().is_err());
        assert!("".parse::<Signal>().is_err());
    }

    #[test]
    fn numbers_and_names() {
        assert_eq!(Signal::Term.number(), 15);
        assert_eq!(Signal::Kill.number(), 9);
        assert_eq!(Signal::Kill.name(), "KILL");
    }
}
