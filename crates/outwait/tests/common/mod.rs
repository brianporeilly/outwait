//! Helpers for end-to-end tests that start jobs through the real `outwait __supervise`.

use std::ffi::OsString;
use std::path::Path;
use std::time::{Duration, Instant};

use outwait_core::job::{
    self, Event, ExitRecord, JobDir, JobSpec, JobState, KillOptions, Signal, Started, files,
};
use outwait_core::log::{Item, LogReader};
use rustix::process::Pid;

pub(crate) const OUTWAIT: &str = env!("CARGO_BIN_EXE_outwait");

/// Stops every process of the job when the test ends, pass or fail.
pub(crate) struct KillOnDrop {
    pub(crate) dir: JobDir,
    pub(crate) pid: u32,
}

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = job::kill(&self.dir, &KillOptions::new(Signal::Kill, Duration::ZERO));
        if let Some(pid) = i32::try_from(self.pid).ok().and_then(Pid::from_raw) {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
    }
}

pub(crate) fn spec(steps: &[&str]) -> JobSpec {
    let mut argv = vec![OsString::from(outwait_testbin::path())];
    argv.extend(steps.iter().map(OsString::from));
    JobSpec::new(argv, ".")
}

pub(crate) fn start(state: &Path, steps: &[&str]) -> (Started, KillOnDrop) {
    start_spec(state, &spec(steps))
}

pub(crate) fn start_spec(state: &Path, spec: &JobSpec) -> (Started, KillOnDrop) {
    let started = job::start(state, spec, Path::new(OUTWAIT)).expect("the job starts");
    let guard = KillOnDrop {
        dir: started.dir.clone(),
        pid: started.pid,
    };
    (started, guard)
}

/// Polls `check` until it returns `Some`, failing the test after 10 seconds.
pub(crate) fn wait_for<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Waits until the command's exit is recorded; returns it and whether the job is draining.
pub(crate) fn wait_for_exit(dir: &JobDir) -> (ExitRecord, bool) {
    wait_for("the command to exit", || {
        match dir.state().expect("the state is readable") {
            JobState::Exited { exit, draining } => Some((exit, draining)),
            JobState::Lost => panic!("the supervisor died"),
            _ => None,
        }
    })
}

/// Waits until the job is completely over.
pub(crate) fn wait_for_drained(dir: &JobDir) -> ExitRecord {
    wait_for("the job to drain", || {
        match dir.state().expect("the state is readable") {
            JobState::Exited {
                exit,
                draining: false,
            } => Some(exit),
            JobState::Lost => panic!("the supervisor died"),
            _ => None,
        }
    })
}

pub(crate) fn output_text(dir: &JobDir) -> String {
    let batch = LogReader::new(dir.file(files::LOG))
        .read(0, usize::MAX)
        .expect("the log is readable");
    batch
        .items
        .into_iter()
        .filter_map(|item| match item {
            Item::Record(record) => {
                Some(String::from_utf8(record.payload).expect("the output is UTF-8"))
            }
            Item::Omitted { .. } => None,
        })
        .collect()
}

/// The event names in `events.jsonl`, in order.
pub(crate) fn event_names(dir: &JobDir) -> Vec<&'static str> {
    dir.events()
        .expect("events are readable")
        .iter()
        .map(|event| match event {
            Event::Started { .. } => "started",
            Event::LogError { .. } => "log_error",
            Event::Exited { .. } => "exited",
            Event::Reaped { .. } => "reaped",
            Event::Drained { .. } => "drained",
            _ => "other",
        })
        .collect()
}

/// Whether the process is alive (zombies count as gone).
pub(crate) fn alive(pid: u32) -> bool {
    let Some(pid) = i32::try_from(pid).ok().and_then(Pid::from_raw) else {
        return false;
    };
    if rustix::process::test_kill_process(pid).is_err() {
        return false;
    }
    // A zombie still accepts signals; on Linux, ask /proc.
    #[cfg(target_os = "linux")]
    if let Ok(stat) = std::fs::read_to_string(format!("/proc/{}/stat", pid.as_raw_pid())) {
        let state = stat.rsplit_once(')').map(|(_, rest)| rest.trim_start());
        return !state.is_some_and(|rest| rest.starts_with('Z'));
    }
    true
}

/// Whether the process is stopped (by `SIGSTOP`).
pub(crate) fn stopped(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
            stat.rsplit_once(')')
                .is_some_and(|(_, rest)| rest.trim_start().starts_with('T'))
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .is_ok_and(|output| {
                String::from_utf8_lossy(&output.stdout)
                    .trim()
                    .starts_with('T')
            })
    }
}
