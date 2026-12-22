//! Samples how much memory a job uses while it runs
//! ([ADR 0018](https://github.com/brianporeilly/outwait/blob/main/docs/explanation/decisions/0018-peak-memory-is-sampled.md)).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use crate::job::tree;

/// Time to the first sample; each later one takes twice as long, up to [`SLOWEST`].
const FIRST: Duration = Duration::from_millis(100);
/// Time between samples of a job that runs for a while. Outside Linux a sample starts `ps`.
const SLOWEST: Duration = Duration::from_secs(if cfg!(target_os = "linux") { 1 } else { 5 });

/// Samples a job's memory on its own thread until dropped.
#[derive(Debug)]
pub(crate) struct Sampler {
    peak: Arc<AtomicU64>,
    /// Closing it ends the thread.
    _stop: mpsc::Sender<()>,
}

impl Sampler {
    /// Starts sampling the processes of the job whose command is `command`. Call it in the job's
    /// supervisor.
    pub(crate) fn start(command: u32) -> Self {
        let peak = Arc::new(AtomicU64::new(0));
        let (stop, stopped) = mpsc::channel::<()>();
        let seen = Arc::clone(&peak);
        thread::spawn(move || {
            let mut interval = FIRST;
            while stopped.recv_timeout(interval) == Err(RecvTimeoutError::Timeout) {
                match tree::resident(command, Some(std::process::id())) {
                    Ok(bytes) => {
                        seen.fetch_max(bytes, Ordering::Relaxed);
                    }
                    Err(error) => tracing::debug!(%error, "cannot sample the job's memory"),
                }
                interval = (interval * 2).min(SLOWEST);
            }
        });
        Self { peak, _stop: stop }
    }

    /// The most memory seen so far, in bytes: the resident memory of all processes added up.
    pub(crate) fn peak(&self) -> u64 {
        self.peak.load(Ordering::Relaxed)
    }
}
