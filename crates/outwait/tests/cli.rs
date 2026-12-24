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
    assert_eq!(
        stdout.trim_end(),
        concat!("outwait ", env!("CARGO_PKG_VERSION"))
    );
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
fn no_arguments_prints_help() {
    let (code, stdout, stderr) = run("outwait", &[]);
    let (_, help, _) = run("outwait", &["--help"]);
    assert_eq!((code, stdout, stderr), (0, help, String::new()));
}

/// Each subcommand's help is part of the CLI contract.
#[test]
fn subcommand_help() {
    for command in [
        "run", "wait", "status", "read", "watch", "kill", "ls", "gc", "suggest", "mcp",
    ] {
        let (code, stdout, stderr) = run("outwait", &[command, "--help"]);
        assert_eq!((code, stderr.as_str()), (0, ""), "{command}");
        insta::assert_snapshot!(format!("help_{command}"), stdout);
    }
}

#[test]
fn usage_errors_exit_with_125() {
    let (code, stdout, stderr) = run("outwait", &["--bogus"]);
    assert_eq!(code, 125);
    assert_eq!(stdout, "");
    assert!(
        stderr.starts_with("error: unexpected argument '--bogus'"),
        "{stderr}"
    );
    // Wait options without `--wait` would be ignored, so they are refused.
    let (code, _, stderr) = run("outwait", &["run", "--timeout", "1s", "true"]);
    assert_eq!(code, 125);
    assert!(
        stderr.starts_with("outwait: `--timeout` needs `--wait`"),
        "{stderr}"
    );
    let (code, stdout, stderr) = run("outwait", &["run", "--json", "--tail", "0", "true"]);
    assert_eq!((code, stderr.as_str()), (125, ""));
    assert!(stdout.contains(r#""code":"invalid_arguments""#), "{stdout}");
}
