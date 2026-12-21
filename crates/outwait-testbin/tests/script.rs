//! End-to-end checks that the fixture does what tests will rely on.

use assert_cmd::Command;

fn testbin() -> Command {
    Command::cargo_bin("outwait-testbin").expect("binary is built by cargo")
}

#[test]
fn writes_stdout_and_stderr_and_exits_with_code() {
    let output = testbin()
        .args(["out:one", "err:two", "out:three", "exit:7", "out:never"])
        .output()
        .expect("fixture runs");
    assert_eq!(output.status.code(), Some(7));
    assert_eq!(output.stdout, b"one\nthree\n");
    assert_eq!(output.stderr, b"two\n");
}

#[test]
fn exits_zero_without_exit_step() {
    testbin()
        .arg("out:done")
        .assert()
        .success()
        .stdout("done\n");
}

#[test]
fn invalid_script_is_a_usage_error_before_any_output() {
    testbin()
        .args(["out:first", "bogus"])
        .assert()
        .code(64)
        .stdout("");
}

#[test]
fn prints_its_working_directory_and_variables() {
    let dir = std::env::temp_dir()
        .canonicalize()
        .expect("temp dir exists");
    let output = testbin()
        .current_dir(&dir)
        .env("OUTWAIT_TESTBIN_VAR", "set")
        .env_remove("OUTWAIT_TESTBIN_UNSET")
        .args([
            "cwd:",
            "env:OUTWAIT_TESTBIN_VAR",
            "env:OUTWAIT_TESTBIN_UNSET",
        ])
        .output()
        .expect("fixture runs");
    assert_eq!(
        String::from_utf8(output.stdout).expect("UTF-8"),
        format!("{}\nset\n\n", dir.display())
    );
}

#[test]
fn signals_itself() {
    use std::os::unix::process::ExitStatusExt;

    let output = testbin()
        .args(["out:before", "signal:TERM", "out:after"])
        .output()
        .expect("fixture runs");
    assert_eq!(output.status.signal(), Some(15));
    assert_eq!(output.stdout, b"before\n");
}

#[test]
fn background_steps_outlive_the_parent_and_share_its_output() {
    let dir = tempfile::tempdir().expect("creates temp dir");
    let go = dir.path().join("go");
    // The parent exits at once; the background copy waits for `go`, so stdout only closes
    // after we create it.
    let mut child = std::process::Command::new(assert_cmd::cargo::cargo_bin("outwait-testbin"))
        .args([
            format!("bg:await:{},out:late", go.display()),
            "out:early".to_owned(),
        ])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("fixture runs");
    assert!(child.wait().expect("waits").success());
    std::fs::write(&go, "").expect("creates go");
    let mut stdout = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take().expect("piped"), &mut stdout)
        .expect("reads");
    assert_eq!(stdout, "early\nlate\n");
}

#[test]
fn ignores_a_signal() {
    use std::io::BufRead;

    let dir = tempfile::tempdir().expect("creates temp dir");
    let go = dir.path().join("go");
    let mut child = std::process::Command::new(assert_cmd::cargo::cargo_bin("outwait-testbin"))
        .args([
            "ignore:TERM".to_owned(),
            "out:ready".to_owned(),
            format!("await:{}", go.display()),
            "out:alive".to_owned(),
        ])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("fixture runs");
    let mut stdout = std::io::BufReader::new(child.stdout.take().expect("piped"));
    let mut line = String::new();
    stdout.read_line(&mut line).expect("reads");
    assert_eq!(line, "ready\n");

    // TERM arrives while the fixture waits for `go`; had it not been ignored, the fixture would
    // die before it could see `go` and print `alive`.
    let pid =
        rustix::process::Pid::from_raw(i32::try_from(child.id()).expect("fits")).expect("nonzero");
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).expect("signals");
    std::fs::write(&go, "").expect("creates go");
    line.clear();
    stdout.read_line(&mut line).expect("reads");
    assert_eq!(line, "alive\n");
    assert!(child.wait().expect("waits").success());
}
