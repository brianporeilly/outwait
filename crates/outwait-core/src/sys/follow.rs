//! Waking a reader when a job's files change ([ADR 0009]).
//!
//! [`Watcher::wait`] blocks until something in a job directory may have changed: inotify on
//! Linux, kqueue on macOS, and polling elsewhere, when the backend can't be set up, or when
//! `OUTWAIT_POLL=1` is set. Events are hints: after every wake-up the caller re-reads from its
//! cursor and re-checks the job. A wait never lasts longer than [`MAX_SLEEP`], so a lost event
//! costs latency, not progress.
//!
//! [ADR 0009]: https://github.com/brianporeilly/outwait/blob/main/docs/explanation/decisions/0009-follow-logs-with-inotify-kqueue-and-polling.md

use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use crate::job::files;

/// The longest a [`Watcher::wait`] sleeps, whatever the backend.
pub(crate) const MAX_SLEEP: Duration = Duration::from_millis(250);

/// Set to `1` to poll instead of using inotify or kqueue (network file systems, tests).
pub(crate) const POLL_ENV: &str = "OUTWAIT_POLL";

/// The first and shortest polling interval; it doubles while nothing changes, up to
/// [`MAX_SLEEP`].
const MIN_POLL: Duration = Duration::from_millis(10);

/// Wakes a reader when a job directory may have changed.
#[derive(Debug)]
pub(crate) struct Watcher {
    backend: Backend,
    /// The next polling interval, for the polling backend.
    interval: Duration,
}

#[derive(Debug)]
enum Backend {
    #[cfg(target_os = "linux")]
    Inotify(inotify::Inotify),
    #[cfg(target_os = "macos")]
    Kqueue(kqueue::Kqueue),
    Poll,
}

impl Watcher {
    /// Watches the job directory `job_dir` and its log.
    pub(crate) fn new(job_dir: &Path) -> Self {
        let poll = std::env::var_os(POLL_ENV).is_some_and(|value| value == "1");
        let backend = if poll {
            Backend::Poll
        } else {
            native(job_dir).unwrap_or_else(|error| {
                tracing::debug!(%error, "falling back to polling");
                Backend::Poll
            })
        };
        Self {
            backend,
            interval: MIN_POLL,
        }
    }

    /// Whether this watcher polls rather than using inotify or kqueue.
    #[cfg(test)]
    pub(crate) fn polls(&self) -> bool {
        matches!(self.backend, Backend::Poll)
    }

    /// Blocks until something may have changed, or for at most `max` (and never longer than
    /// [`MAX_SLEEP`]).
    pub(crate) fn wait(&mut self, max: Duration) {
        let max = max.min(MAX_SLEEP);
        let result = match &mut self.backend {
            #[cfg(target_os = "linux")]
            Backend::Inotify(inotify) => inotify.wait(max),
            #[cfg(target_os = "macos")]
            Backend::Kqueue(kqueue) => kqueue.wait(max),
            Backend::Poll => {
                thread::sleep(self.interval.min(max));
                self.interval = (self.interval * 2).min(MAX_SLEEP);
                Ok(())
            }
        };
        if let Err(error) = result {
            // Keep going by polling; the caller re-checks after every wake-up anyway.
            tracing::debug!(%error, "watching failed; polling from now on");
            self.backend = Backend::Poll;
            thread::sleep(max);
        }
    }

    /// Tells the watcher that the caller found something new, so polling speeds up again.
    pub(crate) fn saw_change(&mut self) {
        self.interval = MIN_POLL;
    }
}

#[cfg(target_os = "linux")]
fn native(job_dir: &Path) -> std::io::Result<Backend> {
    inotify::Inotify::new(job_dir).map(Backend::Inotify)
}

#[cfg(target_os = "macos")]
fn native(job_dir: &Path) -> std::io::Result<Backend> {
    kqueue::Kqueue::new(job_dir).map(Backend::Kqueue)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn native(_job_dir: &Path) -> std::io::Result<Backend> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "no file watching backend on this platform",
    ))
}

fn log_dir(job_dir: &Path) -> PathBuf {
    job_dir.join(files::LOG)
}

#[cfg(target_os = "linux")]
mod inotify {
    use std::mem::MaybeUninit;
    use std::os::fd::{AsFd, OwnedFd};
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
    use rustix::io::Errno;

    const FLAGS: WatchFlags = WatchFlags::MODIFY
        .union(WatchFlags::CREATE)
        .union(WatchFlags::MOVED_TO)
        .union(WatchFlags::CLOSE_WRITE);

    /// One inotify instance watching the job directory and, once it exists, its log directory.
    #[derive(Debug)]
    pub(super) struct Inotify {
        fd: OwnedFd,
        log_dir: PathBuf,
        log_watched: bool,
    }

    impl Inotify {
        pub(super) fn new(job_dir: &Path) -> std::io::Result<Self> {
            let fd = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?;
            inotify::add_watch(&fd, job_dir, FLAGS)?;
            let mut this = Self {
                fd,
                log_dir: super::log_dir(job_dir),
                log_watched: false,
            };
            this.watch_log();
            Ok(this)
        }

        /// Watches the log directory if that hasn't worked yet (it may not exist).
        fn watch_log(&mut self) {
            if !self.log_watched {
                self.log_watched = inotify::add_watch(&self.fd, &self.log_dir, FLAGS).is_ok();
            }
        }

        pub(super) fn wait(&mut self, max: Duration) -> std::io::Result<()> {
            let timeout = Timespec::try_from(max).unwrap_or(Timespec {
                tv_sec: 0,
                tv_nsec: 250_000_000,
            });
            let mut fds = [PollFd::new(&self.fd, PollFlags::IN)];
            match poll(&mut fds, Some(&timeout)) {
                Ok(_) | Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
            self.drain()?;
            self.watch_log();
            Ok(())
        }

        /// Reads and discards pending events: they only say "look again".
        fn drain(&self) -> std::io::Result<()> {
            let mut buf = [MaybeUninit::<u8>::uninit(); 4096];
            let mut reader = inotify::Reader::new(self.fd.as_fd(), &mut buf);
            loop {
                match reader.next() {
                    Ok(_) => {}
                    Err(Errno::AGAIN | Errno::INTR) => return Ok(()),
                    Err(error) => return Err(error.into()),
                }
            }
        }
    }
}

#[cfg(target_os = "macos")]
#[expect(
    unsafe_code,
    reason = "kevent is unsafe: the descriptors it watches must outlive their registration"
)]
mod kqueue {
    use std::fs::File;
    use std::os::fd::{AsRawFd, OwnedFd};
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use rustix::event::kqueue::{self, Event, EventFilter, EventFlags, VnodeEvents};
    use rustix::io::Errno;

    /// A kqueue watching the job directory, its log directory and the newest log segment.
    ///
    /// Every descriptor registered with the queue is owned here and outlives its registration:
    /// `watched` only grows, and the queue is dropped (closing it) before them, since fields
    /// drop in declaration order.
    #[derive(Debug)]
    pub(super) struct Kqueue {
        queue: OwnedFd,
        watched: Vec<File>,
        log_dir: PathBuf,
        log_watched: bool,
        segment: Option<PathBuf>,
    }

    impl Kqueue {
        pub(super) fn new(job_dir: &Path) -> std::io::Result<Self> {
            let mut this = Self {
                queue: kqueue::kqueue()?,
                watched: Vec::new(),
                log_dir: super::log_dir(job_dir),
                log_watched: false,
                segment: None,
            };
            this.watch(job_dir)?;
            this.refresh();
            Ok(this)
        }

        /// Registers `path` for writes and growth.
        fn watch(&mut self, path: &Path) -> std::io::Result<()> {
            // Directories open read-only too; `O_EVTONLY` would be better but isn't in std.
            let file = File::open(path)?;
            let event = Event::new(
                EventFilter::Vnode {
                    vnode: file.as_raw_fd(),
                    flags: VnodeEvents::WRITE | VnodeEvents::EXTEND,
                },
                EventFlags::ADD | EventFlags::CLEAR,
                std::ptr::null_mut(),
            );
            // With no room for events, kevent only applies the change and returns.
            let mut none: Vec<Event> = Vec::new();
            // SAFETY: `file` is pushed to `self.watched` below and never removed, and
            // `self.queue` is declared (so dropped) before `self.watched`: the descriptor stays
            // valid for as long as the queue exists.
            unsafe { kqueue::kevent(&self.queue, &[event], &mut none, Some(Duration::ZERO))? };
            self.watched.push(file);
            Ok(())
        }

        /// Watches the log directory once it exists, and the newest segment when it changes.
        fn refresh(&mut self) {
            if !self.log_watched {
                let log_dir = self.log_dir.clone();
                self.log_watched = self.watch(&log_dir).is_ok();
            }
            let newest = crate::log::newest_segment(&self.log_dir);
            if let Some(segment) = newest
                .as_ref()
                .filter(|&newest| Some(newest) != self.segment.as_ref())
                && self.watch(segment).is_ok()
            {
                self.segment = newest;
            }
        }

        pub(super) fn wait(&mut self, max: Duration) -> std::io::Result<()> {
            let mut events: Vec<Event> = Vec::with_capacity(8);
            // SAFETY: as in `watch`: every registered descriptor is owned by `self.watched`,
            // which outlives the queue.
            match unsafe { kqueue::kevent(&self.queue, &[], &mut events, Some(max)) } {
                Ok(_) | Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
            self.refresh();
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write;
    use std::time::Instant;

    use super::*;

    /// A watcher with a native backend wakes up soon after a write, well before `MAX_SLEEP`.
    #[test]
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn wakes_on_a_write() {
        let job = tempfile::tempdir().unwrap();
        let log = job.path().join(files::LOG);
        fs::create_dir(&log).unwrap();
        let mut segment = fs::File::create(log.join("0000000000000000.owlog")).unwrap();
        let mut watcher = Watcher::new(job.path());
        if watcher.polls() {
            // OUTWAIT_POLL=1 in the environment.
            return;
        }
        let writer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            segment.write_all(b"x").unwrap();
        });
        let start = Instant::now();
        // A long wait: only a wake-up from the write ends it early.
        let mut woke = false;
        while start.elapsed() < Duration::from_secs(5) {
            watcher.wait(Duration::from_secs(1));
            if start.elapsed() < MAX_SLEEP {
                woke = true;
                break;
            }
        }
        writer.join().unwrap();
        assert!(woke, "no wake-up within {MAX_SLEEP:?} of a write");
    }

    #[test]
    fn polling_backs_off_and_resets() {
        let mut watcher = Watcher {
            backend: Backend::Poll,
            interval: MIN_POLL,
        };
        watcher.wait(Duration::from_secs(1));
        watcher.wait(Duration::from_secs(1));
        assert_eq!(watcher.interval, MIN_POLL * 4);
        watcher.saw_change();
        assert_eq!(watcher.interval, MIN_POLL);
        // `max` bounds the sleep.
        let start = Instant::now();
        watcher.wait(Duration::from_millis(1));
        assert!(start.elapsed() < MIN_POLL * 5);
    }
}
