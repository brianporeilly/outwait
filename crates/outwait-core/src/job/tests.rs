use std::ffi::OsString;
use std::fs::{self, File};
use std::path::Path;
use std::time::Duration;

use super::*;
use crate::log::{Item, LogReader, Stream};
use crate::supervisor;
use crate::testing::own_children;

fn testbin_spec(steps: &[&str]) -> JobSpec {
    let mut argv = vec![OsString::from(outwait_testbin::path())];
    argv.extend(steps.iter().map(OsString::from));
    JobSpec::new(argv, ".")
}

/// Supervises a job in this process.
fn supervise(dir: &JobDir, handshake: &mut Vec<u8>) -> Result<ExitRecord, JobError> {
    let _children = own_children();
    supervisor::run(dir.path(), handshake)
}

/// Runs a job to completion in this process (no detached supervisor).
fn run_inline(spec: &JobSpec) -> (tempfile::TempDir, JobDir, ExitRecord, Handshake) {
    let state = tempfile::tempdir().unwrap();
    let dir = create(state.path(), spec).unwrap();
    let mut handshake = Vec::new();
    let exit = supervise(&dir, &mut handshake).unwrap();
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
    assert_eq!(meta.io, IoMode::Hybrid);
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

    assert_eq!(exit.usage, None);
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
    let error = supervise(&dir, &mut Vec::new()).unwrap_err();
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

/// Sets the modification time of every file in `dir` to `age` ago.
fn age_files(dir: &Path, age: Duration) {
    let when = std::time::SystemTime::now() - age;
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            age_files(&entry.path(), age);
        } else {
            File::options()
                .append(true)
                .open(entry.path())
                .unwrap()
                .set_modified(when)
                .unwrap();
        }
    }
}

#[test]
fn gc_keeps_running_and_recent_jobs_and_the_newest_of_each_name() {
    let state = tempfile::tempdir().unwrap();
    let mut ids = Vec::new();
    for name in ["build", "build", "build", "test"] {
        let mut spec = testbin_spec(&["out:x"]);
        spec.name = Some(name.into());
        let dir = create(state.path(), &spec).unwrap();
        supervise(&dir, &mut Vec::new()).unwrap();
        ids.push(dir.meta().unwrap().id);
    }
    assert_eq!(ids, ["build-1", "build-2", "build-3", "test-1"]);
    // Ended a minute ago: too recent for an hour, old enough for zero.
    for id in &ids {
        age_files(
            &state.path().join(JOBS_DIR).join(id),
            Duration::from_secs(60),
        );
    }
    let hour = GcOptions::new(Duration::from_hours(1), 0, false);
    let report = gc(state.path(), &hour).unwrap();
    assert_eq!(report.removed, []);
    assert_eq!(report.kept, 4);

    let dry = GcOptions::new(Duration::ZERO, 1, true);
    let report = gc(state.path(), &dry).unwrap();
    let removed: Vec<_> = report.removed.iter().map(|job| job.id.as_str()).collect();
    assert_eq!(removed, ["build-1", "build-2"]);
    assert!(report.removed.iter().all(|job| job.bytes > 0));
    assert_eq!(
        list(state.path()).unwrap().len(),
        4,
        "a dry run removes nothing"
    );

    let report = gc(state.path(), &GcOptions::new(Duration::ZERO, 1, false)).unwrap();
    assert_eq!(report.removed.len(), 2);
    assert_eq!(report.kept, 2);
    assert!(report.failed.is_empty());
    let mut left: Vec<_> = list(state.path())
        .unwrap()
        .iter()
        .map(|dir| dir.meta().unwrap().id)
        .collect();
    left.sort();
    assert_eq!(left, ["build-3", "test-1"]);
    // Numbering goes on from the kept job.
    let mut spec = JobSpec::new(["true"], ".");
    spec.name = Some("build".into());
    assert_eq!(
        create(state.path(), &spec).unwrap().meta().unwrap().id,
        "build-4"
    );
}

#[test]
fn gc_removes_jobs_that_never_started_only_after_an_hour() {
    let state = tempfile::tempdir().unwrap();
    let fresh = create(state.path(), &JobSpec::new(["true"], ".")).unwrap();
    let abandoned = create(state.path(), &JobSpec::new(["true"], ".")).unwrap();
    age_files(abandoned.path(), Duration::from_hours(2));
    let abandoned_id = abandoned.meta().unwrap().id;
    // A removal that was interrupted.
    let leftover = state.path().join(JOBS_DIR).join(".removing-x");
    fs::create_dir_all(leftover.join("log")).unwrap();

    let report = gc(state.path(), &GcOptions::new(Duration::ZERO, 0, false)).unwrap();
    let removed: Vec<_> = report.removed.iter().map(|job| job.id.as_str()).collect();
    assert_eq!(removed, [abandoned_id.as_str()]);
    assert_eq!(report.kept, 1);
    assert!(fresh.path().exists());
    assert!(!abandoned.path().exists());
    assert!(!leftover.exists());
}

#[test]
fn gc_never_removes_a_running_job() {
    let state = tempfile::tempdir().unwrap();
    let dir = create(state.path(), &JobSpec::new(["true"], ".")).unwrap();
    // A supervisor that holds the lock.
    let lock = File::create(dir.file(files::LOCK)).unwrap();
    lock.lock().unwrap();
    age_files(dir.path(), Duration::from_hours(30 * 24));
    let report = gc(state.path(), &GcOptions::new(Duration::ZERO, 0, false)).unwrap();
    assert_eq!(report.removed, []);
    assert!(dir.path().exists());
}

fn run_with_io(io: IoMode, steps: &[&str]) -> (tempfile::TempDir, JobDir, ExitRecord) {
    let mut spec = testbin_spec(steps);
    spec.io = io;
    let (state, dir, exit, _) = run_inline(&spec);
    let used = events(&dir).into_iter().find_map(|event| match event {
        Event::Started { io, .. } => io,
        _ => None,
    });
    assert_eq!(used, Some(io), "tests need a pseudo-terminal");
    (state, dir, exit)
}

#[test]
fn each_io_mode_connects_the_streams_as_documented() {
    for (io, stream, expected) in [
        (
            IoMode::Hybrid,
            Stream::Stdout,
            "in=false out=true err=false ctl=false\n",
        ),
        (
            IoMode::Pty,
            Stream::Pty,
            "in=true out=true err=true ctl=true\n",
        ),
        (
            IoMode::Pipes,
            Stream::Stdout,
            "in=false out=false err=false ctl=false\n",
        ),
    ] {
        let (_state, dir, exit) = run_with_io(io, &["tty:"]);
        assert_eq!(exit.exit_code, Some(0), "{io:?}");
        assert_eq!(output(&dir), [(stream, expected.to_owned())], "{io:?}");
    }
}

#[test]
fn a_terminal_job_gets_a_capable_terminal_and_no_pager() {
    let steps = ["env:TERM", "env:PAGER", "env:GIT_PAGER"];
    let text = |dir: &JobDir| {
        output(dir)
            .into_iter()
            .map(|(_, text)| text)
            .collect::<String>()
    };
    let (_state, dir, _) = run_with_io(IoMode::Hybrid, &steps);
    assert_eq!(text(&dir), "xterm-256color\ncat\ncat\n");
    // What the job sets itself wins.
    let mut spec = testbin_spec(&steps);
    spec.env = vec![("PAGER".into(), "less".into())];
    let (_state, dir, ..) = run_inline(&spec);
    assert_eq!(text(&dir), "xterm-256color\nless\ncat\n");
}

#[test]
fn terminal_output_is_complete_and_unchanged() {
    let steps: Vec<String> = (0..500)
        .map(|i| format!(r"out:line {i} \e[32mok\e[0m"))
        .collect();
    let steps: Vec<&str> = steps.iter().map(String::as_str).collect();
    let expected: Vec<String> = (0..500)
        .map(|i| format!("line {i} \x1b[32mok\x1b[0m\n"))
        .collect();
    let expected = expected.concat();
    for io in [IoMode::Hybrid, IoMode::Pty] {
        let (_state, dir, exit) = run_with_io(io, &steps);
        assert_eq!(exit.exit_code, Some(0));
        let text: String = output(&dir).into_iter().map(|(_, text)| text).collect();
        assert_eq!(text, expected, "{io:?}");
    }
}

#[test]
fn a_lost_command_is_judged_by_its_identity() {
    let at_home = |recorded, current| judge(vec![7], recorded, current, Some("boot/ns"));
    let running = LostCommand::Running { pids: vec![7] };
    let unknown = LostCommand::Unknown { pids: vec![7] };
    assert_eq!(at_home(Some("boot/ns/5"), Some("boot/ns/5")), running);
    assert_eq!(
        at_home(Some("boot/ns/5"), Some("boot/ns/9")),
        LostCommand::Gone
    );
    // The command is gone, but its group isn't.
    assert_eq!(at_home(Some("boot/ns/5"), None), unknown);
    assert_eq!(at_home(Some("old/ns/5"), None), LostCommand::Gone);
    assert_eq!(at_home(None, Some("boot/ns/5")), unknown);
    // Where the place is unknown.
    assert_eq!(judge(vec![7], Some("5"), None, None), unknown);
}
