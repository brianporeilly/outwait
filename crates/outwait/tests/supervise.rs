//! End to end: jobs started through the real `outwait __supervise`, detached from this process.

#[expect(dead_code, reason = "this file uses only some of the shared helpers")]
mod common;

use std::path::Path;

use assert_cmd::Command;
use common::{OUTWAIT, output_text, spec, start, wait_for, wait_for_drained};
use outwait_core::job::{self, ErrorInfo, JobDir, JobSpec, JobState};
use rustix::process::{Pid, Signal};

#[test]
fn start_returns_while_the_command_runs_and_a_signal_ends_it() {
    let state = tempfile::tempdir().unwrap();
    let (started, _guard) = start(state.path(), &["out:ready", "sleep:60000"]);

    // The supervisor holds the lock before `start` returns.
    assert_eq!(started.dir.state().unwrap(), JobState::Running);
    wait_for("output", || {
        (output_text(&started.dir) == "ready\n").then_some(())
    });

    let pid = Pid::from_raw(i32::try_from(started.pid).unwrap()).unwrap();
    rustix::process::kill_process_group(pid, Signal::TERM).unwrap();
    let exit = wait_for_drained(&started.dir);
    assert_eq!(exit.signal, Some(15));
    assert_eq!(exit.exit_code, None);
}

#[test]
fn a_quick_job_records_its_exit_code() {
    let state = tempfile::tempdir().unwrap();
    let (started, _guard) = start(state.path(), &["out:done", "exit:7"]);
    let exit = wait_for_drained(&started.dir);
    assert_eq!(exit.exit_code, Some(7));
    assert_eq!(output_text(&started.dir), "done\n");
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
    let JobState::Exited { exit, draining } = dir.state().unwrap() else {
        panic!("the failure should be recorded")
    };
    assert!(!draining);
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
    let JobState::Exited { exit, draining } = dir.state().unwrap() else {
        panic!("the failure should be recorded")
    };
    assert!(!draining);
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
