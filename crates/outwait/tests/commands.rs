//! End to end through the CLI: `run`, `wait`, `status`, `read`, `kill`, their JSON and exit
//! codes ([CLI reference](../../../docs/reference/cli.md)).

use std::io::{BufRead, Read};
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::Output;
use std::time::{Duration, Instant};

use assert_cmd::Command;
use outwait_core::job::{self, JobDir, KillOptions, Signal};
use serde_json::Value;

/// A state directory whose jobs are all killed when the test ends, pass or fail.
struct State(tempfile::TempDir);

impl State {
    fn new() -> Self {
        Self(tempfile::tempdir().expect("creates a temp dir"))
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    /// `ow` with this state directory.
    fn ow(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ow"));
        command.env("OUTWAIT_DIR", self.path());
        // Color depends on these; tests set them where they need them.
        command.env_remove("NO_COLOR").env_remove("CLICOLOR_FORCE");
        command
            .env_remove("OUTWAIT_TAGS")
            .env_remove("OUTWAIT_SHELL_TIMEOUT");
        command
    }

    /// `ow run --name NAME [extra...] -- outwait-testbin STEPS...`; returns the job id.
    fn run(&self, name: &str, extra: &[&str], steps: &[&str]) -> String {
        let output = self
            .ow()
            .args(["run", "--name", name])
            .args(extra)
            .arg("--")
            .arg(outwait_testbin::path())
            .args(steps)
            .output()
            .expect("ow runs");
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout)
            .expect("UTF-8")
            .trim()
            .to_owned()
    }

    /// Runs a job and waits for it to finish; returns its id.
    fn finished(&self, name: &str, steps: &[&str]) -> String {
        let id = self.run(name, &[], steps);
        self.ow().args(["wait", &id]).output().expect("ow waits");
        id
    }

    /// `ow COMMAND --json ARGS...`, parsed; also returns the exit code.
    fn json(&self, args: &[&str]) -> (Value, i32) {
        let (command, rest) = args.split_first().expect("a subcommand");
        let output = self
            .ow()
            .arg(command)
            .arg("--json")
            .args(rest)
            .output()
            .expect("ow runs");
        let value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("{error}: {output:?}"));
        (value, output.status.code().expect("exited"))
    }

    fn dir(&self, id: &str) -> JobDir {
        job::find(self.path(), id).expect("the job exists")
    }

    /// Polls `ow status --json` until `check` passes, for up to 10 seconds.
    fn status_until(&self, id: &str, check: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let (status, _) = self.json(&["status", id]);
            if check(&status) {
                return status;
            }
            assert!(Instant::now() < deadline, "timed out; last status {status}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        let Ok(entries) = std::fs::read_dir(self.path().join("jobs")) else {
            return;
        };
        for entry in entries.flatten() {
            let dir = JobDir::new(entry.path());
            let _ = job::kill(&dir, &KillOptions::new(Signal::Kill, Duration::ZERO));
        }
    }
}

fn parsed(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("{error}: {output:?}"))
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

// ---- run ----

#[test]
fn run_prints_the_id_and_numbers_named_jobs() {
    let state = State::new();
    assert_eq!(state.run("build", &[], &["exit:0"]), "build-1");
    assert_eq!(state.run("build", &[], &["exit:0"]), "build-2");
}

#[test]
fn run_json_reports_the_job() {
    let state = State::new();
    let (reply, code) = state.json(&[
        "run",
        "--name",
        "j",
        "--",
        outwait_testbin::path().to_str().unwrap(),
        "exit:0",
    ]);
    assert_eq!(code, 0);
    assert_eq!(reply["v"], 1);
    assert_eq!(reply["id"], "j-1");
    assert_eq!(reply["state"], "running");
    assert!(reply["pid"].as_u64().is_some());
    assert_eq!(
        Path::new(reply["dir"].as_str().unwrap()),
        state.dir("j-1").path()
    );
}

#[test]
fn run_passes_env_and_cwd() {
    let state = State::new();
    let cwd = tempfile::tempdir().unwrap();
    let id = state.run(
        "env",
        &[
            "--env",
            "OW_TEST=yes",
            "--cwd",
            cwd.path().to_str().unwrap(),
        ],
        &["env:OW_TEST", "cwd:"],
    );
    state.ow().args(["wait", &id]).assert().success();
    let output = state.ow().args(["read", &id]).output().unwrap();
    let canonical = cwd.path().canonicalize().unwrap();
    assert_eq!(stdout(&output), format!("yes\n{}\n", canonical.display()));
}

#[test]
fn run_sets_the_log_cap() {
    let state = State::new();
    let id = state.run("cap", &["--max-log", "1M"], &["exit:0"]);
    let meta = state.dir(&id).meta().unwrap();
    assert_eq!(meta.max_log, 1 << 20);
    assert_eq!(meta.segment_size, 64 << 10);
}

#[test]
fn run_rejects_bad_usage_with_125() {
    let state = State::new();
    state.ow().arg("run").assert().code(125);
    state
        .ow()
        .args(["run", "--max-log", "lots", "--", "x"])
        .assert()
        .code(125);
    state
        .ow()
        .args(["run", "--env", "NOEQUALS", "--", "x"])
        .assert()
        .code(125);
}

/// Harnesses add their own limits to a command that may already have one.
#[test]
fn the_last_of_a_repeated_limit_counts() {
    let state = State::new();
    let run = |args: &[&str]| {
        let output = state.ow().arg("run").args(args).output().unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        (output.status.code(), stdout)
    };
    let lines = ["--", "sh", "-c", "echo a; echo b"];
    let limits = ["--wait", "--wait", "--json", "--json", "--timeout", "1ms"];
    let more = ["--timeout", "60s", "--tail", "0", "--tail", "1"];
    let (code, stdout) = run(&[&limits[..], &more, &lines].concat());
    assert_eq!(code, Some(0), "{stdout}");
    let report: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["timeout_s"], 60.0);
    assert_eq!(report["tail"].as_array().unwrap().len(), 1, "{stdout}");

    // A condition that is ignored would be missed, so repeating one is an error.
    for condition in ["--until", "--fail-on"] {
        let (code, _) = run(&[&[condition, "a", condition, "b"][..], &lines].concat());
        assert_eq!(code, Some(125), "{condition}");
    }
}

#[test]
fn run_reports_a_command_that_cannot_start_with_127() {
    let state = State::new();
    let output = state
        .ow()
        .args(["run", "--name", "bad", "--", "/no/such/program"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(127));
    assert!(stderr(&output).contains("cannot run `/no/such/program`"));

    let (reply, code) = state.json(&["run", "--name", "bad", "--", "/no/such/program"]);
    assert_eq!(code, 127);
    assert_eq!(reply["id"], "bad-2");
    assert_eq!(reply["error"]["code"], "spawn_failed");
}

#[test]
fn run_wait_reports_like_wait() {
    let state = State::new();
    let testbin = outwait_testbin::path();
    let (reply, code) = state.json(&[
        "run",
        "--wait",
        "--tail",
        "1",
        "--",
        testbin.to_str().unwrap(),
        "out:one",
        "out:two",
        "exit:4",
    ]);
    assert_eq!(code, 4);
    assert_eq!(reply["fired"], "exit");
    assert_eq!(reply["exit_code"], 4);
    assert_eq!(reply["tail"][0]["text"], "two");

    let (reply, code) = state.json(&["run", "--wait", "--", "/no/such/program"]);
    assert_eq!(code, 127);
    assert_eq!(reply["error"]["code"], "spawn_failed");
    assert_eq!(reply["state"], "exited");
}

#[test]
fn run_reap_stops_leftovers() {
    let state = State::new();
    let id = state.run("reap", &["--reap=50ms"], &["bg-quiet:sleep:60000"]);
    let status = state.status_until(&id, |s| s["draining"] == false && s["state"] == "exited");
    let pid = status["lingering"]["pids"][0].as_u64().unwrap();
    assert!(
        !Path::new(&format!("/proc/{pid}")).exists() || cfg!(not(target_os = "linux")),
        "the leftover was stopped"
    );
    assert_eq!(status["warnings"], serde_json::json!([]));
}

// ---- wait ----

#[test]
fn wait_passes_the_exit_code_through() {
    let state = State::new();
    let id = state.run("code", &[], &["out:hi", "exit:3"]);
    let output = state.ow().args(["wait", &id]).output().unwrap();
    assert_eq!(output.status.code(), Some(3));
    assert!(
        stdout(&output).starts_with(&format!("hi\n{id} exited with code 3 after ")),
        "{output:?}"
    );
}

#[test]
fn wait_json_has_the_envelope() {
    let state = State::new();
    let id = state.run("env", &[], &["out:a", "err:b", "out:c", "exit:0"]);
    // stdout and stderr are separate pipes, so only the order within one stream is certain.
    let (reply, code) = state.json(&["wait", &id, "--tail", "2"]);
    assert_eq!(code, 0);
    for key in [
        "v",
        "id",
        "name",
        "argv",
        "cwd",
        "fired",
        "state",
        "draining",
        "pid",
        "exit_code",
        "signal",
        "killed",
        "error",
        "lingering",
        "usage",
        "elapsed_s",
        "idle_s",
        "bytes",
        "lines",
        "omitted_bytes",
        "cursor",
        "tail",
        "warnings",
    ] {
        assert!(reply.get(key).is_some(), "missing {key} in {reply}");
    }
    assert_eq!(reply["v"], 1);
    assert_eq!(reply["fired"], "exit");
    assert_eq!(reply["state"], "exited");
    assert_eq!(reply["bytes"], serde_json::json!({"out": 4, "err": 2}));
    assert_eq!(reply["lines"], serde_json::json!({"out": 2, "err": 1}));
    let tail = reply["tail"].as_array().unwrap();
    assert_eq!(tail.len(), 2);
    let c = tail
        .iter()
        .find(|line| line["text"] == "c")
        .expect("c is among the last two");
    assert_eq!(c["stream"], "out");
    assert_eq!(c["partial"], false);
    assert!(c["ts_s"].as_f64().is_some());
}

#[test]
fn wait_times_out_with_124() {
    let state = State::new();
    let id = state.run("slow", &[], &["sleep:60000"]);
    let (reply, code) = state.json(&["wait", &id, "--timeout", "100ms"]);
    assert_eq!(code, 124);
    assert_eq!(reply["fired"], "timeout");
    assert_eq!(reply["state"], "running");
}

#[test]
fn wait_timeout_defaults_to_9m_and_can_be_turned_off() {
    let state = State::new();
    let id = state.run("quick", &[], &["out:hi"]);
    let (reply, code) = state.json(&["wait", &id]);
    assert_eq!(code, 0);
    assert_eq!(reply["timeout_s"], 540.0);
    let (reply, code) = state.json(&["wait", &id, "--timeout", "none"]);
    assert_eq!(code, 0);
    assert_eq!(reply["timeout_s"], Value::Null);
    // `status` doesn't wait, so it has no timeout.
    let (reply, _) = state.json(&["status", &id]);
    assert!(reply.get("timeout_s").is_none(), "{reply}");
}

#[test]
fn wait_timeout_notes_how_to_continue() {
    let state = State::new();
    let id = state.run("slow", &[], &["sleep:60000"]);
    // A zero timeout looks once and returns.
    let output = state
        .ow()
        .args(["wait", &id, "--timeout", "0"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(124));
    let out = stdout(&output);
    assert!(
        out.starts_with(&format!("timed out waiting after 0.0s: {id} is running")),
        "{out}"
    );
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(
        err.contains(&format!("`ow wait {id}` waits again")),
        "{err}"
    );
    assert!(err.contains(&format!("`ow read {id} --tail 50`")), "{err}");
    assert!(!err.contains("the default"), "{err}");
    let (report, _) = state.json(&["wait", &id, "--stall", "10ms"]);
    let hint = report["hint"].as_str().unwrap();
    assert!(hint.contains(&format!("`ow wait {id}`")), "{hint}");
}

/// A wait ends before the harness stops the shell, but only the harness's own limit counts.
#[test]
fn waits_know_the_shell_timeout() {
    let state = State::new();
    let ow = |env: &str, args: &[&str]| {
        let mut ow = state.ow();
        ow.env("OUTWAIT_SHELL_TIMEOUT", env).args(args);
        ow.output().unwrap()
    };
    let run = ["run", "--name", "a", "--wait", "--json"];
    for (env, option, timeout) in [
        ("2m", &[][..], serde_json::json!(100.0)),
        ("10m", &[], serde_json::json!(580.0)),
        ("none", &[], Value::Null),
        ("", &[], serde_json::json!(540.0)),
        ("2m", &["--timeout", "5m"], serde_json::json!(300.0)),
    ] {
        // Nothing limits what the job itself runs.
        let args = [
            &run[..],
            option,
            &["--", "sh", "-c", "echo [$OUTWAIT_SHELL_TIMEOUT]"],
        ];
        let output = ow(env, &args.concat());
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["timeout_s"], timeout, "{env} {option:?}");
        assert_eq!(report["tail"][0]["text"], "[]");
        let output = ow(env, &[&["wait", "a", "--json"], option].concat());
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["timeout_s"], timeout, "{env} {option:?}");
    }
    let output = ow("soon", &["run", "--name", "b", "--wait", "--", "true"]);
    assert_eq!(output.status.code(), Some(125));
    assert!(stderr(&output).contains("OUTWAIT_SHELL_TIMEOUT: invalid duration `soon`"));
    state.ow().args(["status", "b"]).assert().code(125);
}

/// Starts `ow run --wait` from a shell script, and sends it `signal` while it waits. Returns how it
/// ended, and what it printed on stderr after that.
fn interrupt(
    state: &State,
    name: &str,
    script: &str,
    signal: rustix::process::Signal,
) -> (std::process::ExitStatus, String) {
    let mut ow = std::process::Command::new("sh")
        .args(["-c", script, "sh", env!("CARGO_BIN_EXE_ow")])
        .args(["run", "--name", name, "--wait", "--timeout", "3s", "--"])
        .arg(outwait_testbin::path())
        .arg("sleep:60000")
        .env("OUTWAIT_DIR", state.path())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("works");
    let mut err = std::io::BufReader::new(ow.stderr.take().expect("works"));
    // It waits once it has said which job it waits on.
    let mut line = String::new();
    err.read_line(&mut line).expect("works");
    assert!(line.contains("running as"), "{line}");
    rustix::process::kill_process(rustix::process::Pid::from_child(&ow), signal).expect("works");
    let mut rest = String::new();
    err.read_to_string(&mut rest).expect("works");
    (ow.wait().expect("works"), rest)
}

/// Ctrl-C stops the wait, not the job.
#[test]
fn an_interrupted_wait_says_how_to_go_on() {
    use rustix::process::Signal;
    let state = State::new();
    for (name, signal) in [("a", Signal::INT), ("b", Signal::TERM)] {
        let (status, err) = interrupt(&state, name, r#"exec "$@""#, signal);
        assert_eq!(status.signal(), Some(signal.as_raw()), "{err}");
        let start = format!("note: only the wait was stopped, {name}-1 is still running;");
        assert!(err.starts_with(&start), "{err}");
        assert!(err.contains(&format!("`ow wait {name}-1`")), "{err}");
        assert_eq!(state.json(&["status", name]).0["state"], "running");
    }
}

/// A shell without job control starts `ow wait &` so that it ignores Ctrl-C.
#[test]
fn an_ignored_interrupt_stays_ignored() {
    let state = State::new();
    let script = r#"trap "" INT; exec "$@""#;
    let (status, err) = interrupt(&state, "a", script, rustix::process::Signal::INT);
    assert_eq!(status.code(), Some(124), "{err}");
}

/// Killing `ow` leaves the agent with what it printed so far.
#[test]
fn a_long_run_says_which_job_it_waits_on() {
    let state = State::new();
    let program = outwait_testbin::path();
    let run = |options: &[&str], step: &str| {
        let mut ow = state.ow();
        ow.args(["run", "--name", "a", "--wait"])
            .args(options)
            .arg("--")
            .arg(&program)
            .arg(step);
        stderr(&ow.output().unwrap())
    };
    let running = "note: running as a-1; if this call is cut off, `ow wait a-1` waits for it\n";
    let err = run(&["--timeout", "400ms"], "sleep:60000");
    assert!(err.starts_with(running), "{err}");
    let quiet = run(&["--timeout", "400ms", "--quiet"], "sleep:60000");
    assert!(!quiet.contains("running as"), "{quiet}");
    let json = run(&["--timeout", "400ms", "--json"], "sleep:60000");
    assert_eq!(json, "");
    assert_eq!(run(&[], "exit:0"), "");
}

// ---- wait conditions ----

#[test]
fn wait_until_a_line_matches() {
    let state = State::new();
    let id = state.run(
        "server",
        &[],
        &[
            "out:starting",
            r"out:\e[32mListening\e[0m on :8080",
            "sleep:60000",
        ],
    );
    // Lines are matched without their colors.
    let (reply, code) = state.json(&["wait", &id, "--until", "^Listening on"]);
    assert_eq!(code, 0, "{reply}");
    assert_eq!(reply["fired"], "match");
    assert_eq!(reply["state"], "running");
    assert_eq!(reply["match"]["text"], "Listening on :8080");
    assert_eq!(reply["match"]["stream"], "out");
    assert_eq!(reply["match"]["partial"], false);

    // From the cursor after the match, it doesn't match again.
    let cursor = reply["match"]["cursor"].as_u64().unwrap().to_string();
    let (reply, code) = state.json(&[
        "wait",
        &id,
        "--until",
        "Listening",
        "--since",
        &cursor,
        "--timeout",
        "200ms",
    ]);
    assert_eq!(code, 124, "{reply}");
    assert_eq!(reply["fired"], "timeout");
    assert!(reply.get("match").is_none(), "{reply}");

    // Human form: the outcome names the line, and a note says how to continue.
    let output = state
        .ow()
        .args(["wait", &id, "--until", "Listening"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    let out = stdout(&output);
    assert!(
        out.contains(&format!(
            "matched `Listening on :8080`: {id} is running after "
        )),
        "{out}"
    );
    assert!(
        stderr(&output).contains(&format!("`ow wait {id} --since {cursor}`")),
        "{output:?}"
    );
}

#[test]
fn wait_fail_on_is_checked_first_and_exits_with_1() {
    let state = State::new();
    let id = state.run(
        "build",
        &[],
        &["err:error: ready but broken", "sleep:60000"],
    );
    let (reply, code) = state.json(&["wait", &id, "--until", "ready", "--fail-on", "^error"]);
    assert_eq!(code, 1, "{reply}");
    assert_eq!(reply["fired"], "fail_match");
    assert_eq!(reply["match"]["stream"], "err");
    assert_eq!(reply["match"]["text"], "error: ready but broken");
}

#[test]
fn wait_match_wins_over_exit_and_exit_passes_through_without_one() {
    let state = State::new();
    let id = state.run("done", &[], &["out:all done", "exit:3"]);
    let (reply, code) = state.json(&["wait", &id, "--until", "done"]);
    assert_eq!(code, 0, "{reply}");
    assert_eq!(reply["fired"], "match");
    let (reply, code) = state.json(&["wait", &id, "--until", "nothing like this"]);
    assert_eq!(code, 3, "{reply}");
    assert_eq!(reply["fired"], "exit");
}

#[test]
fn wait_matches_a_line_still_being_written() {
    let state = State::new();
    let id = state.run("ask", &[], &["write:Proceed? ", "sleep:60000"]);
    let (reply, code) = state.json(&["wait", &id, "--until", r"Proceed\?"]);
    assert_eq!(code, 0, "{reply}");
    assert_eq!(reply["match"]["text"], "Proceed? ");
    assert_eq!(reply["match"]["partial"], true);
}

#[test]
fn wait_stall_flags_a_likely_prompt() {
    let state = State::new();
    let id = state.run(
        "prompt",
        &[],
        &["out:connecting", "write:Password: ", "sleep:60000"],
    );
    let (reply, code) = state.json(&["wait", &id, "--stall", "300ms"]);
    assert_eq!(code, 124, "{reply}");
    assert_eq!(reply["fired"], "stall");
    assert_eq!(reply["likely_prompt"], true);
    assert_eq!(reply["state"], "running");

    let output = state
        .ow()
        .args(["wait", &id, "--stall", "300ms"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(124));
    let out = stdout(&output);
    assert!(out.contains("no output for 0.3s: "), "{out}");
    assert!(
        out.contains("it looks like it is waiting for input"),
        "{out}"
    );

    let quiet = state.run("quiet", &[], &["out:working", "sleep:60000"]);
    let (reply, _) = state.json(&["wait", &quiet, "--stall", "200ms"]);
    assert_eq!(reply["fired"], "stall");
    assert_eq!(reply["likely_prompt"], false);
}

#[test]
fn run_waits_when_given_a_condition() {
    let state = State::new();
    let output = state
        .ow()
        .args([
            "run",
            "--json",
            "--until",
            "^ready",
            "--timeout",
            "30s",
            "--",
        ])
        .arg(outwait_testbin::path())
        .args(["out:ready", "sleep:60000"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(reply["fired"], "match");
    assert_eq!(reply["state"], "running");
}

#[test]
fn an_invalid_regex_is_a_usage_error() {
    let state = State::new();
    let id = state.run("re", &[], &["out:x"]);
    let output = state
        .ow()
        .args(["wait", &id, "--until", "("])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(125));
    assert!(stderr(&output).contains("--until"), "{output:?}");
}

#[test]
fn wait_reports_a_signal_as_128_plus_n() {
    let state = State::new();
    let id = state.run("sig", &[], &["signal:TERM"]);
    let (reply, code) = state.json(&["wait", &id]);
    assert_eq!(code, 143);
    assert_eq!(reply["signal"], 15);
    assert_eq!(reply["exit_code"], Value::Null);
}

/// With a long limit, one wait is enough for most builds.
#[test]
fn suggest_knows_the_shell_timeout() {
    let state = State::new();
    let suggest = |args: &[&str], env: &str| {
        let mut ow = state.ow();
        let output = ow
            .env("OUTWAIT_SHELL_TIMEOUT", env)
            .arg("suggest")
            .args(args)
            .write_stdin(r#"{"tool_input":{"command":"make | tail"}}"#)
            .output()
            .unwrap();
        let text = [output.stdout, output.stderr].concat();
        (output.status.code(), String::from_utf8(text).unwrap())
    };
    for (args, env, code, wait) in [
        (&["make | tail"][..], "", 1, "--timeout 100s"),
        (&["make | tail"], "30m", 1, "--timeout 1780s"),
        (
            &["--shell-timeout", "10m", "make | tail"],
            "30m",
            1,
            "--timeout 580s",
        ),
        (
            &["--shell-timeout", "none", "make | tail"],
            "",
            1,
            "--timeout none",
        ),
        (&["--hook"], "30m", 2, "--timeout 1780s"),
        (
            &["--hook", "--shell-timeout", "10m"],
            "",
            2,
            "--timeout 580s",
        ),
        // A hook that is set up wrongly mustn't refuse anything.
        (
            &["--hook"],
            "soon",
            125,
            "OUTWAIT_SHELL_TIMEOUT: invalid duration `soon`",
        ),
    ] {
        let (exit, text) = suggest(args, env);
        assert_eq!(exit, Some(code), "{args:?} {env}: {text}");
        assert!(text.contains(wait), "{args:?} {env}: {text}");
    }
}

#[test]
fn wait_reports_a_lost_job_with_125() {
    let state = State::new();
    let id = state.run("lost", &[], &["sleep:60000"]);
    let (_, supervisor) = state.dir(&id).pids().unwrap().unwrap();
    let pid = rustix::process::Pid::from_raw(i32::try_from(supervisor).unwrap()).unwrap();
    rustix::process::kill_process(pid, rustix::process::Signal::KILL).unwrap();
    let status = state.status_until(&id, |s| s["state"] == "lost");
    let warning = status["warnings"][0].as_str().unwrap();
    assert!(warning.contains("died without recording"), "{warning}");
    let (reply, code) = state.json(&["wait", &id]);
    assert_eq!(code, 125);
    assert_eq!(reply["fired"], "lost");
}

#[test]
fn wait_finds_a_name_s_latest_job() {
    let state = State::new();
    state.run("again", &[], &["exit:1"]);
    state.run("again", &[], &["exit:2"]);
    state.ow().args(["wait", "again"]).assert().code(2);
    state.ow().args(["wait", "again-1"]).assert().code(1);
}

#[test]
fn unknown_jobs_are_errors_with_125() {
    let state = State::new();
    for command in ["wait", "status", "read", "kill"] {
        let output = state.ow().args([command, "nope"]).output().unwrap();
        assert_eq!(output.status.code(), Some(125), "{command}");
        assert_eq!(stderr(&output), "outwait: no job `nope`\n");
        let (reply, code) = state.json(&[command, "nope"]);
        assert_eq!(code, 125);
        assert_eq!(
            reply,
            serde_json::json!({"v": 1, "error": {"code": "job_not_found", "message": "no job `nope`"}})
        );
    }
    state.ow().args(["status", "../etc"]).assert().code(125);
}

// ---- status ----

#[test]
fn status_warns_about_leftovers() {
    let state = State::new();
    let id = state.run("left", &[], &["bg-quiet:sleep:60000", "exit:0"]);
    state.ow().args(["wait", &id]).assert().success();

    let (status, code) = state.json(&["status", &id]);
    assert_eq!(code, 0);
    assert_eq!(status["state"], "exited");
    assert_eq!(status["draining"], true);
    assert_eq!(status["lingering"]["output_open"], false);
    let warning = status["warnings"][0].as_str().unwrap();
    assert!(warning.contains("left 1 process running"), "{warning}");
    assert!(status.get("tail").is_none() && status.get("fired").is_none());

    let output = state.ow().args(["status", &id]).output().unwrap();
    assert!(stdout(&output).starts_with(&format!("{id} exited with code 0")));
    assert!(stdout(&output).contains("still draining"));
    assert!(stderr(&output).starts_with("warning: the command exited but left 1 process running"));
    assert!(stderr(&output).contains(&format!("stop it with `ow kill {id}`")));
}

#[test]
fn status_of_a_running_job() {
    let state = State::new();
    let id = state.run("busy", &[], &["out:working", "sleep:60000"]);
    let status = state.status_until(&id, |s| s["lines"]["out"] == 1);
    assert_eq!(status["state"], "running");
    assert_eq!(status["exit_code"], Value::Null);
    assert!(status["elapsed_s"].as_f64().is_some());
    assert!(status["idle_s"].as_f64().is_some());
    let output = state.ow().args(["status", &id]).output().unwrap();
    assert!(stdout(&output).contains("  output:  8 B out (1 line), 0 B err (0 lines)"));
}

// ---- read ----

#[test]
fn read_heads_tails_and_filters() {
    let state = State::new();
    let id = state.run("lines", &[], &["out:1", "err:e", "out:2", "out:3"]);
    state.ow().args(["wait", &id]).assert().success();
    let read = |args: &[&str]| {
        let output = state.ow().arg("read").arg(&id).args(args).output().unwrap();
        assert!(output.status.success());
        stdout(&output)
    };
    assert_eq!(read(&["--stream", "out"]), "1\n2\n3\n");
    assert_eq!(read(&["--stream", "err"]), "e\n");
    assert_eq!(read(&["--head", "2", "--stream", "out"]), "1\n2\n");
    assert_eq!(read(&["--tail", "2", "--stream", "out"]), "2\n3\n");
    state
        .ow()
        .args(["read", &id, "--head", "1", "--tail", "1"])
        .assert()
        .code(125);
}

#[test]
fn read_grep_finds_lines_with_context() {
    let state = State::new();
    let id = state.finished(
        "search",
        &[
            "out:one",
            r"out:\e[31merror\e[0m: first",
            "out:three",
            "out:four",
            "out:five",
            "out:Error: second",
        ],
    );
    let grep = |args: &[&str]| {
        let output = state.ow().arg("read").arg(&id).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        (stdout(&output), stderr(&output))
    };
    // Matched as shown, so the color code before `error` doesn't matter.
    assert_eq!(grep(&["--grep", "^error"]).0, "error: first\n");
    assert_eq!(
        grep(&["--grep", "(?i)^error", "-C1"]).0,
        "one\nerror: first\nthree\n--\nfive\nError: second\n"
    );
    assert_eq!(
        grep(&["--grep", "(?i)^error", "-C1", "-B0", "--head", "1"]).0,
        "error: first\nthree\n"
    );
    assert_eq!(
        grep(&["--grep", "(?i)^error", "--tail", "1"]).0,
        "Error: second\n"
    );
    assert_eq!(
        grep(&["--grep", "nothing"]),
        (String::new(), "no lines match\n".to_owned())
    );

    let (reply, code) = state.json(&["read", &id, "--grep", "^error", "-A", "1"]);
    assert_eq!(code, 0);
    assert_eq!(reply["matches"], 1);
    let lines = reply["lines"].as_array().unwrap();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["match"], true);
    assert_eq!(lines[1]["text"], "three");
    assert_eq!(lines[1]["match"], false);

    // Context needs a pattern.
    state.ow().args(["read", &id, "-C1"]).assert().code(125);
}

#[test]
fn read_grep_continues_after_a_byte_limit() {
    let state = State::new();
    let steps: Vec<String> = (0..50)
        .flat_map(|i| [format!("out:hit {i}"), "sleep:1".to_owned()])
        .collect();
    let steps: Vec<&str> = steps.iter().map(String::as_str).collect();
    let id = state.finished("many", &steps);
    let mut since = "0".to_owned();
    let mut texts = Vec::new();
    let mut pages = 0;
    loop {
        let (reply, _) = state.json(&[
            "read",
            &id,
            "--grep",
            "^hit",
            "--max-bytes",
            "100",
            "--since",
            &since,
        ]);
        for line in reply["lines"].as_array().unwrap() {
            texts.push(line["text"].as_str().unwrap().to_owned());
        }
        pages += 1;
        if reply["truncated"] == false {
            break;
        }
        since = reply["cursor"].to_string();
    }
    let expected: Vec<String> = (0..50).map(|i| format!("hit {i}")).collect();
    assert_eq!(texts, expected);
    assert!(pages > 1);
}

#[test]
fn read_pages_with_max_bytes_and_since() {
    // One long line arrives in several records (pipes are read 64 KiB at a time), so a byte
    // limit has to cut it into partial lines.
    // 120 KB: more than one 64 KiB read, less than Linux's 128 KiB limit on one argument.
    let long = "x".repeat(120_000);
    let state = State::new();
    let id = state.run("pages", &[], &[&format!("out:{long}")]);
    state.ow().args(["wait", &id]).assert().success();

    let mut cursor = 0;
    let mut text = String::new();
    let mut pages = 0;
    loop {
        let since = cursor.to_string();
        // `--raw`, so the long line isn't cut for display.
        let (reply, code) = state.json(&[
            "read",
            &id,
            "--raw",
            "--max-bytes",
            "100K",
            "--since",
            &since,
        ]);
        assert_eq!(code, 0);
        for line in reply["lines"].as_array().unwrap() {
            text.push_str(line["text"].as_str().unwrap());
            if line["partial"] == false {
                text.push('\n');
            }
        }
        cursor = reply["cursor"].as_u64().unwrap();
        pages += 1;
        if reply["truncated"] == false {
            break;
        }
    }
    assert_eq!(text, format!("{long}\n"));
    assert!(pages >= 2, "{pages}");

    let output = state
        .ow()
        .args(["read", &id, "--raw", "--max-bytes", "100K"])
        .output()
        .unwrap();
    assert!(stdout(&output).len() <= 100 * 1024 + 1);
    assert!(stderr(&output).contains(&format!("ow read {id} --since ")));
    let unlimited = state
        .ow()
        .args(["read", &id, "--raw", "--max-bytes", "0"])
        .output()
        .unwrap();
    assert_eq!(stdout(&unlimited), format!("{long}\n"));

    // Without `--raw`, the line is cut for display.
    let cut = state
        .ow()
        .args(["read", &id, "--max-bytes", "0"])
        .output()
        .unwrap();
    let shown = "x".repeat(2000);
    assert_eq!(stdout(&cut), format!("{shown} […118000 more chars]\n"));
}

#[test]
fn read_json_lines() {
    let state = State::new();
    let id = state.run("json", &[], &["out:\\e[1mbold\\e[0m", "err:\\xff"]);
    state.ow().args(["wait", &id]).assert().success();
    let (reply, _) = state.json(&["read", &id]);
    assert_eq!(reply["v"], 1);
    assert_eq!(reply["id"], id);
    assert_eq!(reply["truncated"], false);
    assert_eq!(reply["omitted_bytes"], 0);
    let lines = reply["lines"].as_array().unwrap();
    // The two streams have no order between them, so look lines up by stream.
    let text = |stream: &str| {
        lines
            .iter()
            .find(|line| line["stream"] == stream)
            .map(|line| line["text"].clone())
    };
    // Normalized and never colored; invalid UTF-8 is replaced.
    assert_eq!(text("out").unwrap(), "bold");
    assert_eq!(text("err").unwrap(), "\u{fffd}");

    let (reply, _) = state.json(&["read", &id, "--raw", "--stream", "out"]);
    assert_eq!(reply["lines"][0]["text"], "\u{1b}[1mbold\u{1b}[0m");

    // Human `--raw` writes the bytes as recorded.
    let output = state
        .ow()
        .args(["read", &id, "--raw", "--stream", "err"])
        .output()
        .unwrap();
    assert_eq!(output.stdout, b"\xff\n");
}

/// `ow read ID ARGS...`, returning stdout; fails the test unless it exits with 0.
fn read(state: &State, id: &str, args: &[&str], env: &[(&str, &str)]) -> String {
    let output = state
        .ow()
        .args(["read", id])
        .args(args)
        .envs(env.iter().copied())
        .output()
        .expect("ow runs");
    assert!(output.status.success(), "{output:?}");
    stdout(&output)
}

#[test]
fn read_shows_what_a_terminal_would() {
    let state = State::new();
    let id = state.run(
        "tty",
        &[],
        &[
            r"out:10%\r50%\r100%",
            r"out:\e]0;title\x07\e[31mred\e[0m",
            "out:abcdefgh",
        ],
    );
    state.ow().args(["wait", &id]).assert().success();

    // Not a terminal, so no color.
    assert_eq!(read(&state, &id, &[], &[]), "100%\nred\nabcdefgh\n");
    let red = "100%\n\u{1b}[31mred\u{1b}[0m\nabcdefgh\n";
    assert_eq!(read(&state, &id, &["--color", "always"], &[]), red);
    assert_eq!(read(&state, &id, &[], &[("CLICOLOR_FORCE", "1")]), red);
    assert_eq!(
        read(
            &state,
            &id,
            &[],
            &[("CLICOLOR_FORCE", "1"), ("NO_COLOR", "1")]
        ),
        "100%\nred\nabcdefgh\n"
    );
    assert_eq!(
        read(&state, &id, &["--max-line", "5", "--tail", "1"], &[]),
        "abcde […3 more chars]\n"
    );
    assert_eq!(
        read(&state, &id, &["--raw", "--head", "2"], &[]),
        "10%\r50%\r100%\n\u{1b}]0;title\u{7}\u{1b}[31mred\u{1b}[0m\n"
    );
}

#[test]
fn read_timestamps() {
    let state = State::new();
    let id = state.run("ts", &[], &["out:a", "out:b"]);
    state.ow().args(["wait", &id]).assert().success();
    let elapsed = read(&state, &id, &["--ts", "elapsed"], &[]);
    assert!(elapsed.starts_with("[00:00."), "{elapsed}");
    assert!(elapsed.ends_with("] b\n"), "{elapsed}");
    let delta = read(&state, &id, &["--ts", "delta"], &[]);
    assert!(delta.starts_with("[+0.000s] a\n[+0."), "{delta}");
    let abs = read(&state, &id, &["--ts", "abs", "--head", "1"], &[]);
    assert!(abs.starts_with("[20") && abs.ends_with("Z] a\n"), "{abs}");
}

/// The cause is often far above the last lines.
#[test]
fn a_failed_wait_shows_lines_that_look_like_errors() {
    let state = State::new();
    let script = "seq 20; echo 'a.c:3: error: no x'; echo '  int y = x;'; seq 21 99; exit 2";
    let shown = "\
--- lines that look like errors ---
20
a.c:3: error: no x
  int y = x;
21
22
--- last 2 lines ---
98
99
";
    let run = |options: &[&str], script: &str| {
        let mut ow = state.ow();
        ow.args(["run", "--name", "a", "--wait", "--tail", "2"])
            .args(options)
            .args(["--", "sh", "-c", script])
            .output()
            .unwrap()
    };
    let output = run(&[], script);
    assert_eq!(output.status.code(), Some(2));
    let out = String::from_utf8(output.stdout).unwrap();
    assert!(out.starts_with(shown), "{out}");
    let err = String::from_utf8(output.stderr).unwrap();
    let hint = "note: all output is kept, 101 lines; no need to run it again to see more: `ow read a-1 --grep";
    assert!(err.contains(hint), "{err}");

    let json = |options: &[&str], script: &str| -> Value {
        let output = run(&[options, &["--json"]].concat(), script);
        serde_json::from_slice(&output.stdout).unwrap()
    };
    let report = json(&[], script);
    assert_eq!(report["errors"][1]["text"], "a.c:3: error: no x");
    assert_eq!(report["errors_truncated"], false);
    let report = json(&["--errors", "1"], script);
    assert_eq!(report["errors"].as_array().unwrap().len(), 1);
    assert_eq!(report["errors"][0]["text"], "a.c:3: error: no x");
    // The tail keeps its half of the limit.
    let long = format!("echo error: {}; seq 9; exit 1", "x".repeat(900));
    let report = json(&["--max-bytes", "500"], &long);
    assert_eq!(report["errors"], serde_json::json!([]));
    assert_eq!(report["errors_truncated"], true);
    assert_eq!(report["tail"][1]["text"], "9");

    // Nothing to add: it worked, wasn't wanted, or is in the last lines.
    let success = script.replace("exit 2", "exit 0");
    for (options, script) in [
        (&[][..], success.as_str()),
        (&["--errors", "0"], script),
        (&["--tail", "0"], script),
        (&["--tail", "all"], script),
    ] {
        let report = json(options, script);
        assert_eq!(
            report["errors"],
            serde_json::json!([]),
            "{options:?} {script}"
        );
    }
    // Stdout and stderr are separate pipes, so go on only once the line on stderr is in the log.
    let script = format!(
        "echo 'bad magic number' >&2; \
         until grep -rqs 'bad magic' '{}'/jobs/*/log; do sleep 0.01; done; seq 9; exit 1",
        state.path().display()
    );
    let report = json(&[], &script);
    assert_eq!(report["errors"][0]["text"], "bad magic number");
    let hint = report["hint"].as_str().unwrap();
    assert!(hint.contains("10 lines (9 stdout, 1 stderr)"), "{hint}");
    assert!(hint.contains("--stream err --tail 50"), "{hint}");
    // Nothing was left out, or nothing went wrong.
    for script in ["echo a; exit 1", "seq 9"] {
        assert!(json(&[], script).get("hint").is_none(), "{script}");
    }
}

#[test]
fn wait_tail_is_normalized() {
    let state = State::new();
    let id = state.run("tail", &[], &[r"out:\e[1mbuilding 1/2\rbuilding 2/2\e[0m"]);
    let output = state.ow().args(["wait", &id]).output().unwrap();
    assert!(stdout(&output).starts_with("building 2/2\n"), "{output:?}");
    let (reply, _) = state.json(&["wait", &id]);
    assert_eq!(reply["tail"][0]["text"], "building 2/2");
}

// ---- watch ----

#[test]
fn watch_prints_lines_until_the_job_is_over() {
    let state = State::new();
    let id = state.run("w", &[], &["out:first", "err:second", "exit:2"]);
    let output = state
        .ow()
        .args(["watch", &id, "--stream", "out"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(stdout(&output), "first\n");
    let err = stderr(&output);
    assert!(
        err.starts_with(&format!("{id} exited with code 2 after ")),
        "{err}"
    );
}

#[test]
fn watch_follows_output_left_behind_until_drained() {
    let state = State::new();
    // The command exits at once; a background copy writes later, holding the output open.
    let id = state.run("bg", &[], &["out:main", "bg:sleep:300,out:late"]);
    let output = state.ow().args(["watch", &id]).output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(stdout(&output), "main\nlate\n");
}

#[test]
fn watch_streams_lines_as_they_come() {
    use std::io::{BufRead, BufReader};
    use std::sync::mpsc;

    let state = State::new();
    let gate = state.path().join("gate");
    let gate_step = format!("await:{}", gate.display());
    let id = state.run("live", &[], &["out:before", &gate_step, "out:after"]);
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_ow"))
        .env("OUTWAIT_DIR", state.path())
        .args(["watch", &id])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let (send, receive) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            send.send(line.unwrap()).unwrap();
        }
    });
    // The job is blocked on the gate, so this line can only come from following.
    let first = receive.recv_timeout(Duration::from_secs(10));
    std::fs::write(&gate, "").unwrap();
    assert_eq!(first.as_deref(), Ok("before"));
    assert_eq!(
        receive.recv_timeout(Duration::from_secs(10)).as_deref(),
        Ok("after")
    );
    assert!(child.wait().unwrap().success());
    reader.join().unwrap();
}

#[test]
fn watch_json_and_grep() {
    let state = State::new();
    let id = state.run(
        "j",
        &[],
        &["out:compiling", r"err:\e[31merror\e[0m: boom", "exit:1"],
    );
    let output = state
        .ow()
        .args(["watch", &id, "--json", "--grep", "^error"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let events: Vec<Value> = stdout(&output)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(events[0]["v"], 1);
    assert_eq!(events[0]["event"], "line");
    assert_eq!(events[0]["stream"], "err");
    assert_eq!(events[0]["text"], "error: boom");
    assert!(events[0]["cursor"].as_u64().unwrap() > 0);
    assert_eq!(events[1]["event"], "end");
    assert_eq!(events[1]["fired"], "exit");
    assert_eq!(events[1]["exit_code"], 1);
}

#[test]
fn watch_timeout() {
    let state = State::new();
    let id = state.run("slow", &[], &["out:x", "sleep:60000"]);
    let output = state
        .ow()
        .args(["watch", &id, "--timeout", "200ms"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(124));
    assert_eq!(stdout(&output), "x\n");
    assert!(
        stderr(&output).starts_with("timed out waiting after 0.2s: "),
        "{output:?}"
    );
}

// ---- run --io ----

#[test]
fn stdout_is_a_terminal_unless_pipes_are_asked_for() {
    let state = State::new();
    for (args, stream, text) in [
        (&[][..], "out", "in=false out=true err=false ctl=false"),
        (
            &["--io", "pipes"][..],
            "out",
            "in=false out=false err=false ctl=false",
        ),
        (
            &["--io", "pty"][..],
            "pty",
            "in=true out=true err=true ctl=true",
        ),
    ] {
        let id = state.run("io", args, &["tty:"]);
        let (reply, code) = state.json(&["wait", &id]);
        assert_eq!(code, 0, "{reply}");
        assert_eq!(reply["io"], *args.last().unwrap_or(&"hybrid"));
        assert_eq!(reply["warnings"], serde_json::json!([]));
        assert_eq!(reply["tail"][0]["stream"], stream);
        assert_eq!(reply["tail"][0]["text"], text);
    }
}

#[test]
fn color_env_sets_and_removes_variables() {
    const NAMES: [&str; 6] = [
        "NO_COLOR",
        "CLICOLOR",
        "CLICOLOR_FORCE",
        "FORCE_COLOR",
        "CARGO_TERM_COLOR",
        "TERM",
    ];
    let state = State::new();
    let values = |args: &[&str]| {
        let output = state
            .ow()
            // What the caller has set, for and against.
            .envs(NAMES.map(|name| (name, "inherited")))
            .args(["run", "--name", "color", "--wait", "--json"])
            .args(args)
            .arg("--")
            .arg(outwait_testbin::path())
            .args(NAMES.map(|name| format!("env:{name}")))
            .output()
            .unwrap();
        let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
        reply["tail"]
            .as_array()
            .unwrap()
            .iter()
            .map(|line| line["text"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let same = "inherited";
    assert_eq!(values(&["--io", "pipes"]), [same; 6]);
    assert_eq!(
        values(&[]),
        [same, same, same, same, same, "xterm-256color"]
    );
    assert_eq!(
        values(&["--color-env", "off"]),
        ["1", "0", "", "", "never", "dumb"]
    );
    assert_eq!(
        values(&["--color-env", "force", "--io", "pipes"]),
        ["", "1", "1", "1", "always", "xterm-256color"]
    );
    // `--env` wins.
    assert_eq!(
        values(&["--color-env", "off", "--env", "TERM=xterm"])
            .last()
            .unwrap(),
        "xterm"
    );
}

#[test]
fn a_prompt_in_a_pty_job_stalls_and_can_be_killed() {
    let state = State::new();
    let id = state.run(
        "ask",
        &["--io", "pty"],
        &["write:Continue? ", "sleep:60000"],
    );
    let (reply, code) = state.json(&["wait", &id, "--stall", "200ms"]);
    assert_eq!(code, 124, "{reply}");
    assert_eq!(reply["likely_prompt"], true, "{reply}");
    state.ow().args(["kill", &id]).assert().success();
    let (reply, _) = state.json(&["wait", &id]);
    assert_eq!(reply["killed"], true, "{reply}");
}

// ---- ls and gc ----

#[test]
fn ls_lists_newest_first_with_filters() {
    let state = State::new();
    let first = state.finished("build", &["exit:3"]);
    let second = state.finished("build", &["exit:0"]);
    let other = state.finished("test", &["exit:0"]);
    let running = state.run("server", &[], &["sleep:60000"]);
    let (reply, code) = state.json(&["ls"]);
    assert_eq!(code, 0);
    assert_eq!(reply["v"], 1);
    let ids: Vec<&str> = reply["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|job| job["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [&*running, &*other, &*second, &*first]);
    assert_eq!(reply["jobs"][0]["state"], "running");
    assert_eq!(reply["jobs"][3]["exit_code"], 3);
    assert!(reply["jobs"][3]["disk_bytes"].as_u64().unwrap() > 0);
    assert_eq!(reply["more"], 0);

    let (reply, _) = state.json(&["ls", "--name", "build", "--limit", "1"]);
    assert_eq!(reply["jobs"].as_array().unwrap().len(), 1);
    assert_eq!(reply["jobs"][0]["id"], &*second);
    assert_eq!(reply["more"], 1);
    let (reply, _) = state.json(&["ls", "--state", "running,lost"]);
    assert_eq!(reply["jobs"].as_array().unwrap().len(), 1);
    // Jobs here start in the test's own directory, not in the state directory.
    let here = state
        .ow()
        .current_dir(state.path())
        .args(["ls", "--here", "--json"])
        .output()
        .unwrap();
    let here: Value = serde_json::from_slice(&here.stdout).unwrap();
    assert_eq!(here["jobs"].as_array().unwrap().len(), 0);

    let table = state.ow().arg("ls").output().unwrap();
    let table = stdout(&table);
    let lines: Vec<&str> = table.lines().collect();
    assert!(lines[0].starts_with("ID "), "{table}");
    assert!(lines[1].starts_with(&format!("{running} ")), "{table}");
    assert!(lines[1].contains(" running "), "{table}");
    state.ow().args(["kill", &running]).assert().success();
}

/// `ow` in a new directory `name` of `parent`, which is a project of its own.
fn ow_in_project(state: &State, parent: &Path, name: &str) -> impl Fn(&[&str]) -> Output {
    let project = parent.join(name);
    std::fs::create_dir_all(project.join(".git")).expect("creates the project");
    let ow = state.ow();
    let (program, state) = (ow.get_program().to_owned(), state.path().to_owned());
    move |args| {
        Command::new(&program)
            .current_dir(&project)
            .env("OUTWAIT_DIR", &state)
            .env_remove("OUTWAIT_TAGS")
            .env_remove("OUTWAIT_SHELL_TIMEOUT")
            .args(args)
            .output()
            .expect("ow runs")
    }
}

#[test]
fn names_look_in_the_project_first() {
    let state = State::new();
    let root = tempfile::tempdir().unwrap();
    let a = ow_in_project(&state, root.path(), "a");
    let b = ow_in_project(&state, root.path(), "b");
    let testbin = outwait_testbin::path();
    let testbin = testbin.to_str().unwrap();
    for (ow, text) in [(&a as &dyn Fn(&[&str]) -> Output, "of a"), (&b, "of b")] {
        let line = format!("out:{text}");
        let ran = ow(&["run", "--wait", "--name", "build", "--", testbin, &line]);
        assert!(ran.status.success(), "{ran:?}");
    }
    let read = a(&["read", "build"]);
    assert_eq!(stdout(&read), "of a\n");
    assert_eq!(stderr(&read), "");
    assert_eq!(stdout(&b(&["read", "build"])), "of b\n");

    // Another project gets the newest one, and is told so.
    let c = ow_in_project(&state, root.path(), "c");
    let read = c(&["read", "build"]);
    assert_eq!(stdout(&read), "of b\n");
    assert!(
        stderr(&read).starts_with("note: this project has no job `build`; build-2 was started in "),
        "{read:?}"
    );
    // JSON may be read together with stderr.
    let status = c(&["status", "build", "--json"]);
    assert_eq!(stderr(&status), "");
    assert_eq!(parsed(&status)["id"], "build-2");
}

#[test]
fn kill_by_name_stays_in_the_project() {
    let state = State::new();
    let root = tempfile::tempdir().unwrap();
    let a = ow_in_project(&state, root.path(), "a");
    let b = ow_in_project(&state, root.path(), "b");
    let testbin = outwait_testbin::path();
    let testbin = testbin.to_str().unwrap();
    let out = root.path().to_str().unwrap();
    // Its working directory is in no project, but it was started from this one.
    let run = ["run", "--json", "--name", "server", "--cwd", out, "--"];
    let started = parsed(&a(&[&run[..], &[testbin, "sleep:60000"]].concat()));
    let short_id = started["short_id"].as_str().unwrap();
    for not_exact in ["server", &short_id[..5]] {
        let refused = b(&["kill", not_exact]);
        assert_eq!(refused.status.code(), Some(125), "{refused:?}");
        assert!(
            stderr(&refused).contains("`ow kill server-1` stops it"),
            "{refused:?}"
        );
    }
    let refused = parsed(&b(&["kill", "server", "--json"]));
    assert_eq!(refused["error"]["code"], "job_elsewhere");
    assert_eq!(refused["id"], "server-1");
    assert_eq!(
        parsed(&b(&["status", "server", "--json"]))["state"],
        "running"
    );
    // From its own project the name is enough, and the short id is exact everywhere.
    assert!(a(&["kill", "server"]).status.success());
    assert!(b(&["kill", short_id]).status.success());
}

#[test]
fn short_ids_are_shown_and_found() {
    let state = State::new();
    let id = state.finished("build", &["out:hello"]);
    let (status, _) = state.json(&["status", &id]);
    let short_id = status["short_id"].as_str().unwrap();
    assert_eq!(short_id.len(), 8);
    let (jobs, _) = state.json(&["ls"]);
    assert_eq!(jobs["jobs"][0]["short_id"], short_id);
    let table = state.ow().arg("ls").output().unwrap();
    assert!(stdout(&table).contains(short_id), "{table:?}");
    let (read, _) = state.json(&["read", &short_id[..6]]);
    assert_eq!(read["id"], &*id);
}

#[test]
fn jobs_without_a_name_are_named_after_their_command() {
    let state = State::new();
    let testbin = outwait_testbin::path();
    let testbin = testbin.to_str().unwrap();
    let script = format!("{testbin} out:s3cret");
    for id in ["outwait-testbin-1", "outwait-testbin-2"] {
        let (run, code) = state.json(&["run", "--wait", "--", "sh", "-c", &script]);
        assert_eq!(code, 0);
        assert_eq!(run["id"], id);
        assert_eq!(run["name"], "outwait-testbin");
    }
    let (read, _) = state.json(&["read", "outwait-testbin"]);
    assert_eq!(read["id"], "outwait-testbin-2");

    // For `gc`, they are one name together, or the last job of every command would stay forever.
    state.json(&["run", "--wait", "--", "true"]);
    state.finished("true-named", &["exit:0"]);
    let (gc, _) = state.json(&["gc", "--older-than", "0"]);
    let removed: Vec<&str> = gc["removed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|job| job["id"].as_str().unwrap())
        .collect();
    assert_eq!(removed, ["outwait-testbin-1", "outwait-testbin-2"]);
}

#[test]
fn run_refuses_timeout_before_the_command() {
    let state = State::new();
    let refused = state
        .ow()
        .args(["run", "--wait", "--", "timeout", "300", "echo", "a b"])
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(125));
    let message = stderr(&refused);
    assert!(message.contains("`timeout 300` would stop"), "{message}");
    assert!(
        message.contains("the command `echo 'a b'` instead"),
        "{message}"
    );
    let (reply, code) = state.json(&["run", "--", "env", "A=1", "timeout", "5", "true"]);
    assert_eq!((code, &reply["error"]["code"]), (125, &"time_limit".into()));
    let (jobs, _) = state.json(&["ls"]);
    assert_eq!(jobs["jobs"], serde_json::json!([]));

    // What it says to run instead, for a command that must be stopped, works.
    let in_shell = message.split('`').nth(5).unwrap();
    assert!(
        in_shell.starts_with("sh -c 'timeout 300 echo "),
        "{in_shell}"
    );
    let output = Command::new("sh")
        .args([
            "-c",
            &format!("{} run -- {in_shell}", env!("CARGO_BIN_EXE_ow")),
        ])
        .env("OUTWAIT_DIR", state.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

/// What `ow suggest` calls a job must be the name that `ow run` gives it.
#[test]
fn suggested_names_are_those_of_the_jobs() {
    let state = State::new();
    let bin = tempfile::tempdir().unwrap();
    // Everything that the suggested commands run.
    for program in ["cargo", "make", "npm", "pytest", "python3"] {
        std::os::unix::fs::symlink("/usr/bin/true", bin.path().join(program)).unwrap();
    }
    let path = format!("{}:/usr/bin:/bin", bin.path().display());
    for line in [
        "cargo test -p 'a b' 2>&1 | tail -5",
        "cd /tmp && A=1 timeout 60 cargo nextest run | grep x",
        "make -j8 all | tail",
        "make $EMPTY check | tail",
        "npm run build:web | tail",
        "python3 -I -m pytest -q | tail",
        "(cd /tmp && make) | tail",
    ] {
        let (reply, _) = state.json(&["suggest", line]);
        let instead = reply["suggestions"][0]["use"].as_str().unwrap();
        let parts: Vec<&str> = instead.split('`').collect();
        let ow = env!("CARGO_BIN_EXE_ow");
        let read = parts
            .iter()
            .find_map(|part| part.strip_prefix("ow read "))
            .unwrap_or_else(|| panic!("{instead}"));
        let name = read.split(' ').next().unwrap();
        let run = parts[1].strip_prefix("ow").unwrap();
        let ran = Command::new("bash")
            .env("PATH", &path)
            .env("OUTWAIT_DIR", state.path())
            .args(["-c", &format!("{ow}{run}")])
            .output()
            .unwrap();
        assert!(ran.status.success(), "{line}: {ran:?}");
        let (newest, _) = state.json(&["ls", "--limit", "1"]);
        assert_eq!(newest["jobs"][0]["name"], name, "{line}: {run}");
    }
}

#[test]
fn ls_with_no_jobs() {
    let state = State::new();
    let output = state.ow().arg("ls").output().unwrap();
    assert!(output.status.success());
    assert_eq!(stdout(&output), "");
    assert_eq!(stderr(&output), "no jobs\n");
}

#[test]
fn gc_removes_old_finished_jobs() {
    let state = State::new();
    for _ in 0..3 {
        state.finished("build", &["out:x"]);
    }
    let running = state.run("server", &[], &["sleep:60000"]);
    // Nothing is a week old.
    let (reply, code) = state.json(&["gc"]);
    assert_eq!(code, 0);
    assert_eq!(reply["removed"], serde_json::json!([]));
    assert_eq!(reply["kept"], 4);

    let output = state
        .ow()
        .args(["gc", "--older-than", "0", "--dry-run"])
        .output()
        .unwrap();
    let text = stdout(&output);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 3, "{text}");
    assert!(lines[0].starts_with("would remove build-1 ("), "{text}");
    assert!(lines[1].starts_with("would remove build-2 ("), "{text}");
    assert!(lines[2].starts_with("would remove 2 jobs, "), "{text}");
    assert!(lines[2].ends_with("; kept 2 jobs"), "{text}");

    let (reply, code) = state.json(&["gc", "--older-than", "0"]);
    assert_eq!(code, 0);
    let removed: Vec<&str> = reply["removed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|job| job["id"].as_str().unwrap())
        .collect();
    assert_eq!(removed, ["build-1", "build-2"]);
    assert!(reply["freed_bytes"].as_u64().unwrap() > 0);
    // `build` still finds the newest build, and the running job is untouched.
    state.ow().args(["status", "build"]).assert().success();
    state.ow().args(["status", &running]).assert().success();
    state.ow().args(["kill", &running]).assert().success();
}

// ---- kill ----

#[test]
fn kill_stops_a_job_and_reports() {
    let state = State::new();
    let id = state.run("stop", &[], &["sleep:60000"]);
    let (reply, code) = state.json(&["kill", &id]);
    assert_eq!(code, 0);
    assert_eq!(reply["signal"], "TERM");
    assert_eq!(reply["signalled"].as_array().unwrap().len(), 1);
    assert_eq!(reply["escalated"], serde_json::json!([]));
    assert_eq!(reply["remaining"], serde_json::json!([]));

    // `kill` waits for the supervisor, so the job is settled at once.
    let (status, _) = state.json(&["status", &id]);
    assert_eq!(status["state"], "exited");
    assert_eq!(status["draining"], false);
    assert_eq!(status["killed"], true);
    assert_eq!(status["signal"], 15);

    let output = state.ow().args(["kill", &id]).output().unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(stdout(&output), format!("{id}: nothing to stop\n"));
}

#[test]
fn kill_escalates_and_takes_a_signal() {
    let state = State::new();
    let id = state.run(
        "stubborn",
        &[],
        &["ignore:TERM", "out:ready", "sleep:60000"],
    );
    state.status_until(&id, |s| s["lines"]["out"] == 1);
    let output = state
        .ow()
        .args(["kill", &id, "--grace", "100ms"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        stdout(&output),
        format!("{id}: sent TERM to 1 process; 1 needed SIGKILL\n")
    );

    let id = state.run("hup", &[], &["sleep:60000"]);
    let (reply, _) = state.json(&["kill", &id, "--signal", "HUP"]);
    assert_eq!(reply["signal"], "HUP");
    let (status, _) = state.json(&["status", &id]);
    assert_eq!(status["signal"], 1);
    state
        .ow()
        .args(["kill", &id, "--signal", "USR1"])
        .assert()
        .code(125);
}

// ---- tags ----

#[test]
fn tags_come_from_the_flag_and_the_environment() {
    let state = State::new();
    let output = state
        .ow()
        .env("OUTWAIT_TAGS", "session-1, ci,")
        .args([
            "run", "--json", "--tag", "b,a", "--tag", "ci", "--wait", "--",
        ])
        .arg(outwait_testbin::path())
        .arg("exit:0")
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let tags = serde_json::json!(["a", "b", "ci", "session-1"]);
    assert_eq!(report["tags"], tags);
    state.run("untagged", &[], &["exit:0"]);

    let (list, _) = state.json(&["ls", "--tag", "session-1"]);
    assert_eq!(list["jobs"].as_array().unwrap().len(), 1);
    assert_eq!(list["jobs"][0]["tags"], tags);
    assert_eq!(
        state.json(&["ls", "--tag", "x"]).0["jobs"],
        serde_json::json!([])
    );
}

#[test]
fn unusable_tags_start_nothing() {
    let state = State::new();
    state
        .ow()
        .args(["run", "--tag", "a b", "--", "true"])
        .assert()
        .code(125);
    let output = state
        .ow()
        .env("OUTWAIT_TAGS", "ok,no/slash")
        .args(["run", "--json", "--", "true"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(125));
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(reply["error"]["code"], "invalid_tag");
    let message = reply["error"]["message"].as_str().unwrap();
    assert!(message.starts_with("OUTWAIT_TAGS: "), "{message}");
    assert_eq!(state.json(&["ls"]).0["jobs"], serde_json::json!([]));
}

/// Stops running jobs and leftovers with the tag, and nothing else.
#[test]
fn kill_by_tag() {
    let state = State::new();
    let tag = ["--tag", "burst"];
    let running = state.run("a", &tag, &["sleep:60000"]);
    let stubborn = state.run("b", &tag, &["ignore:TERM", "out:ready", "sleep:60000"]);
    state.status_until(&stubborn, |s| s["lines"]["out"] == 1);
    state.run("done", &tag, &["exit:0"]);
    state.status_until("done", |s| s["state"] == "exited" && s["draining"] == false);
    let other = state.run("other", &["--tag", "burst-2"], &["sleep:60000"]);

    let (reply, code) = state.json(&["kill", "--tag", "burst", "--grace", "200ms"]);
    assert_eq!(code, 0, "{reply}");
    assert_eq!(reply["tag"], "burst");
    let ids: Vec<&str> = reply["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|job| job["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [running.as_str(), stubborn.as_str()]);
    assert_eq!(reply["jobs"][0]["escalated"], serde_json::json!([]));
    assert_eq!(reply["jobs"][1]["escalated"].as_array().unwrap().len(), 1);
    assert_eq!(reply["failed"], serde_json::json!([]));
    assert_eq!(reply["lost"], serde_json::json!([]));
    assert_eq!(state.json(&["status", &running]).0["killed"], true);
    assert_eq!(state.json(&["status", &other]).0["state"], "running");

    let output = state
        .ow()
        .args(["kill", "--tag", "burst"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(stdout(&output), "nothing to stop with tag burst\n");

    // One or the other.
    state.ow().arg("kill").assert().code(125);
    state
        .ow()
        .args(["kill", &other, "--tag", "burst"])
        .assert()
        .code(125);
}

/// Kills the job's supervisor and waits until the job is lost; returns the command's pid.
fn lose_supervisor(state: &State, id: &str) -> u32 {
    let (command, supervisor) = state.dir(id).pids().expect("readable").expect("started");
    let pid =
        rustix::process::Pid::from_raw(i32::try_from(supervisor).expect("works")).expect("works");
    rustix::process::kill_process(pid, rustix::process::Signal::KILL).expect("works");
    state.status_until(id, |s| s["state"] == "lost");
    command
}

/// Without a supervisor, a job's command is still recognized by when it started.
#[test]
fn lost_jobs_report_whether_the_command_still_runs() {
    let state = State::new();
    let tag = ["--io", "pipes", "--tag", "burst"];
    let id = state.run("l", &tag, &["sleep:60000"]);
    let command = lose_supervisor(&state, &id);
    let (status, _) = state.json(&["status", &id]);
    assert_eq!(
        status["lost"],
        serde_json::json!({ "command": "running", "pids": [command] })
    );
    let warning = status["warnings"][0].as_str().unwrap();
    assert!(warning.contains("is still running (pid "), "{warning}");

    let (reply, code) = state.json(&["kill", "--tag", "burst"]);
    assert_eq!(code, 0);
    assert_eq!(reply["jobs"][0]["signalled"], serde_json::json!([command]));
    assert_eq!(reply["lost"], serde_json::json!([]));

    let (status, _) = state.json(&["status", &id]);
    assert_eq!(
        status["lost"],
        serde_json::json!({ "command": "gone", "pids": [] })
    );
    let warning = status["warnings"][0].as_str().unwrap();
    assert!(warning.contains("gone too"), "{warning}");
}

/// Rewrites the identity recorded for the job's command, or removes it.
fn set_identity(state: &State, id: &str, identity: Option<&str>) {
    let path = state.dir(id).file(job::files::EVENTS);
    let text = std::fs::read_to_string(&path).expect("works");
    let mut started: Value =
        serde_json::from_str(text.lines().next().expect("works")).expect("works");
    assert_eq!(started["event"], "started");
    assert!(started["identity"].is_string(), "{started}");
    started["identity"] = identity.into();
    std::fs::write(&path, format!("{started}\n")).expect("works");
}

/// Nothing that merely has a lost job's process id is stopped; in doubt, only for a single job.
#[test]
fn kill_spares_processes_that_are_not_the_lost_jobs() {
    let state = State::new();
    let tag = ["--io", "pipes", "--tag", "burst"];
    let id = state.run("l", &tag, &["sleep:60000"]);
    let command = lose_supervisor(&state, &id);

    set_identity(&state, &id, Some("another process"));
    assert_eq!(state.json(&["status", &id]).0["lost"]["command"], "gone");
    let (reply, _) = state.json(&["kill", &id]);
    assert_eq!(reply["signalled"], serde_json::json!([]));
    let (reply, _) = state.json(&["kill", "--tag", "burst"]);
    assert_eq!(reply["jobs"], serde_json::json!([]));

    // Jobs from before identities were recorded.
    set_identity(&state, &id, None);
    let (status, _) = state.json(&["status", &id]);
    assert_eq!(
        status["lost"],
        serde_json::json!({ "command": "unknown", "pids": [command] })
    );
    let (reply, code) = state.json(&["kill", "--tag", "burst"]);
    assert_eq!(code, 0);
    assert_eq!(reply["jobs"], serde_json::json!([]));
    assert_eq!(reply["lost"], serde_json::json!([id]));
    let (reply, _) = state.json(&["kill", &id]);
    assert_eq!(reply["signalled"], serde_json::json!([command]));
}

// ---- the size of a wait's report ----

#[test]
fn wait_reports_are_limited_in_bytes() {
    let state = State::new();
    let line = format!("out:{}", "x".repeat(1500));
    let id = state.run("wide", &[], &[line.as_str(); 30]);
    let tail_bytes = |reply: &Value| serde_json::to_string(&reply["tail"]).unwrap().len();

    let (reply, _) = state.json(&["wait", &id, "--tail", "30"]);
    assert!(tail_bytes(&reply) <= 16 << 10, "{}", tail_bytes(&reply));
    assert_eq!(reply["tail"].as_array().unwrap().len(), 10);
    assert_eq!(reply["tail_truncated"], true);

    let (reply, _) = state.json(&["wait", &id, "--tail", "all", "--max-bytes", "0"]);
    assert_eq!(reply["tail"].as_array().unwrap().len(), 30);
    assert_eq!(reply["tail_truncated"], false);
    // At least one line, however small the limit.
    let (reply, _) = state.json(&["wait", &id, "--max-bytes", "1"]);
    assert_eq!(reply["tail"].as_array().unwrap().len(), 1);

    // Many short lines are limited by their JSON form too.
    let id = state.run("short", &[], &["out:x"; 1000]);
    let (reply, _) = state.json(&["wait", &id, "--tail", "all"]);
    assert!(tail_bytes(&reply) <= 16 << 10, "{}", tail_bytes(&reply));
    assert_eq!(reply["tail_truncated"], true);

    // As text the same lines are short enough.
    let output = state
        .ow()
        .args(["wait", &id, "--tail", "all"])
        .output()
        .unwrap();
    assert_eq!(stdout(&output).lines().count(), 1001);
    assert_eq!(stderr(&output), "");
    let output = state
        .ow()
        .args(["wait", &id, "--tail", "all", "--max-bytes", "20"])
        .output()
        .unwrap();
    assert_eq!(stdout(&output).lines().count(), 11);
    assert!(stderr(&output).contains("earlier lines were left out"));
}

/// The way for a harness's shell tool to detach from a slow command instead of killing it.
#[test]
fn run_returns_all_output_or_detaches() {
    let state = State::new();
    let program = outwait_testbin::path();
    let program = program.to_str().unwrap();
    let detach = ["run", "--wait", "--tail", "all", "--timeout"];
    let (quick, code) = state.json(
        &[
            &detach[..],
            &["30s", "--", program, "out:1", "err:2", "exit:3"],
        ]
        .concat(),
    );
    assert_eq!((code, &quick["fired"]), (3, &"exit".into()));
    assert_eq!(quick["tail"].as_array().unwrap().len(), 2);
    assert_eq!(quick["tail_truncated"], false);

    let (slow, code) = state.json(
        &[
            &detach[..],
            &["500ms", "--", program, "out:1", "sleep:60000"],
        ]
        .concat(),
    );
    assert_eq!((code, &slow["fired"]), (124, &"timeout".into()));
    assert_eq!(slow["state"], "running");
    assert_eq!(slow["tail"][0]["text"], "1");
    let id = slow["id"].as_str().unwrap();
    assert_eq!(state.json(&["status", id]).0["state"], "running");
}

// ---- wait --pid, --file ----

/// Kills a process when the test ends.
struct Child(std::process::Child);

impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn testbin(steps: &[&str], out: Option<std::fs::File>) -> Child {
    let mut command = std::process::Command::new(outwait_testbin::path());
    command.args(steps);
    if let Some(out) = out {
        command.stdout(out);
    }
    Child(command.spawn().expect("starts"))
}

#[test]
fn wait_for_a_process_that_is_not_a_job() {
    let state = State::new();
    let child = testbin(&["sleep:300"], None);
    let pid = child.0.id().to_string();
    let (reply, code) = state.json(&["wait", "--timeout", "0", "--pid", &pid]);
    assert_eq!(code, 124, "{reply}");
    assert_eq!(reply["running"], serde_json::json!([child.0.id()]));
    // It ends as a zombie: this test hasn't waited for it.
    let (reply, code) = state.json(&["wait", "--timeout", "20s", "--pid", &pid]);
    assert_eq!((reply["fired"].as_str(), code), (Some("ended"), 0));
    assert_eq!(reply["running"], serde_json::json!([]));
    // Nothing to wait for, as when `pgrep` finds nothing.
    let output = state.ow().args(["wait", "--pid"]).output().unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        stdout(&output),
        "no process is left; the exit code can't be known\n"
    );
    // The shell that calls it, which `pgrep -f` finds too, can't end first.
    let me = std::process::id().to_string();
    let output = state.ow().args(["wait", "--pid", &me]).output().unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert!(stderr(&output).contains("didn't wait for pid"));
}

#[test]
fn wait_for_a_line_in_a_file() {
    let state = State::new();
    let path = state.path().join("x.log");
    let file = path.to_str().unwrap();
    let wait = |args: &[&str]| state.json(&[&["wait", "--file", file], args].concat());

    let (reply, code) = wait(&["--timeout", "0"]);
    assert_eq!((reply["fired"].as_str(), code), (Some("timeout"), 124));
    assert_eq!(reply["size"], Value::Null);

    let steps = [
        "sleep:200",
        "out:one",
        "sleep:200",
        "out:ready 2",
        "sleep:60000",
    ];
    let child = testbin(&steps, Some(std::fs::File::create(&path).unwrap()));
    let (reply, code) = wait(&["--timeout", "20s"]);
    assert_eq!((reply["fired"].as_str(), code), (Some("content"), 0));
    let (reply, code) = wait(&["--timeout", "20s", "--until", "^ready"]);
    assert_eq!((reply["fired"].as_str(), code), (Some("match"), 0));
    assert_eq!(
        reply["match"],
        serde_json::json!({"text": "ready 2", "partial": false, "cursor": 12})
    );
    assert_eq!(reply["tail"], serde_json::json!(["one", "ready 2"]));
    let (reply, code) = wait(&["--timeout", "20s", "--fail-on", "one", "--until", "ready"]);
    assert_eq!((reply["fired"].as_str(), code), (Some("fail_match"), 1));
    let (reply, code) = wait(&["--stall", "300ms", "--until", "ready", "--since", "12"]);
    assert_eq!((reply["fired"].as_str(), code), (Some("stall"), 124));

    // The process ends without the line.
    let pid = child.0.id().to_string();
    drop(child);
    let (reply, code) = wait(&["--until", "never", "--pid", &pid]);
    assert_eq!((reply["fired"].as_str(), code), (Some("ended"), 1));
    let output = state
        .ow()
        .args(["wait", "--file", file, "--until", "ready"])
        .output()
        .unwrap();
    assert_eq!(
        stdout(&output),
        format!("one\nready 2\nmatched `ready 2` in {file}\n")
    );
}

#[test]
fn wait_needs_a_job_or_something_else() {
    let state = State::new();
    for args in [
        &["wait"][..],
        &["wait", "build", "--pid", "1"],
        &["wait", "--pid", "1", "--until", "x"],
        &["wait", "--file", "/"],
    ] {
        state.ow().args(args).assert().code(125);
    }
}

// ---- suggest ----

#[test]
fn suggest_reports_and_exits_with_1() {
    let state = State::new();
    let (reply, code) = state.json(&["suggest", "cargo test 2>&1 | tail -20"]);
    assert_eq!(code, 1);
    let suggestion = &reply["suggestions"][0];
    assert_eq!(suggestion["code"], "filtered_command");
    assert!(suggestion["why"].as_str().unwrap().contains("exit code"));
    assert!(
        suggestion["use"]
            .as_str()
            .unwrap()
            .contains("-- cargo test`")
    );
    let (reply, code) = state.json(&["suggest", "--", "ls -l"]);
    assert_eq!(code, 0);
    assert_eq!(reply["suggestions"], serde_json::json!([]));

    let output = state
        .ow()
        .args(["suggest", "sleep 60; tail log"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout(&output).contains("\nInstead: "));
    state.ow().arg("suggest").assert().code(125);
}

/// The line runs in place of the original: the same output, a hint if it failed, and the exit code of the build.
#[test]
fn suggest_has_a_line_to_run() {
    let state = State::new();
    let script = state.path().join("build.sh");
    // More than a pipe holds, so that `head` stops before the end.
    std::fs::write(&script, "seq 50000; echo oops >&2; exit 3\n").unwrap();
    let line = format!("sh {} | head -2; echo $?", script.display());
    let (reply, _) = state.json(&["suggest", &line]);
    let line = reply["line"].as_str().expect("a line");
    let bin = state.ow().get_program().to_owned();
    let output = std::process::Command::new("sh")
        .args(["-c", &format!("ow() {{ \"$OW\" \"$@\"; }}; {line}")])
        .env("OW", bin)
        .env("OUTWAIT_DIR", state.path())
        .output()
        .unwrap();
    assert_eq!(stdout(&output), "1\n2\n3\n");
    // Its stderr, after a hint on how to read what `head` left out.
    let err = stderr(&output);
    let (hint, rest) = err.split_once('\n').unwrap();
    assert!(hint.starts_with("note: all output is kept"), "{err}");
    assert_eq!(rest, "oops\n");

    let (reply, _) = state.json(&["suggest", "if make | grep x; then echo; fi"]);
    assert_eq!(reply.get("line"), None);
}

#[test]
fn suggest_as_a_hook() {
    let state = State::new();
    let hook = |input: &str| {
        state
            .ow()
            .args(["suggest", "--hook"])
            .write_stdin(input)
            .output()
            .unwrap()
    };
    let refused = hook(
        r#"{"tool_name":"Bash","tool_input":{"command":"cargo test | tail; sleep 9; tail x.log"}}"#,
    );
    assert_eq!(refused.status.code(), Some(2));
    assert!(stderr(&refused).contains("ow run --wait"));
    assert!(!stderr(&refused).contains("sleeps"));
    assert_eq!(stdout(&refused), "");
    for fine in [
        // The suggested wait may end earlier.
        r#"{"tool_name":"Bash","tool_input":{"command":"until ! pgrep x; do sleep 5; done"}}"#,
        r#"{"tool_name":"Bash","tool_input":{"command":"ls"}}"#,
        // The agent goes on meanwhile.
        r#"{"tool_name":"Bash","tool_input":{"command":"until test -s x; do sleep 1; done","run_in_background":true}}"#,
        r#"{"tool_name":"Read","tool_input":{"file_path":"x"}}"#,
    ] {
        let output = hook(fine);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert_eq!(stderr(&output), "");
    }
    // Only 2 refuses a call, so a hook that breaks doesn't stop the agent.
    assert_eq!(hook("nonsense").status.code(), Some(125));
}

// ---- usage ----

#[test]
fn usage_adds_up_the_memory_of_all_processes() {
    let state = State::new();
    // Three processes with 40 MiB each at the same time, for long enough to be sampled also where a
    // sample starts `ps`.
    let id = state.run(
        "memory",
        &[],
        &[
            "bg:alloc:40,sleep:2000",
            "bg:alloc:40,sleep:2000",
            "alloc:40",
            "sleep:2000",
        ],
    );
    let (running, _) = state.json(&["status", &id]);
    assert_eq!(running["usage"], Value::Null);
    let (reply, code) = state.json(&["wait", &id]);
    assert_eq!(code, 0);
    let mib = reply["usage"]["peak_rss_bytes"].as_u64().unwrap() >> 20;
    assert!((120..200).contains(&mib), "{reply}");
    let output = state.ow().args(["status", &id]).output().unwrap();
    assert!(stdout(&output).contains(" peak memory, "), "{output:?}");
}

#[test]
fn usage_counts_the_cpu_time_of_children() {
    let state = State::new();
    let script = "sh -c 'i=0; while [ $i -lt 300000 ]; do i=$((i+1)); done'; true";
    let output = state
        .ow()
        .args(["run", "--wait", "--json", "--", "sh", "-c", script])
        .output()
        .unwrap();
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    let seconds = |field: &str| reply["usage"][field].as_f64().unwrap();
    assert!(seconds("user_s") + seconds("system_s") > 0.02, "{reply}");
}
