use std::ffi::OsString;
use std::fs::{self, File};
use std::path::Path;
use std::time::Duration;

use super::*;
use crate::log::{Item, LogReader, Stream};
use crate::supervisor;

fn testbin_spec(steps: &[&str]) -> JobSpec {
    let mut argv = vec![OsString::from(outwait_testbin::path())];
    argv.extend(steps.iter().map(OsString::from));
    JobSpec::new(argv, ".")
}

/// Runs a job to completion in this process (no detached supervisor).
fn run_inline(spec: &JobSpec) -> (tempfile::TempDir, JobDir, ExitRecord, Handshake) {
    let state = tempfile::tempdir().unwrap();
    let dir = create(state.path(), spec).unwrap();
    let mut handshake = Vec::new();
    let exit = supervisor::run(dir.path(), &mut handshake).unwrap();
    let handshake = serde_json::from_slice(&handshake).unwrap();
    (state, dir, exit, handshake)
}

fn output(dir: &JobDir) -> Vec<(Stream, String)> {
    let batch = LogReader::new(dir.file(files::LOG))
        .read(0, usize::MAX)
        .unwrap();
    batch
        .items
        .into_iter()
        .map(|item| match item {
            Item::Record(record) => (record.stream, String::from_utf8(record.payload).unwrap()),
            Item::Omitted { .. } => panic!("nothing is omitted in small logs"),
        })
        .collect()
}

fn events(dir: &JobDir) -> Vec<Event> {
    fs::read_to_string(dir.file(files::EVENTS))
        .unwrap()
        .lines()
        .map(|line| {
            let line: EventLine = serde_json::from_str(line).unwrap();
            assert_eq!(line.v, JOB_SCHEMA_VERSION);
            line.event
        })
        .collect()
}

#[test]
fn state_dir_precedence() {
    let env = |pairs: &'static [(&'static str, &'static str)]| {
        move |key: &str| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| OsString::from(v))
        }
    };
    let dir = |pairs| state_dir_from(env(pairs)).ok();
    assert_eq!(
        dir(&[
            ("OUTWAIT_DIR", "/o"),
            ("XDG_STATE_HOME", "/x"),
            ("HOME", "/h")
        ]),
        Some("/o".into())
    );
    assert_eq!(
        dir(&[
            ("OUTWAIT_DIR", ""),
            ("XDG_STATE_HOME", "/x"),
            ("HOME", "/h")
        ]),
        Some("/x/outwait".into())
    );
    assert_eq!(
        dir(&[("XDG_STATE_HOME", "relative"), ("HOME", "/h")]),
        Some("/h/.local/state/outwait".into())
    );
    assert!(matches!(
        state_dir_from(env(&[])),
        Err(JobError::NoStateDir)
    ));
}

#[test]
fn create_writes_meta_and_private_directories() {
    use std::os::unix::fs::PermissionsExt;

    let state = tempfile::tempdir().unwrap();
    let mut spec = JobSpec::new(["echo", "hi"], state.path());
    spec.name = Some("build".into());
    spec.env.push(("COLOR".into(), "0".into()));
    let dir = create(state.path(), &spec).unwrap();

    assert_eq!(dir.path(), state.path().join("jobs/build-1"));
    let meta = dir.meta().unwrap();
    assert_eq!(meta.id, "build-1");
    assert_eq!(meta.name.as_deref(), Some("build"));
    assert_eq!(meta.argv, ["echo", "hi"]);
    assert_eq!(Path::new(&meta.cwd), state.path());
    assert_eq!(meta.env.get("COLOR").map(String::as_str), Some("0"));
    assert_eq!(meta.io, IoMode::Pipes);
    assert_eq!(dir.state().unwrap(), JobState::Starting);
    assert_eq!(file_names(&dir), ["meta.json"]);

    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&state.path().join("jobs")), 0o700);
    assert_eq!(mode(dir.path()), 0o700);
    assert_eq!(mode(&dir.file(files::META)), 0o600);
}

#[test]
fn create_rejects_bad_specs() {
    let state = tempfile::tempdir().unwrap();
    let empty = JobSpec::new(Vec::<OsString>::new(), ".");
    assert_eq!(
        create(state.path(), &empty).unwrap_err().code(),
        "empty_command"
    );

    let mut named = JobSpec::new(["true"], ".");
    named.name = Some("a/b".into());
    assert_eq!(
        create(state.path(), &named).unwrap_err().code(),
        "invalid_name"
    );

    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        let odd = JobSpec::new([OsString::from_vec(vec![0xff])], ".");
        assert_eq!(create(state.path(), &odd).unwrap_err().code(), "not_utf8");
    }
}

#[test]
fn state_follows_the_lock_and_the_exit_record() {
    let state = tempfile::tempdir().unwrap();
    let dir = create(state.path(), &JobSpec::new(["true"], ".")).unwrap();
    assert_eq!(dir.state().unwrap(), JobState::Starting);

    // A held lock means running; flock locks conflict across open files, even in one process.
    let lock = File::create(dir.file(files::LOCK)).unwrap();
    lock.lock().unwrap();
    assert_eq!(dir.state().unwrap(), JobState::Running);

    // Released without an exit record: the supervisor died.
    drop(lock);
    assert_eq!(dir.state().unwrap(), JobState::Lost);

    let exit = dir
        .record_failure(ErrorInfo::new("x", "y"), Duration::ZERO)
        .unwrap();
    assert_eq!(
        dir.state().unwrap(),
        JobState::Exited {
            exit,
            draining: false
        }
    );
}

#[test]
fn newer_schema_versions_are_refused() {
    let state = tempfile::tempdir().unwrap();
    let dir = create(state.path(), &JobSpec::new(["true"], ".")).unwrap();
    let meta = fs::read_to_string(dir.file(files::META)).unwrap();
    fs::write(dir.file(files::META), meta.replace("\"v\":1", "\"v\":2")).unwrap();
    assert_eq!(dir.meta().unwrap_err().code(), "job_unsupported_version");
}

#[test]
fn supervises_a_command_to_its_exit() {
    let (_state, dir, exit, handshake) = run_inline(&testbin_spec(&[
        "out:hello",
        "err:oops",
        "out:bye",
        "exit:3",
    ]));

    assert_eq!(exit.exit_code, Some(3));
    assert_eq!(exit.signal, None);
    assert_eq!(exit.error, None);
    assert_eq!(dir.exit().unwrap(), Some(exit.clone()));
    assert_eq!(
        dir.state().unwrap(),
        JobState::Exited {
            exit,
            draining: false
        }
    );

    let Handshake::Running { pid } = handshake else {
        panic!("unexpected handshake {handshake:?}")
    };

    // The pipes are read concurrently, so only the order within a stream is guaranteed.
    let output = output(&dir);
    let stream = |which| -> Vec<&str> {
        output
            .iter()
            .filter(|(s, _)| *s == which)
            .map(|(_, text)| text.as_str())
            .collect()
    };
    assert_eq!(stream(Stream::Stdout).concat(), "hello\nbye\n");
    assert_eq!(stream(Stream::Stderr).concat(), "oops\n");

    let events = events(&dir);
    assert!(matches!(events[0], Event::Started { pid: p, .. } if p == pid));
    assert!(matches!(events[2], Event::Drained { .. }));
    assert!(matches!(
        events[1],
        Event::Exited {
            exit_code: Some(3),
            signal: None,
            error: None,
            ..
        }
    ));
    assert_eq!(events.len(), 3);
    assert_eq!(exit_lingering(&dir), None);
    assert_eq!(
        file_names(&dir),
        ["events.jsonl", "exit.json", "lock", "log", "meta.json"]
    );
}

#[test]
fn records_a_command_that_cannot_start() {
    let state = tempfile::tempdir().unwrap();
    let missing = state.path().join("no-such-program");
    let (_state, dir, exit, handshake) = run_inline(&JobSpec::new([missing], "."));

    let error = exit.error.clone().unwrap();
    assert_eq!(error.code, "spawn_failed");
    assert_eq!(exit.exit_code, None);
    assert_eq!(handshake, Handshake::Failed { error });
    assert_eq!(
        dir.state().unwrap(),
        JobState::Exited {
            exit,
            draining: false
        }
    );
    assert!(matches!(
        events(&dir)[..],
        [Event::Exited { .. }, Event::Drained { .. }]
    ));
}

#[test]
fn a_directory_is_supervised_once() {
    let (_state, dir, _exit, _) = run_inline(&testbin_spec(&[]));
    let error = supervisor::run(dir.path(), &mut Vec::new()).unwrap_err();
    assert_eq!(error.code(), "already_supervised");
}

#[test]
fn records_a_signal() {
    let (_state, _dir, exit, _) = run_inline(&testbin_spec(&["signal:KILL"]));
    assert_eq!(exit.exit_code, None);
    assert_eq!(exit.signal, Some(9));
}

#[test]
fn passes_cwd_and_env() {
    let state = tempfile::tempdir().unwrap();
    let mut spec = testbin_spec(&["cwd:", "env:OUTWAIT_TEST_VAR"]);
    spec.cwd = state.path().into();
    spec.env.push(("OUTWAIT_TEST_VAR".into(), "set".into()));
    let (_s, dir, exit, _) = run_inline(&spec);
    assert_eq!(exit.exit_code, Some(0));
    let text: String = output(&dir).into_iter().map(|(_, text)| text).collect();
    let cwd = fs::canonicalize(state.path()).unwrap();
    assert_eq!(text, format!("{}\nset\n", cwd.display()));
}

/// Sorted names of the entries in a job directory.
fn file_names(dir: &JobDir) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn exit_lingering(dir: &JobDir) -> Option<Lingering> {
    dir.exit().unwrap().unwrap().lingering
}
