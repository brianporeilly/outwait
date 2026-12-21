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
