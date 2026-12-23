//! Waiting for processes and files that are not a job
//! ([ADR 0020](https://github.com/brianporeilly/outwait/blob/main/docs/explanation/decisions/0020-wait-for-what-ow-did-not-start.md)):
//! for processes to end, for a line in a file, or for the file to have content.
//!
//! There is no supervisor here, so an exit code can't be known, and changes are only seen by
//! looking again.

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use crate::job::tree;
use crate::normalize::{Options, normalize};
use crate::view::Tail;
use crate::wait::{Conditions, Fired, looks_like_prompt};

/// How long to pause between looks: this at first, then twice as long each time without a change.
const MIN_PAUSE: Duration = Duration::from_millis(50);
const MAX_PAUSE: Duration = Duration::from_secs(1);

/// A line longer than this is taken in parts.
const MAX_LINE: usize = 1 << 20;

const PLAIN: Options = Options {
    color: false,
    max_chars: 0,
};

/// What to wait for.
#[derive(Debug, Clone, Default)]
pub struct Target {
    /// End when none of these processes runs (`fired: ended`). `None`: don't look at processes.
    pub pids: Option<Vec<u32>>,
    /// Match lines of this file, which needn't exist yet. Without processes, a pattern or a stall
    /// limit, end when it has content (`fired: content`).
    pub file: Option<PathBuf>,
}

/// A line of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FileLine {
    /// Its text without escape sequences or the line break.
    pub text: String,
    /// It has no line break yet.
    pub partial: bool,
    /// The byte offset just after it.
    pub end: u64,
}

/// How a wait ended.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Outcome {
    /// Why it ended.
    pub fired: Fired,
    /// The line that matched, for [`Fired::Match`] and [`Fired::FailMatch`].
    pub matched: Option<FileLine>,
    /// The processes that still run.
    pub running: Vec<u32>,
    /// Processes that weren't waited for because they run this very command, for example the shell
    /// that called it: they can't end first.
    pub own: Vec<u32>,
    /// The last lines of the file, from `since` on.
    pub tail: Vec<FileLine>,
    /// The file's size when last read; `None` if it doesn't exist.
    pub size: Option<u64>,
    /// For [`Fired::Stall`]: the last unfinished line looks like a prompt waiting for input.
    pub likely_prompt: bool,
}

/// Waits until one of `conditions` holds for `target`. `conditions.since` is a byte offset in the
/// file; `tail` says how many of its last lines to return.
///
/// # Errors
///
/// If the file can't be read (it not existing is no error), or the processes can't be listed.
pub fn wait(target: &Target, conditions: &Conditions, tail: Tail) -> io::Result<Outcome> {
    let started = Instant::now();
    let mut processes = target.pids.as_deref().map(Processes::new).transpose()?;
    let mut file = target
        .file
        .as_deref()
        .map(|path| Follower::new(path, conditions.since, tail));
    let content_ends = target.pids.is_none()
        && conditions.until.is_none()
        && conditions.fail_on.is_none()
        && conditions.stall.is_none();
    let mut last_change = started;
    let mut pause = MIN_PAUSE;
    loop {
        // The processes first: what one wrote before it ended is then in the file when it's read.
        let changed = processes.as_mut().map_or(Ok(false), Processes::poll)?;
        let ended = processes
            .as_ref()
            .is_some_and(|processes| processes.running.is_empty());
        let mut matched = None;
        let mut grew = false;
        if let Some(file) = &mut file {
            grew = file.poll(|line| {
                if matched.is_none() {
                    matched = conditions
                        .check(&line.text)
                        .map(|fired| (fired, line.clone()));
                }
            })?;
        }
        let now = Instant::now();
        if grew {
            last_change = now;
        }
        pause = if grew || changed {
            MIN_PAUSE
        } else {
            (pause * 2).min(MAX_PAUSE)
        };
        let passed = |limit: Option<Duration>, since| {
            limit.is_some_and(|limit| now.duration_since(since) >= limit)
        };
        let has_content = file.as_ref().is_some_and(|file| file.size > Some(0));
        let fired = if let Some((fired, _)) = &matched {
            Some(*fired)
        } else if ended {
            Some(Fired::Ended)
        } else if content_ends && has_content {
            Some(Fired::Content)
        } else if passed(conditions.stall, last_change) {
            Some(Fired::Stall)
        } else if passed(conditions.timeout, started) {
            Some(Fired::Timeout)
        } else {
            None
        };
        if let Some(fired) = fired {
            let (running, own) = processes.map_or_else(Default::default, |processes| {
                let running = processes.running.into_iter().map(|(pid, _)| pid);
                (running.collect(), processes.own)
            });
            let size = file.as_ref().and_then(|file| file.size);
            let tail = file.map_or_else(Vec::new, Follower::into_tail);
            let likely_prompt = fired == Fired::Stall
                && tail
                    .last()
                    .is_some_and(|line| line.partial && looks_like_prompt(&line.text));
            return Ok(Outcome {
                fired,
                matched: matched.map(|(_, line)| line),
                running,
                own,
                tail,
                size,
                likely_prompt,
            });
        }
        let left = [
            conditions.timeout.map(|limit| started + limit),
            conditions.stall.map(|limit| last_change + limit),
        ]
        .into_iter()
        .flatten()
        .map(|at| at.saturating_duration_since(now))
        .min();
        thread::sleep(left.map_or(pause, |left| left.min(pause)));
    }
}

/// Processes to wait for, each with what tells it from a later one with the same pid.
struct Processes {
    running: Vec<(u32, Option<String>)>,
    own: Vec<u32>,
}

impl Processes {
    fn new(pids: &[u32]) -> io::Result<Self> {
        let ancestors = tree::ancestors()?;
        let (own, others): (Vec<u32>, Vec<u32>) =
            pids.iter().partition(|pid| ancestors.contains(pid));
        Ok(Self {
            running: others
                .into_iter()
                .map(|pid| (pid, tree::identity(pid)))
                .collect(),
            own,
        })
    }

    /// Drops the processes that have ended; returns whether there were any.
    fn poll(&mut self) -> io::Result<bool> {
        let before = self.running.len();
        let alive = tree::alive()?;
        self.running
            .retain(|(pid, identity)| alive.contains(pid) && tree::identity(*pid) == *identity);
        Ok(self.running.len() < before)
    }
}

/// Reads what is added to a file.
struct Follower {
    path: PathBuf,
    /// How far it was read.
    offset: u64,
    /// What follows the last line break.
    partial: Vec<u8>,
    size: Option<u64>,
    limit: Tail,
    tail: VecDeque<FileLine>,
    tail_bytes: usize,
}

impl Follower {
    fn new(path: &Path, since: u64, limit: Tail) -> Self {
        Self {
            path: path.to_owned(),
            offset: since,
            partial: Vec::new(),
            size: None,
            limit,
            tail: VecDeque::new(),
            tail_bytes: 0,
        }
    }

    /// Reads what is new and calls `see` for each line, also an unfinished last one. Returns whether
    /// there was anything new.
    fn poll(&mut self, mut see: impl FnMut(&FileLine)) -> io::Result<bool> {
        let metadata = match fs::metadata(&self.path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                self.size = None;
                return Ok(false);
            }
            Err(error) => return Err(error),
        };
        if !metadata.is_file() {
            // Reading a pipe or terminal would take its content from its reader.
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                format!("{} is not a regular file", self.path.display()),
            ));
        }
        let size = metadata.len();
        self.size = Some(size);
        if size < self.offset {
            // Started over, for example by `> file`.
            self.offset = 0;
            self.partial.clear();
        }
        if size == self.offset {
            return Ok(false);
        }
        let mut file = File::open(&self.path)?;
        file.seek(SeekFrom::Start(self.offset))?;
        let mut buffer = vec![0; 64 << 10];
        loop {
            let read = file.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            for piece in buffer[..read].split_inclusive(|byte| *byte == b'\n') {
                self.partial.extend_from_slice(piece);
                self.offset += piece.len() as u64;
                if piece.ends_with(b"\n") || self.partial.len() >= MAX_LINE {
                    let line = self.line(false);
                    self.partial.clear();
                    see(&line);
                    self.keep(line);
                }
            }
        }
        if !self.partial.is_empty() {
            see(&self.line(true));
        }
        Ok(true)
    }

    fn line(&self, partial: bool) -> FileLine {
        let text = self.partial.strip_suffix(b"\n").unwrap_or(&self.partial);
        FileLine {
            text: normalize(text, &PLAIN),
            partial,
            end: self.offset,
        }
    }

    fn keep(&mut self, line: FileLine) {
        self.tail_bytes += line.text.len() + 1;
        self.tail.push_back(line);
        while self.tail.len() > self.limit.lines
            || (self.limit.bytes != 0 && self.tail_bytes > self.limit.bytes && self.tail.len() > 1)
        {
            if let Some(line) = self.tail.pop_front() {
                self.tail_bytes -= line.text.len() + 1;
            }
        }
    }

    fn into_tail(mut self) -> Vec<FileLine> {
        if !self.partial.is_empty() {
            let line = self.line(true);
            self.keep(line);
        }
        self.tail.into()
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use regex::Regex;

    use super::*;

    const TAIL: Tail = Tail { lines: 2, bytes: 0 };

    fn lines(follower: &mut Follower) -> Vec<(String, bool)> {
        let mut seen = Vec::new();
        follower
            .poll(|line| seen.push((line.text.clone(), line.partial)))
            .expect("reads the file");
        seen
    }

    fn line(text: &str, partial: bool) -> (String, bool) {
        (text.to_owned(), partial)
    }

    #[test]
    fn follows_a_file_that_grows_and_starts_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log");
        let mut follower = Follower::new(&path, 0, TAIL);
        assert_eq!(lines(&mut follower), []);
        assert_eq!(follower.size, None);

        let mut file = File::create(&path).unwrap();
        file.write_all(b"\x1b[32m1\x1b[0m\r\ntw").unwrap();
        assert_eq!(lines(&mut follower), [line("1", false), line("tw", true)]);
        assert_eq!(lines(&mut follower), []);
        file.write_all(b"o\nthree\n").unwrap();
        assert_eq!(
            lines(&mut follower),
            [line("two", false), line("three", false)]
        );
        fs::write(&path, "new\n").unwrap();
        assert_eq!(lines(&mut follower), [line("new", false)]);
        let tail: Vec<String> = follower.into_tail().into_iter().map(|l| l.text).collect();
        assert_eq!(tail, ["three", "new"]);
    }

    #[test]
    fn matches_from_an_offset() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log");
        fs::write(&path, "ok 1\nok 2\n").unwrap();
        let target = Target {
            file: Some(path),
            ..Target::default()
        };
        let mut conditions = Conditions {
            until: Some(Regex::new("^ok").unwrap()),
            timeout: Some(Duration::ZERO),
            ..Conditions::default()
        };
        for expected in ["ok 1", "ok 2"] {
            let matched = wait(&target, &conditions, TAIL).unwrap().matched.unwrap();
            assert_eq!(matched.text, expected);
            conditions.since = matched.end;
        }
        let outcome = wait(&target, &conditions, TAIL).unwrap();
        assert_eq!(outcome.fired, Fired::Timeout);
    }

    #[test]
    fn does_not_wait_for_its_own_callers() {
        let me = std::process::id();
        let outcome = wait(
            &Target {
                pids: Some(vec![
                    me,
                    rustix::process::getppid()
                        .map_or(1, |pid| u32::try_from(pid.as_raw_pid()).unwrap()),
                ]),
                file: None,
            },
            &Conditions::default(),
            TAIL,
        )
        .unwrap();
        assert_eq!(outcome.fired, Fired::Ended);
        assert_eq!(outcome.own.len(), 2);
    }
}
