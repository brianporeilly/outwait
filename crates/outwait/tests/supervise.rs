//! End to end: jobs started through the real `outwait __supervise`, detached from this process.

use std::ffi::OsString;
use std::path::Path;
use std::time::{Duration, Instant};

use assert_cmd::Command;
use outwait_core::job::{self, ErrorInfo, JobDir, JobSpec, JobState, Started, files};
use outwait_core::log::{Item, LogReader};
use rustix::process::{Pid, Signal};

const OUTWAIT: &str = env!("CARGO_BIN_EXE_outwait");

/// Kills the job's process group when the test ends, pass or fail.
struct KillOnDrop(u32);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if let Some(pid) = Pid::from_raw(i32::try_from(self.0).expect("pids fit in i32")) {
            let _ = rustix::process::kill_process_group(pid, Signal::KILL);
        }
    }
}

fn spec(steps: &[&str]) -> JobSpec {
    let mut argv = vec![OsString::from(outwait_testbin::path())];
    argv.extend(steps.iter().map(OsString::from));
    JobSpec::new(argv, ".")
}

fn start(state: &Path, steps: &[&str]) -> (Started, KillOnDrop) {
    let started = job::start(state, &spec(steps), Path::new(OUTWAIT)).expect("the job starts");
    let guard = KillOnDrop(started.pid);
    (started, guard)
}

/// Polls `check` until it returns `Some`, failing the test after 10 seconds.
fn wait_for<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_end(dir: &JobDir) -> JobState {
    wait_for("the job to end", || {
        match dir.state().expect("the state is readable") {
            JobState::Starting | JobState::Running => None,
            other => Some(other),
        }
    })
}

fn stdout_text(dir: &JobDir) -> String {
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

#[test]
fn start_returns_while_the_command_runs_and_a_signal_ends_it() {
    let state = tempfile::tempdir().unwrap();
    let (started, _guard) = start(state.path(), &["out:ready", "sleep:60000"]);

    // The supervisor holds the lock before `start` returns.
    assert_eq!(started.dir.state().unwrap(), JobState::Running);
    wait_for("output", || {
        (stdout_text(&started.dir) == "ready\n").then_some(())
    });

    let pid = Pid::from_raw(i32::try_from(started.pid).unwrap()).unwrap();
    rustix::process::kill_process_group(pid, Signal::TERM).unwrap();
    let JobState::Exited(exit) = wait_for_end(&started.dir) else {
        panic!("the job should have exited")
    };
    assert_eq!(exit.signal, Some(15));
    assert_eq!(exit.exit_code, None);
}

#[test]
fn a_quick_job_records_its_exit_code() {
    let state = tempfile::tempdir().unwrap();
    let (started, _guard) = start(state.path(), &["out:done", "exit:7"]);
    let JobState::Exited(exit) = wait_for_end(&started.dir) else {
        panic!("the job should have exited")
    };
    assert_eq!(exit.exit_code, Some(7));
    assert_eq!(stdout_text(&started.dir), "done\n");
    assert_eq!(started.dir.meta().unwrap().id, started.id);
}

#[test]
fn the_supervisor_and_the_command_are_detached() {
    let state = tempfile::tempdir().unwrap();
    let (started, _guard) = start(state.path(), &["sleep:60000"]);
    let supervisor = Pid::from_raw(i32::try_from(started.supervisor.id()).unwrap()).unwrap();
    let command = Pid::from_raw(i32::try_from(started.pid).unwrap()).unwrap();

    // The supervisor leads its own session; the command leads its own process group in it.
    assert_eq!(
        rustix::process::getsid(Some(supervisor)).unwrap(),
        supervisor
    );
    assert_eq!(rustix::process::getpgid(Some(command)).unwrap(), command);
    assert_eq!(rustix::process::getsid(Some(command)).unwrap(), supervisor);
}

#[test]
fn a_killed_supervisor_leaves_a_lost_job() {
    let state = tempfile::tempdir().unwrap();
    let (mut started, _guard) = start(state.path(), &["sleep:60000"]);
    started.supervisor.kill().unwrap();
    started.supervisor.wait().unwrap();
    assert_eq!(started.dir.state().unwrap(), JobState::Lost);
}

#[test]
fn a_command_that_cannot_start_is_an_error_and_recorded() {
    let state = tempfile::tempdir().unwrap();
    let missing = state.path().join("no-such-program");
    let error = job::start(
        state.path(),
        &JobSpec::new([missing], "."),
        Path::new(OUTWAIT),
    )
    .unwrap_err();
    assert_eq!(error.code(), "spawn_failed");
    let job::JobError::Spawn { id, .. } = error else {
        panic!("unexpected error {error:?}")
    };

    let dir = JobDir::new(state.path().join("jobs").join(id));
    let JobState::Exited(exit) = dir.state().unwrap() else {
        panic!("the failure should be recorded")
    };
    assert_eq!(exit.error.map(|e| e.code), Some("spawn_failed".to_owned()));
}

#[test]
fn a_supervisor_that_fails_early_is_reported() {
    let state = tempfile::tempdir().unwrap();
    // Posing as the supervisor, the fixture rejects `__supervise <dir>` as a script and exits
    // without a handshake.
    let error = job::start(state.path(), &spec(&[]), &outwait_testbin::path()).unwrap_err();
    assert_eq!(error.code(), "supervisor_failed");
    let job::JobError::SupervisorFailed { id, .. } = error else {
        panic!("unexpected error {error:?}")
    };
    let dir = JobDir::new(state.path().join("jobs").join(id));
    let JobState::Exited(exit) = dir.state().unwrap() else {
        panic!("the failure should be recorded")
    };
    let ErrorInfo { code, .. } = exit.error.unwrap();
    assert_eq!(code, "supervisor_failed");
}

#[test]
fn supervise_subcommand_rejects_a_missing_directory() {
    let state = tempfile::tempdir().unwrap();
    let assert = Command::new(OUTWAIT)
        .arg("__supervise")
        .arg(state.path().join("missing"))
        .assert()
        .code(1)
        .stdout("");
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).into_owned();
    assert!(
        stderr.starts_with("outwait __supervise: cannot access"),
        "{stderr}"
    );
}
