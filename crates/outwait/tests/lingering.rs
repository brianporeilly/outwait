//! End to end: processes a command leaves behind, `--reap` and `kill`
//! ([ADR 0011](../../../docs/explanation/decisions/0011-a-job-ends-twice.md)).

mod common;

use std::fs;
use std::time::Duration;

use common::{
    alive, event_names, output_text, spec, start, start_spec, stopped, wait_for, wait_for_drained,
    wait_for_exit,
};
use outwait_core::job::{self, Event, KillOptions, KillReport, Signal};

#[test]
fn a_job_without_leftovers_drains_at_once() {
    let state = tempfile::tempdir().unwrap();
    let (started, _guard) = start(state.path(), &["out:hi"]);
    let exit = wait_for_drained(&started.dir);
    assert_eq!(exit.lingering, None);
    assert!(!exit.killed);
    assert_eq!(event_names(&started.dir), ["started", "exited", "drained"]);
}

#[test]
fn output_after_the_command_exits_is_recorded_and_reported() {
    let state = tempfile::tempdir().unwrap();
    let go = state.path().join("go");
    let late = format!("bg:await:{},out:late", go.display());
    let (started, _guard) = start(state.path(), &[&late, "out:early"]);

    let (exit, draining) = wait_for_exit(&started.dir);
    assert!(draining);
    assert_eq!(exit.exit_code, Some(0));
    let lingering = exit.lingering.clone().unwrap();
    assert!(lingering.output_open);
    assert_eq!(lingering.pids.len(), 1);

    fs::write(&go, "").unwrap();
    // exit.json is final from the first moment; draining only adds output and events.
    assert_eq!(wait_for_drained(&started.dir), exit);
    assert_eq!(output_text(&started.dir), "early\nlate\n");
    assert_eq!(event_names(&started.dir), ["started", "exited", "drained"]);
}

#[test]
fn quiet_leftovers_are_reported_and_waited_for() {
    let state = tempfile::tempdir().unwrap();
    let go = state.path().join("go");
    let quiet = format!("bg-quiet:await:{}", go.display());
    let (started, _guard) = start(state.path(), &[&quiet]);

    let (exit, draining) = wait_for_exit(&started.dir);
    assert!(draining);
    let lingering = exit.lingering.unwrap();
    assert!(!lingering.output_open);
    assert_eq!(lingering.pids.len(), 1);
    assert!(alive(lingering.pids[0]));

    fs::write(&go, "").unwrap();
    wait_for_drained(&started.dir);
}

#[test]
fn reap_stops_leftovers() {
    let state = tempfile::tempdir().unwrap();
    let mut spec = spec(&["bg-quiet:sleep:60000"]);
    spec.reap = Some(Duration::from_millis(50));
    let (started, _guard) = start_spec(state.path(), &spec);

    let exit = wait_for_drained(&started.dir);
    let pids = exit.lingering.unwrap().pids;
    assert_eq!(pids.len(), 1);
    assert!(!alive(pids[0]));
    assert_eq!(
        event_names(&started.dir),
        ["started", "exited", "reaped", "drained"]
    );
    let reaped = started
        .dir
        .events()
        .unwrap()
        .into_iter()
        .find_map(|event| match event {
            Event::Reaped { signal, pids, .. } => Some((signal, pids)),
            _ => None,
        });
    assert_eq!(reaped, Some((15, pids)));
}

#[test]
fn kill_stops_a_running_command() {
    let state = tempfile::tempdir().unwrap();
    let (started, _guard) = start(state.path(), &["out:ready", "sleep:60000"]);
    wait_for("output", || {
        (output_text(&started.dir) == "ready\n").then_some(())
    });

    let report = job::kill(&started.dir, &KillOptions::default()).unwrap();
    assert_eq!(report.signalled, [started.pid]);
    assert_eq!(report.escalated, Vec::<u32>::new());
    assert_eq!(report.remaining, Vec::<u32>::new());

    let exit = wait_for_drained(&started.dir);
    assert_eq!(exit.signal, Some(15));
    assert!(exit.killed);
}

#[test]
fn kill_escalates_to_sigkill_after_the_grace_period() {
    let state = tempfile::tempdir().unwrap();
    // A stopped process doesn't act on SIGTERM, but SIGKILL still ends it.
    let (started, _guard) = start(state.path(), &["signal:STOP"]);
    wait_for("the command to stop", || stopped(started.pid).then_some(()));

    let options = KillOptions::new(Signal::Term, Duration::from_millis(100));
    let report = job::kill(&started.dir, &options).unwrap();
    assert_eq!(report.signalled, [started.pid]);
    assert_eq!(report.escalated, [started.pid]);
    assert_eq!(report.remaining, Vec::<u32>::new());

    let exit = wait_for_drained(&started.dir);
    assert_eq!(exit.signal, Some(9));
    assert!(exit.killed);
}

#[test]
fn kill_cleans_up_after_the_command_exits() {
    let state = tempfile::tempdir().unwrap();
    let (started, _guard) = start(state.path(), &["bg-quiet:sleep:60000", "exit:3"]);
    let (exit, draining) = wait_for_exit(&started.dir);
    assert!(draining);
    let pids = exit.lingering.unwrap().pids;

    let report = job::kill(&started.dir, &KillOptions::default()).unwrap();
    assert_eq!(report.signalled, pids);

    let exit = wait_for_drained(&started.dir);
    assert!(!alive(pids[0]));
    // The command exited on its own; only its leftovers were killed.
    assert_eq!(exit.exit_code, Some(3));
    assert!(!exit.killed);
}

#[test]
fn kill_does_nothing_once_the_job_is_over() {
    let state = tempfile::tempdir().unwrap();
    let (started, _guard) = start(state.path(), &["out:done"]);
    wait_for_drained(&started.dir);
    let report = job::kill(&started.dir, &KillOptions::default()).unwrap();
    assert_eq!(report, KillReport::default());
}

/// Only Linux's subreaper can follow a process that starts its own session.
#[cfg(target_os = "linux")]
#[test]
fn processes_that_leave_the_session_are_still_tracked() {
    let state = tempfile::tempdir().unwrap();
    let (started, _guard) = start(state.path(), &["bg-quiet:setsid:,sleep:60000"]);
    let (exit, draining) = wait_for_exit(&started.dir);
    assert!(draining);
    let pids = exit.lingering.unwrap().pids;
    assert_eq!(pids.len(), 1);
    let pid = rustix::process::Pid::from_raw(i32::try_from(pids[0]).unwrap()).unwrap();
    assert_eq!(rustix::process::getsid(Some(pid)).unwrap(), pid);

    let report = job::kill(&started.dir, &KillOptions::default()).unwrap();
    assert_eq!(report.signalled, pids);
    wait_for_drained(&started.dir);
    assert!(!alive(pids[0]));
}
