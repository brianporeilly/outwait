//! `outwait mcp`: a Model Context Protocol server on stdin and stdout, offering the commands as
//! [tools].
//!
//! Only what a local server with tools needs is implemented (ADR 0016): one JSON-RPC message per
//! line, in both generations of the protocol. In the [`MODERN`] one every request carries its
//! version in `_meta`; in the [`LEGACY`] ones the client opens with `initialize`. A request is
//! answered in the generation it came in, so nothing is remembered between requests.
//!
//! Each tool call runs on its own thread, because a wait can take minutes.

mod tools;

use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use clap::Args;
use serde_json::{Map, Value, json};

use crate::units::parse_duration;

/// Protocol versions with per-request metadata, newest first.
const MODERN: [&str; 1] = ["2026-07-28"];
/// Protocol versions that open with `initialize`, newest first.
const LEGACY: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const META_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const META_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
const META_SERVER: &str = "io.modelcontextprotocol/serverInfo";

/// How long a client may keep the version and the tool list, which only change with the binary and
/// its options.
const TTL_MS: u64 = 3_600_000;

/// How long calls still running when the client closes stdin get to finish.
const SHUTDOWN: Duration = Duration::from_secs(2);

/// How long a wait lasts by default: under the 60 seconds after which common clients give up on a
/// tool call.
const DEFAULT_WAIT: Duration = Duration::from_secs(50);

/// Serve these commands to an agent as MCP tools, on stdin and stdout.
#[derive(Debug, Args)]
pub(crate) struct McpArgs {
    /// How long a wait lasts when the call doesn't set `timeout_s` [default: 50s]. Keep it below the
    /// client's limit for a tool call.
    #[arg(long, value_name = "DURATION", value_parser = parse_wait)]
    wait_timeout: Option<Duration>,
}

fn parse_wait(text: &str) -> Result<Duration, String> {
    let wait = parse_duration(text)?;
    if wait > tools::MAX_DURATION {
        return Err("must be at most a year".to_owned());
    }
    Ok(wait)
}

/// What the client may tell the model about this server; `wait` is the default wait.
fn instructions(wait: Duration) -> String {
    format!(
        "\
Runs long commands (builds, test suites, servers, installs) in the background and keeps their \
output. Use `run` instead of a shell for anything that can take more than a minute. Jobs keep \
running when a call times out or this server stops. `wait` returns after {} seconds unless told \
otherwise: if `fired` is `timeout`, the job is still running, so call `wait` again. Read output in \
small pieces, and search it with `grep` instead of reading all of it.",
        wait.as_secs_f64()
    )
}

/// A JSON-RPC error.
#[derive(Debug)]
struct RpcError {
    code: i32,
    message: String,
    data: Option<Value>,
}

impl RpcError {
    const PARSE: i32 = -32700;
    const INVALID_REQUEST: i32 = -32600;
    const METHOD_NOT_FOUND: i32 = -32601;
    const INVALID_PARAMS: i32 = -32602;
    const INTERNAL: i32 = -32603;
    const UNSUPPORTED_VERSION: i32 = -32022;

    fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }
}

/// Which generation of the protocol a request belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Era {
    Modern,
    Legacy,
}

/// The calls in progress by request id, each with the flag that cancels it.
type Calls = Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>;

struct Server<W> {
    /// How long a wait lasts by default.
    wait: Duration,
    output: Arc<Mutex<W>>,
    calls: Calls,
    threads: Vec<JoinHandle<()>>,
}

/// Serves until the client closes stdin; returns the exit code.
pub(crate) fn serve(args: &McpArgs) -> u8 {
    let wait = args.wait_timeout.unwrap_or(DEFAULT_WAIT);
    match serve_on(io::stdin().lock(), io::stdout(), wait) {
        Ok(()) => crate::exit::SUCCESS,
        Err(error) => {
            let _ = writeln!(io::stderr(), "outwait mcp: cannot read stdin: {error}");
            crate::exit::FAILURE
        }
    }
}

fn serve_on(
    mut input: impl BufRead,
    output: impl Write + Send + 'static,
    wait: Duration,
) -> io::Result<()> {
    let mut server = Server {
        wait,
        output: Arc::new(Mutex::new(output)),
        calls: Calls::default(),
        threads: Vec::new(),
    };
    let mut line = Vec::new();
    while input.read_until(b'\n', &mut line)? > 0 {
        if !line.trim_ascii().is_empty() {
            match serde_json::from_slice(&line) {
                // Only 2025-03-26 has batches; answering one by one is allowed.
                Ok(Value::Array(messages)) => {
                    for message in messages {
                        server.receive(message);
                    }
                }
                Ok(message) => server.receive(message),
                Err(error) => {
                    let error = RpcError::new(RpcError::PARSE, format!("invalid JSON: {error}"));
                    reply(&server.output, None, Err(error));
                }
            }
        }
        line.clear();
    }
    server.shut_down();
    Ok(())
}

impl<W: Write + Send + 'static> Server<W> {
    fn receive(&mut self, message: Value) {
        let Value::Object(mut message) = message else {
            let error = RpcError::new(RpcError::INVALID_REQUEST, "a message must be an object");
            return reply(&self.output, None, Err(error));
        };
        let Some(Value::String(method)) = message.remove("method") else {
            // A response: this server sends no requests, so there is nothing it could answer.
            if message.contains_key("result") || message.contains_key("error") {
                return;
            }
            let error = RpcError::new(RpcError::INVALID_REQUEST, "`method` is missing");
            return reply(&self.output, message.remove("id"), Err(error));
        };
        let params = message.remove("params");
        let Some(id) = message.remove("id") else {
            if method == "notifications/cancelled" {
                self.cancel(params.as_ref());
            }
            return;
        };
        if !(id.is_string() || id.is_i64() || id.is_u64()) {
            let error = RpcError::new(
                RpcError::INVALID_REQUEST,
                "`id` must be a string or an integer",
            );
            return reply(&self.output, None, Err(error));
        }
        let params = match params {
            None => Map::new(),
            Some(Value::Object(params)) => params,
            Some(_) => {
                let error = RpcError::new(RpcError::INVALID_PARAMS, "`params` must be an object");
                return reply(&self.output, Some(id), Err(error));
            }
        };
        match era(&params) {
            Err(error) => reply(&self.output, Some(id), Err(error)),
            Ok(era) if method == "tools/call" => self.call(id, params, era),
            Ok(era) => reply(
                &self.output,
                Some(id),
                answer(&method, &params, era, self.wait),
            ),
        }
    }

    /// Runs a tool on its own thread, which sends the reply.
    fn call(&mut self, id: Value, mut params: Map<String, Value>, era: Era) {
        let tool = match params.get("name").and_then(Value::as_str) {
            Some(name) => tools::Tool::find(name).ok_or_else(|| format!("unknown tool: {name}")),
            None => Err("`name` is missing".to_owned()),
        };
        let arguments = match params.remove("arguments") {
            None | Some(Value::Null) => Ok(Map::new()),
            Some(Value::Object(arguments)) => Ok(arguments),
            Some(_) => Err("`arguments` must be an object".to_owned()),
        };
        let (tool, arguments) = match tool.and_then(|tool| Ok((tool, arguments?))) {
            Ok(call) => call,
            Err(message) => {
                let error = RpcError::new(RpcError::INVALID_PARAMS, message);
                return reply(&self.output, Some(id), Err(error));
            }
        };
        let key = id.to_string();
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut calls = lock(&self.calls);
            if calls.contains_key(&key) {
                drop(calls);
                let error = RpcError::new(RpcError::INVALID_REQUEST, "`id` is already in use");
                return reply(&self.output, Some(id), Err(error));
            }
            calls.insert(key.clone(), Arc::clone(&cancel));
        }
        let (output, calls) = (Arc::clone(&self.output), Arc::clone(&self.calls));
        let wait = self.wait;
        self.threads.retain(|thread| !thread.is_finished());
        self.threads.push(thread::spawn(move || {
            let result =
                panic::catch_unwind(AssertUnwindSafe(|| tool.call(arguments, wait, &cancel)));
            lock(&calls).remove(&key);
            // A cancelled request gets no response.
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let result = match result {
                Ok(result) => Ok(finish(result, era, None)),
                Err(_) => Err(RpcError::new(RpcError::INTERNAL, "the tool crashed")),
            };
            reply(&output, Some(id), result);
        }));
    }

    fn cancel(&self, params: Option<&Value>) {
        let Some(id) = params.and_then(|params| params.get("requestId")) else {
            return;
        };
        if let Some(cancel) = lock(&self.calls).get(&id.to_string()) {
            cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Ends the waits, and lets calls that start or stop a job finish.
    fn shut_down(self) {
        for cancel in lock(&self.calls).values() {
            cancel.store(true, Ordering::Relaxed);
        }
        let deadline = Instant::now() + SHUTDOWN;
        while self.threads.iter().any(|thread| !thread.is_finished()) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
    }
}

/// The request's generation, from its metadata.
fn era(params: &Map<String, Value>) -> Result<Era, RpcError> {
    let meta = params.get("_meta");
    let field = |name| meta.and_then(|meta| meta.get(name));
    let (version, capabilities) = (field(META_VERSION), field(META_CAPABILITIES));
    if version.is_none() && capabilities.is_none() {
        return Ok(Era::Legacy);
    }
    let missing = |name| {
        RpcError::new(
            RpcError::INVALID_PARAMS,
            format!("`_meta` needs a valid `{name}`"),
        )
    };
    let version = version
        .and_then(Value::as_str)
        .ok_or_else(|| missing(META_VERSION))?;
    if !MODERN.contains(&version) {
        return Err(RpcError {
            data: Some(json!({ "supported": MODERN, "requested": version })),
            ..RpcError::new(
                RpcError::UNSUPPORTED_VERSION,
                "unsupported protocol version",
            )
        });
    }
    if !capabilities.is_some_and(Value::is_object) {
        return Err(missing(META_CAPABILITIES));
    }
    Ok(Era::Modern)
}

/// Answers every method except `tools/call`. `wait` is the default wait.
fn answer(
    method: &str,
    params: &Map<String, Value>,
    era: Era,
    wait: Duration,
) -> Result<Value, RpcError> {
    let capabilities = json!({ "tools": {} });
    match (method, era) {
        ("server/discover", Era::Modern) => Ok(finish(
            json!({
                "supportedVersions": MODERN,
                "capabilities": capabilities,
                "instructions": instructions(wait),
            }),
            era,
            Some(TTL_MS),
        )),
        ("initialize", Era::Legacy) => {
            let requested = params.get("protocolVersion").and_then(Value::as_str);
            let version = LEGACY
                .into_iter()
                .find(|version| Some(*version) == requested)
                .unwrap_or(LEGACY[0]);
            Ok(json!({
                "protocolVersion": version,
                "capabilities": capabilities,
                "serverInfo": server_info(),
                "instructions": instructions(wait),
            }))
        }
        ("ping", Era::Legacy) => Ok(json!({})),
        ("tools/list", _) => Ok(finish(
            json!({ "tools": tools::definitions(wait) }),
            era,
            Some(TTL_MS),
        )),
        _ => Err(RpcError::new(
            RpcError::METHOD_NOT_FOUND,
            format!("method not found: {method}"),
        )),
    }
}

/// Adds the fields that every result has in the modern generation.
fn finish(mut result: Value, era: Era, ttl_ms: Option<u64>) -> Value {
    if era == Era::Modern {
        result["resultType"] = "complete".into();
        result["_meta"] = json!({ META_SERVER: server_info() });
        if let Some(ttl_ms) = ttl_ms {
            result["ttlMs"] = ttl_ms.into();
            result["cacheScope"] = "public".into();
        }
    }
    result
}

fn server_info() -> Value {
    json!({ "name": "outwait", "version": env!("CARGO_PKG_VERSION") })
}

/// Sends one response. If the client is gone, the closed stdin ends the server.
fn reply(output: &Mutex<impl Write>, id: Option<Value>, result: Result<Value, RpcError>) {
    let mut message = json!({ "jsonrpc": "2.0" });
    if let Some(id) = id {
        message["id"] = id;
    }
    match result {
        Ok(result) => message["result"] = result,
        Err(error) => {
            message["error"] = json!({ "code": error.code, "message": error.message });
            if let Some(data) = error.data {
                message["error"]["data"] = data;
            }
        }
    }
    let mut line = message.to_string();
    line.push('\n');
    let mut output = lock(output);
    if let Err(error) = output
        .write_all(line.as_bytes())
        .and_then(|()| output.flush())
    {
        tracing::debug!(%error, "cannot write a response");
    }
}

/// Locks even if another thread panicked while holding the lock: the data stays usable.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sends `messages`, one per line, and returns the responses.
    fn exchange(messages: &[&str]) -> Vec<Value> {
        #[derive(Clone, Default)]
        struct Shared(Arc<Mutex<Vec<u8>>>);
        impl Write for Shared {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                lock(&self.0).write(bytes)
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let output = Shared::default();
        serve_on(messages.join("\n").as_bytes(), output.clone(), DEFAULT_WAIT).unwrap();
        let bytes = lock(&output.0).clone();
        String::from_utf8(bytes)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn modern(id: u32, method: &str) -> String {
        json!({
            "jsonrpc": "2.0", "id": id, "method": method,
            "params": { "_meta": { META_VERSION: MODERN[0], META_CAPABILITIES: {} } },
        })
        .to_string()
    }

    #[test]
    fn modern_requests_need_no_handshake() {
        let replies = exchange(&[
            &modern(1, "server/discover"),
            &modern(2, "tools/list"),
            &modern(3, "ping"),
        ]);
        let discovered = &replies[0]["result"];
        assert_eq!(discovered["supportedVersions"], json!(MODERN));
        assert_eq!(discovered["resultType"], "complete");
        assert_eq!(discovered["cacheScope"], "public");
        assert_eq!(discovered["_meta"][META_SERVER]["name"], "outwait");
        assert_eq!(replies[1]["result"]["tools"][0]["name"], "run");
        assert_eq!(replies[1]["result"]["ttlMs"], TTL_MS);
        // `ping` was removed in this generation.
        assert_eq!(replies[2]["error"]["code"], RpcError::METHOD_NOT_FOUND);
    }

    #[test]
    fn legacy_clients_get_the_version_they_ask_for() {
        let initialize = |version: &str| {
            let message = json!({
                "jsonrpc": "2.0", "id": "a", "method": "initialize",
                "params": { "protocolVersion": version, "capabilities": {} },
            });
            exchange(&[&message.to_string()])[0]["result"].clone()
        };
        for version in LEGACY {
            assert_eq!(initialize(version)["protocolVersion"], version);
        }
        assert_eq!(initialize("1999-01-01")["protocolVersion"], LEGACY[0]);
        let result = initialize(LEGACY[0]);
        assert_eq!(result["serverInfo"]["name"], "outwait");
        assert_eq!(result.get("resultType"), None);

        let replies = exchange(&[
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"[{"jsonrpc":"2.0","id":1,"method":"ping"},{"jsonrpc":"2.0","id":2,"method":"tools/list"}]"#,
        ]);
        assert_eq!(replies.len(), 2);
        assert_eq!(replies[0]["result"], json!({}));
        assert_eq!(replies[1]["result"].get("ttlMs"), None);
    }

    #[test]
    fn unusable_messages_get_errors() {
        let code = |message: &str| exchange(&[message])[0]["error"]["code"].clone();
        assert_eq!(code("{"), RpcError::PARSE);
        assert_eq!(code("1"), RpcError::INVALID_REQUEST);
        assert_eq!(code(r#"{"id":1}"#), RpcError::INVALID_REQUEST);
        assert_eq!(
            code(r#"{"id":null,"method":"ping"}"#),
            RpcError::INVALID_REQUEST
        );
        assert_eq!(
            code(r#"{"id":1,"method":"ping","params":[]}"#),
            RpcError::INVALID_PARAMS
        );
        // Not a modern request, so the client goes on to `initialize`.
        assert_eq!(
            code(r#"{"id":1,"method":"server/discover"}"#),
            RpcError::METHOD_NOT_FOUND
        );
        for params in [
            "{}",
            r#"{"name":"format_disk"}"#,
            r#"{"name":"run","arguments":1}"#,
        ] {
            let message = format!(r#"{{"id":1,"method":"tools/call","params":{params}}}"#);
            assert_eq!(code(&message), RpcError::INVALID_PARAMS, "{params}");
        }
        // Blank lines, responses and unknown notifications are ignored.
        assert_eq!(
            exchange(&["", r#"{"id":1,"result":{}}"#, r#"{"method":"x"}"#]),
            Vec::<Value>::new()
        );
    }

    #[test]
    fn modern_metadata_is_checked() {
        let error = |meta: Value| {
            let message = json!({ "id": 1, "method": "tools/list", "params": { "_meta": meta } });
            exchange(&[&message.to_string()])[0]["error"].clone()
        };
        let unsupported = error(json!({ META_VERSION: "2099-01-01", META_CAPABILITIES: {} }));
        assert_eq!(unsupported["code"], RpcError::UNSUPPORTED_VERSION);
        assert_eq!(
            unsupported["data"],
            json!({ "supported": MODERN, "requested": "2099-01-01" })
        );
        assert_eq!(
            error(json!({ META_VERSION: MODERN[0] }))["code"],
            RpcError::INVALID_PARAMS
        );
        assert_eq!(
            error(json!({ META_CAPABILITIES: {} }))["code"],
            RpcError::INVALID_PARAMS
        );
    }
}
