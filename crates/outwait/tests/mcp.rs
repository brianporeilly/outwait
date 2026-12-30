//! `ow mcp` over real pipes, as a client starts it ([MCP server](../../../docs/reference/mcp.md)).

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use outwait_core::job::{self, JobDir, KillOptions, Signal};
use serde_json::{Value, json};

/// Longest wait for a response; failing tests only.
const PATIENCE: Duration = Duration::from_secs(20);

/// A running server with its own state directory; its jobs are killed when the test ends.
struct Client {
    state: tempfile::TempDir,
    server: Child,
    stdin: Option<ChildStdin>,
    responses: Receiver<Value>,
    next_id: u64,
}

impl Client {
    fn new() -> Self {
        Self::with_options(&[])
    }

    fn with_options(options: &[&str]) -> Self {
        let state = tempfile::tempdir().expect("creates a temp dir");
        let mut server = Command::new(env!("CARGO_BIN_EXE_ow"))
            .arg("mcp")
            .args(options)
            .env("OUTWAIT_DIR", state.path())
            .env("OUTWAIT_TAGS", "session")
            .current_dir(state.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("the server starts");
        let stdout = server.stdout.take().expect("piped");
        let (sender, responses) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let line = line.expect("reads a line");
                let message = serde_json::from_str(&line).expect("every line is JSON");
                if sender.send(message).is_err() {
                    break;
                }
            }
        });
        Self {
            stdin: server.stdin.take(),
            state,
            server,
            responses,
            next_id: 0,
        }
    }

    fn send(&mut self, message: &Value) {
        let stdin = self.stdin.as_mut().expect("still open");
        writeln!(stdin, "{message}").expect("the server reads");
    }

    /// Sends a `tools/call` and returns its request id.
    fn start_call(&mut self, tool: &str, arguments: &Value) -> u64 {
        self.next_id += 1;
        self.send(&json!({
            "jsonrpc": "2.0", "id": self.next_id, "method": "tools/call",
            "params": { "name": tool, "arguments": arguments },
        }));
        self.next_id
    }

    fn response(&self) -> Value {
        self.responses
            .recv_timeout(PATIENCE)
            .expect("the server responds")
    }

    /// Calls a tool; returns its reply and whether it is an error.
    fn call(&mut self, tool: &str, arguments: &Value) -> (Value, bool) {
        let id = self.start_call(tool, arguments);
        let response = self.response();
        assert_eq!(response["id"], id, "{response}");
        let result = &response["result"];
        let reply = result["structuredContent"].clone();
        let text = result["content"][0]["text"].as_str().expect("has text");
        let text: Value = serde_json::from_str(text).expect("the text is JSON");
        assert_eq!(text, reply);
        (reply, result["isError"] == true)
    }

    fn ok(&mut self, tool: &str, arguments: &Value) -> Value {
        let (reply, is_error) = self.call(tool, arguments);
        assert!(!is_error, "{reply}");
        reply
    }

    fn error(&mut self, tool: &str, arguments: &Value) -> (String, String) {
        let (reply, is_error) = self.call(tool, arguments);
        assert!(is_error, "{reply}");
        let field = |name: &str| reply["error"][name].as_str().expect("text").to_owned();
        (field("code"), field("message"))
    }

    fn job(&self, id: &str) -> JobDir {
        job::find(self.state.path(), id).expect("the job exists")
    }

    /// Closes stdin and returns how long the server took to exit.
    fn close(&mut self) -> Duration {
        drop(self.stdin.take());
        let start = Instant::now();
        while self.server.try_wait().expect("can wait").is_none() {
            assert!(start.elapsed() < PATIENCE, "the server doesn't exit");
            std::thread::sleep(Duration::from_millis(5));
        }
        start.elapsed()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
        let Ok(entries) = std::fs::read_dir(self.state.path().join("jobs")) else {
            return;
        };
        for entry in entries.flatten() {
            let dir = JobDir::new(entry.path());
            let _ = job::kill(&dir, &KillOptions::new(Signal::Kill, Duration::ZERO));
        }
    }
}

/// The fixture with these steps, as `run`'s `command`.
fn command(steps: &[&str]) -> Value {
    let program = outwait_testbin::path();
    let mut argv = vec![program.to_str().expect("UTF-8")];
    argv.extend(steps);
    json!(argv)
}

#[test]
fn tool_definitions() {
    let mut client = Client::new();
    client.send(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }));
    let tools = client.response()["result"]["tools"].clone();
    insta::assert_snapshot!(serde_json::to_string_pretty(&tools).unwrap());
}

#[test]
fn a_job_from_start_to_finish() {
    let mut client = Client::new();
    let steps = ["out:building", "err:FAILED a", "out:done", "exit:3"];
    let started = client.ok(
        "run",
        &json!({ "command": command(&steps), "name": "build", "tags": ["t"] }),
    );
    assert_eq!(started["id"], "build-1");
    assert_eq!(started["state"], "running");

    // The command's failure is a result, not an error of the tool.
    let report = client.ok("wait", &json!({ "id": "build" }));
    assert_eq!(report["fired"], "exit");
    assert_eq!(report["exit_code"], 3);
    assert_eq!(report["timeout_s"], 50.0);
    assert_eq!(report["tail"].as_array().unwrap().len(), 3);

    // The hint names the tool, not the command.
    let short = client.ok("wait", &json!({ "id": "build", "tail": 1 }));
    let hint = short["hint"].as_str().unwrap();
    assert!(hint.contains("call `read` with `grep`"), "{hint}");
    assert!(!hint.contains("ow read"), "{hint}");

    let page = client.ok(
        "read",
        &json!({ "id": "build", "stream": "out", "head": 1 }),
    );
    assert_eq!(page["lines"][0]["text"], "building");
    let found = client.ok("read", &json!({ "id": "build", "grep": "FAILED" }));
    assert_eq!(found["matches"], 1);
    assert_eq!(found["lines"][0]["stream"], "err");

    assert_eq!(
        client.ok("status", &json!({ "id": "build" }))["exit_code"],
        3
    );
    let here = client.ok("list", &json!({ "states": ["exited"], "name": "build" }));
    assert_eq!(here["jobs"][0]["id"], "build-1");
    // The server's own tags are added.
    assert_eq!(here["jobs"][0]["tags"], json!(["session", "t"]));
    let tagged = client.ok("list", &json!({ "tag": "t" }));
    assert_eq!(tagged["jobs"].as_array().unwrap().len(), 1);
    let elsewhere = client.ok("list", &json!({ "below": "/nowhere" }));
    assert_eq!(elsewhere["jobs"], json!([]));
}

#[test]
fn run_waits_when_asked() {
    let mut client = Client::new();
    let ready = client.ok(
        "run",
        &json!({
            "command": command(&["env:GREETING", "sleep:60000"]),
            "env": { "GREETING": "ready" },
            "cwd": "/",
            "until": "^ready",
            "tail": 1,
        }),
    );
    assert_eq!(ready["fired"], "match");
    assert_eq!(ready["cwd"], "/");
    assert_eq!(ready["match"]["text"], "ready");

    let quiet = client.ok(
        "wait",
        &json!({ "id": ready["id"], "since": ready["match"]["cursor"], "timeout_s": 0.1 }),
    );
    assert_eq!(quiet["fired"], "timeout");
    let hint = quiet["hint"].as_str().unwrap();
    assert!(hint.contains("call `wait` to wait again"), "{hint}");
    let stopped = client.ok("kill", &json!({ "id": ready["id"], "signal": "KILL" }));
    assert_eq!(stopped["signal"], "KILL");
    assert_eq!(stopped["remaining"], json!([]));

    // As with the CLI, a command that can't start is reported by the wait...
    let missing = json!(["/no/such/program"]);
    let report = client.ok("run", &json!({ "command": missing, "wait": true }));
    assert_eq!(report["error"]["code"], "spawn_failed");
    // ...and is an error without one.
    let limited = ["timeout", "5", "make"];
    let (code, message) = client.error("run", &json!({ "command": limited }));
    assert_eq!(code, "time_limit");
    assert!(message.contains("the command `make` instead"), "{message}");

    let (code, _) = client.error("run", &json!({ "command": missing }));
    assert_eq!(code, "spawn_failed");
}

#[test]
fn mistakes_are_explained_and_start_nothing() {
    let mut client = Client::new();
    let run = command(&["out:x"]);
    let cases = [
        ("run", json!({}), "missing field `command`"),
        ("run", json!({ "command": "ls -l" }), "invalid type: string"),
        ("run", json!({ "command": [] }), "`command` is empty"),
        ("run", json!({ "command": run, "cwd": "src" }), "absolute"),
        (
            "run",
            json!({ "command": run, "env": { "A=B": "" } }),
            "`env`",
        ),
        ("run", json!({ "command": run, "until": "(" }), "`until`"),
        ("run", json!({ "command": run, "tail": 3 }), "need `wait`"),
        ("run", json!({ "command": run, "reap_s": -1 }), "`reap_s`"),
        (
            "run",
            json!({ "command": run, "wait": true, "timeout_s": 1e18 }),
            "`timeout_s`",
        ),
        (
            "run",
            json!({ "command": run, "shell": true }),
            "unknown field `shell`",
        ),
        (
            "read",
            json!({ "id": "x", "head": 1, "tail": 1 }),
            "not both",
        ),
        ("read", json!({ "id": "x", "context": 1 }), "needs `grep`"),
        (
            "kill",
            json!({ "id": "x", "signal": "USR1" }),
            "unknown signal",
        ),
    ];
    for (tool, arguments, expected) in cases {
        let (code, message) = client.error(tool, &arguments);
        assert_eq!(code, "invalid_arguments", "{arguments}");
        assert!(message.contains(expected), "{arguments}: {message}");
    }
    assert_eq!(client.ok("list", &json!({}))["jobs"], json!([]));
    let (code, _) = client.error("status", &json!({ "id": "nothing" }));
    assert_eq!(code, "job_not_found");
}

/// A wait holds up neither other calls nor its own cancellation, and cancelling it leaves the job
/// alone.
#[test]
fn waits_run_side_by_side_and_can_be_cancelled() {
    let mut client = Client::new();
    let job = client.ok("run", &json!({ "command": command(&["sleep:60000"]) }))["id"].clone();
    let waiting = client.start_call("wait", &json!({ "id": job }));
    let status = client.ok("status", &json!({ "id": job }));
    assert_eq!(status["state"], "running");

    client.send(&json!({
        "jsonrpc": "2.0", "method": "notifications/cancelled",
        "params": { "requestId": waiting },
    }));
    // The id is free again once the wait has ended; until then using it is an error.
    let deadline = Instant::now() + PATIENCE;
    loop {
        client.send(&json!({
            "jsonrpc": "2.0", "id": waiting, "method": "tools/call",
            "params": { "name": "status", "arguments": { "id": job } },
        }));
        let response = client.response();
        assert_eq!(response["id"], waiting);
        if response.get("error").is_none() {
            let status = &response["result"]["structuredContent"];
            assert_eq!(status["state"], "running");
            assert_eq!(status.get("fired"), None, "the cancelled wait responded");
            break;
        }
        assert!(Instant::now() < deadline, "the wait wasn't cancelled");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_server_exits_when_stdin_closes_and_its_jobs_go_on() {
    let mut client = Client::new();
    let job = client.ok("run", &json!({ "command": command(&["sleep:60000"]) }));
    let id = job["id"].as_str().unwrap();
    client.start_call("wait", &json!({ "id": id }));
    let took = client.close();
    assert!(took < Duration::from_secs(3), "took {took:?}");
    assert!(client.server.wait().unwrap().success());
    // Its stdout closes too: no job holds on to it.
    while client.responses.recv_timeout(PATIENCE).is_ok() {}
    assert_eq!(
        client.responses.recv_timeout(Duration::ZERO),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
    );
    let state = client.job(id).state().unwrap();
    assert!(matches!(state, job::JobState::Running), "{state:?}");
}

/// Finished jobs leave no zombie supervisors behind in the long-lived server.
#[test]
#[cfg(target_os = "linux")]
fn supervisors_are_reaped() {
    let mut client = Client::new();
    for _ in 0..3 {
        client.ok(
            "run",
            &json!({ "command": command(&["out:x"]), "wait": true }),
        );
    }
    let server = client.server.id();
    let children = Path::new("/proc").join(format!("{server}/task"));
    let deadline = Instant::now() + PATIENCE;
    loop {
        let left: String = std::fs::read_dir(&children)
            .unwrap()
            .flatten()
            .filter_map(|task| std::fs::read_to_string(task.path().join("children")).ok())
            .collect();
        if left.trim().is_empty() {
            break;
        }
        assert!(Instant::now() < deadline, "children left: {left}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_default_wait_can_be_set() {
    let mut client = Client::with_options(&["--wait-timeout", "300ms"]);
    client.send(&json!({ "jsonrpc": "2.0", "id": "tools", "method": "tools/list" }));
    let tools = client.response().to_string();
    assert!(tools.contains("Default 0.3."), "{tools}");
    // Well under the 50 seconds of the usual default, and under this test's patience.
    client.start_call(
        "run",
        &json!({ "command": ["sleep", "60"], "name": "slow", "wait": true }),
    );
    let reply = client.response();
    assert_eq!(reply["result"]["structuredContent"]["fired"], "timeout");
    // A call's own `timeout_s` wins.
    let start = Instant::now();
    client.start_call("wait", &json!({ "id": "slow", "timeout_s": 1.5 }));
    let reply = client.response();
    assert_eq!(reply["result"]["structuredContent"]["fired"], "timeout");
    assert!(start.elapsed() >= Duration::from_millis(1400));
}
