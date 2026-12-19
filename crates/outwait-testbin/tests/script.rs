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
