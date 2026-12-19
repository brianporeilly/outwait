//! Smoke tests for the command-line interface.

use assert_cmd::Command;

fn run(bin: &str, args: &[&str]) -> (i32, String, String) {
    let output = Command::cargo_bin(bin)
        .expect("binary is built by cargo")
        .args(args)
        .env_remove("OUTWAIT_LOG")
        .output()
        .expect("binary runs");
    (
        output.status.code().expect("exited normally"),
        String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        String::from_utf8(output.stderr).expect("stderr is UTF-8"),
    )
}

#[test]
fn version() {
    let (code, stdout, stderr) = run("outwait", &["--version"]);
    assert_eq!(code, 0);
    assert_eq!(stderr, "");
    insta::assert_snapshot!(stdout, @"outwait 0.0.0");
}

#[test]
fn help() {
    let (code, stdout, _) = run("outwait", &["--help"]);
    assert_eq!(code, 0);
    insta::assert_snapshot!(stdout);
}

/// Usage lines name the binary that was invoked; everything else must match.
fn as_outwait(text: &str) -> String {
    text.replace("Usage: ow", "Usage: outwait")
}

#[test]
fn ow_is_an_alias_for_outwait() {
    for args in [&["--version"][..], &["--help"], &["--bogus"]] {
        let (outwait_code, outwait_out, outwait_err) = run("outwait", args);
        let (ow_code, ow_out, ow_err) = run("ow", args);
        assert_eq!(ow_code, outwait_code, "exit codes differ for {args:?}");
        assert_eq!(
            as_outwait(&ow_out),
            outwait_out,
            "stdout differs for {args:?}"
        );
        assert_eq!(
            as_outwait(&ow_err),
            outwait_err,
            "stderr differs for {args:?}"
        );
    }
}

#[test]
fn no_arguments_succeeds_quietly() {
    assert_eq!(run("outwait", &[]), (0, String::new(), String::new()));
}
