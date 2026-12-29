//! The tools: what they are called with, and their replies, which are the CLI's `--json` objects.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use outwait_core::job::{IoMode, JobDir, JobSpec, Signal, files};
use outwait_core::search::{self, Query};
use outwait_core::view::{self, Range, Streams};
use outwait_core::wait::Conditions;
use regex::Regex;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::Failure;
use crate::cmd::ls::{Filter, StateArg};
use crate::cmd::read::{GrepReply, StreamArg};
use crate::cmd::wait::{DEFAULT_MAX_BYTES, DEFAULT_TAIL, error_lines, wait_report};
use crate::cmd::{find, kill, ls, read, run};
use crate::display::Render;
use crate::report::{Report, TailLimit, now_unix_ms};

/// Longest duration accepted; far longer ones overflow the clock.
pub(super) const MAX_DURATION: Duration = Duration::from_hours(365 * 24);
/// Jobs `list` returns by default.
const DEFAULT_LIMIT: usize = 20;
/// How long `kill` waits before `SIGKILL` by default.
const DEFAULT_GRACE_S: f64 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tool {
    Run,
    Wait,
    Read,
    Status,
    List,
    Kill,
}

/// The tools with their names, in the order they are listed.
const TOOLS: [(&str, Tool); 6] = [
    ("run", Tool::Run),
    ("wait", Tool::Wait),
    ("read", Tool::Read),
    ("status", Tool::Status),
    ("list", Tool::List),
    ("kill", Tool::Kill),
];

impl Tool {
    pub(super) fn find(name: &str) -> Option<Self> {
        TOOLS
            .into_iter()
            .find_map(|(known, tool)| (known == name).then_some(tool))
    }

    /// Runs the tool and returns the `tools/call` result. A wait lasts `timeout` unless the arguments
    /// say otherwise; setting `cancel` ends it.
    pub(super) fn call(
        self,
        arguments: Map<String, Value>,
        timeout: Duration,
        cancel: &Arc<AtomicBool>,
    ) -> Value {
        let result = match self {
            Self::Run => parse(arguments).and_then(|input| run(input, timeout, cancel)),
            Self::Wait => parse(arguments).and_then(|input| wait(&input, timeout, cancel)),
            Self::Read => parse(arguments).and_then(|input| read(&input)),
            Self::Status => parse(arguments).and_then(|input| status(&input)),
            Self::List => parse(arguments).and_then(list),
            Self::Kill => parse(arguments).and_then(|input| kill(&input)),
        };
        result.unwrap_or_else(|failure| match reply(&failure.into_reply()) {
            Ok(mut result) => {
                result["isError"] = true.into();
                result
            }
            Err(failure) => json!({
                "content": [{ "type": "text", "text": failure.message }],
                "isError": true,
            }),
        })
    }
}

fn parse<T: DeserializeOwned>(arguments: Map<String, Value>) -> Result<T, Failure> {
    serde_json::from_value(Value::Object(arguments))
        .map_err(|error| Failure::invalid_arguments(error.to_string()))
}

/// A result with the reply as structured content, and as text for clients that only read that.
fn reply(reply: &impl Serialize) -> Result<Value, Failure> {
    Ok(json!({
        "content": [{ "type": "text", "text": serde_json::to_string(reply)? }],
        "structuredContent": reply,
        "isError": false,
    }))
}

fn regex(name: &str, pattern: Option<&str>) -> Result<Option<Regex>, Failure> {
    pattern
        .map(Regex::new)
        .transpose()
        .map_err(|error| Failure::invalid_arguments(format!("`{name}`: {error}")))
}

fn seconds(name: &str, value: f64) -> Result<Duration, Failure> {
    Duration::try_from_secs_f64(value)
        .ok()
        .filter(|duration| *duration <= MAX_DURATION)
        .ok_or_else(|| {
            Failure::invalid_arguments(format!("`{name}` must be between 0 seconds and a year"))
        })
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RunInput {
    command: Vec<String>,
    name: Option<String>,
    #[serde(default)]
    tags: BTreeSet<String>,
    cwd: Option<PathBuf>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    io: Option<IoMode>,
    reap_s: Option<f64>,
    #[serde(default)]
    wait: bool,
    until: Option<String>,
    fail_on: Option<String>,
    stall_s: Option<f64>,
    timeout_s: Option<f64>,
    tail: Option<usize>,
    errors: Option<usize>,
    max_bytes: Option<usize>,
}

fn run(input: RunInput, timeout: Duration, cancel: &Arc<AtomicBool>) -> Result<Value, Failure> {
    if input.command.is_empty() {
        return Err(Failure::invalid_arguments("`command` is empty"));
    }
    let cwd = match input.cwd {
        // The model can't see where this server runs, so a relative path would be a guess.
        Some(cwd) if !cwd.is_absolute() => {
            return Err(Failure::invalid_arguments("`cwd` must be an absolute path"));
        }
        Some(cwd) => cwd,
        None => std::env::current_dir()?,
    };
    if let Some(name) = input
        .env
        .keys()
        .find(|name| name.is_empty() || name.contains(['=', '\0']))
    {
        return Err(Failure::invalid_arguments(format!(
            "`env`: {name:?} can't be the name of a variable"
        )));
    }
    let wait_options = WaitInput {
        until: input.until,
        fail_on: input.fail_on,
        stall_s: input.stall_s,
        timeout_s: input.timeout_s,
        tail: input.tail,
        errors: input.errors,
        max_bytes: input.max_bytes,
        ..WaitInput::default()
    };
    let waits = input.wait
        || wait_options.until.is_some()
        || wait_options.fail_on.is_some()
        || wait_options.stall_s.is_some();
    let needs_wait = wait_options.timeout_s.is_some()
        || wait_options.tail.is_some()
        || wait_options.errors.is_some()
        || wait_options.max_bytes.is_some();
    if needs_wait && !waits {
        return Err(Failure::invalid_arguments(
            "`timeout_s`, `tail`, `errors` and `max_bytes` need `wait`, `until`, `fail_on` or `stall_s`",
        ));
    }
    // Before the job starts, so a mistake in them doesn't leave one running.
    let conditions = wait_options.conditions(timeout, cancel)?;

    let argv: Vec<OsString> = input.command.into_iter().map(Into::into).collect();
    let mut spec = JobSpec::new(argv, cwd);
    spec.name = input.name;
    spec.tags = input.tags;
    spec.env = input
        .env
        .into_iter()
        .map(|(name, value)| (name.into(), value.into()))
        .collect();
    spec.io = input.io.unwrap_or_default();
    spec.reap = input
        .reap_s
        .map(|value| seconds("reap_s", value))
        .transpose()?;
    match run::start(spec, waits)? {
        (_, Some(started)) if !waits => reply(&started),
        (dir, _) => wait_on(&dir, &conditions, wait_options.tail_limit()),
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct WaitInput {
    id: String,
    until: Option<String>,
    fail_on: Option<String>,
    stall_s: Option<f64>,
    timeout_s: Option<f64>,
    #[serde(default)]
    since: u64,
    tail: Option<usize>,
    errors: Option<usize>,
    max_bytes: Option<usize>,
}

impl WaitInput {
    fn tail_limit(&self) -> TailLimit {
        let lines = self.tail.unwrap_or(DEFAULT_TAIL);
        TailLimit {
            lines,
            errors: error_lines(self.errors, lines),
            max_bytes: self.max_bytes.unwrap_or(DEFAULT_MAX_BYTES),
            json: true,
        }
    }

    fn conditions(
        &self,
        timeout: Duration,
        cancel: &Arc<AtomicBool>,
    ) -> Result<Conditions, Failure> {
        Ok(Conditions {
            until: regex("until", self.until.as_deref())?,
            fail_on: regex("fail_on", self.fail_on.as_deref())?,
            stall: self
                .stall_s
                .map(|value| seconds("stall_s", value))
                .transpose()?,
            timeout: Some(
                self.timeout_s
                    .map_or(Ok(timeout), |value| seconds("timeout_s", value))?,
            ),
            since: self.since,
            cancel: Some(Arc::clone(cancel)),
        })
    }
}

fn wait(input: &WaitInput, timeout: Duration, cancel: &Arc<AtomicBool>) -> Result<Value, Failure> {
    let conditions = input.conditions(timeout, cancel)?;
    wait_on(&find(&input.id)?, &conditions, input.tail_limit())
}

fn wait_on(dir: &JobDir, conditions: &Conditions, tail: TailLimit) -> Result<Value, Failure> {
    let (_, mut report) = wait_report(dir, conditions, tail)?;
    report.hint_for_tools();
    reply(&report)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadInput {
    id: String,
    grep: Option<String>,
    context: Option<usize>,
    head: Option<usize>,
    tail: Option<usize>,
    stream: Option<StreamArg>,
    #[serde(default)]
    since: u64,
    max_bytes: Option<usize>,
}

fn read(input: &ReadInput) -> Result<Value, Failure> {
    let range = match (input.head, input.tail) {
        (Some(_), Some(_)) => {
            return Err(Failure::invalid_arguments("use `head` or `tail`, not both"));
        }
        (Some(n), None) => Range::Head(n),
        (None, Some(n)) => Range::Tail(n),
        (None, None) => Range::All,
    };
    let grep = regex("grep", input.grep.as_deref())?;
    if grep.is_none() && input.context.is_some() {
        return Err(Failure::invalid_arguments("`context` needs `grep`"));
    }
    let streams = input.stream.map_or(Streams::Both, StreamArg::streams);
    let max_bytes = input.max_bytes.unwrap_or(DEFAULT_MAX_BYTES);
    let dir = find(&input.id)?;
    let (id, log) = (dir.meta()?.id, dir.file(files::LOG));
    let Some(pattern) = grep else {
        let page = view::read(&log, input.since, range, streams, max_bytes)?;
        return reply(&read::Reply::new(id, &page, &Render::JSON));
    };
    let mut query = Query::new(pattern);
    query.before = input.context.unwrap_or(0);
    query.after = query.before;
    query.range = range;
    query.streams = streams;
    query.max_bytes = max_bytes;
    let found = search::search(&log, input.since, &query)?;
    reply(&GrepReply::new(id, &found, &Render::JSON))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StatusInput {
    id: String,
}

fn status(input: &StatusInput) -> Result<Value, Failure> {
    reply(&Report::build(&find(&input.id)?, None, None)?)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ListInput {
    below: Option<PathBuf>,
    name: Option<String>,
    tag: Option<String>,
    #[serde(default)]
    states: Vec<StateArg>,
    limit: Option<usize>,
}

fn list(input: ListInput) -> Result<Value, Failure> {
    let filter = Filter {
        below: input.below,
        name: input.name,
        tag: input.tag,
        states: input.states,
        limit: input.limit.unwrap_or(DEFAULT_LIMIT),
    };
    reply(&ls::list(&filter, now_unix_ms())?)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct KillInput {
    id: String,
    signal: Option<String>,
    grace_s: Option<f64>,
}

fn kill(input: &KillInput) -> Result<Value, Failure> {
    let signal = match &input.signal {
        Some(name) => name.parse().map_err(Failure::invalid_arguments)?,
        None => Signal::Term,
    };
    let grace = seconds("grace_s", input.grace_s.unwrap_or(DEFAULT_GRACE_S))?;
    reply(&kill::stop(&find(&input.id)?, signal, grace)?)
}

/// The tools for `tools/list`; a wait lasts `timeout` by default.
pub(super) fn definitions(timeout: Duration) -> Vec<Value> {
    TOOLS
        .into_iter()
        .map(|(name, tool)| {
            let (description, properties, required) = tool.describe(timeout);
            json!({
                "name": name,
                "description": description,
                "inputSchema": {
                    "type": "object",
                    "properties": properties,
                    "required": required,
                    "additionalProperties": false,
                },
                "annotations": match tool {
                    Tool::Run => json!({ "readOnlyHint": false, "destructiveHint": true }),
                    Tool::Kill => json!({
                        "readOnlyHint": false, "destructiveHint": true, "openWorldHint": false,
                    }),
                    _ => json!({ "readOnlyHint": true, "openWorldHint": false }),
                },
            })
        })
        .collect()
}

/// A text parameter's schema.
fn text(description: &str) -> Value {
    json!({ "type": "string", "description": description })
}

/// A non-negative integer parameter's schema.
fn count(description: &str) -> Value {
    json!({ "type": "integer", "minimum": 0, "description": description })
}

/// A duration parameter's schema.
fn duration(description: &str) -> Value {
    json!({ "type": "number", "minimum": 0, "description": description })
}

fn job_id() -> Value {
    text("Job id, the start of its `short_id`, or a name for that name's newest job.")
}

/// The parameters that `run` and `wait` share.
fn wait_properties(timeout: Duration) -> Map<String, Value> {
    let properties = json!({
        "until": text("Regular expression: return when a line of output matches (`fired`: `match`)."),
        "fail_on": text("Regular expression: return when a line matches, as a failure (`fired`: `fail_match`)."),
        "stall_s": duration("Return when the job has written nothing for this many seconds (`fired`: `stall`)."),
        "timeout_s": duration(&format!("Return after this many seconds, leaving the job running (`fired`: `timeout`). Default {}. Keep it below your client's limit for a tool call.", timeout.as_secs_f64())),
        "tail": count("How many of the last lines of output to include. Default 10. Use a large number for all output that fits `max_bytes`."),
        "errors": count("If the command failed, also include the first lines before `tail` that look like errors, at most this many with the lines around them (`errors`); if none does, the last lines of stderr. Default 30; 0 for none."),
        "max_bytes": count("Include at most about this much output, leaving out the oldest lines (`tail_truncated`). Default 16384; 0 for no limit."),
    });
    match properties {
        Value::Object(properties) => properties,
        _ => Map::new(),
    }
}

/// The parameters of `run`.
fn run_properties(timeout: Duration) -> Map<String, Value> {
    let mut properties = wait_properties(timeout);
    properties.extend([
        ("command".to_owned(), json!({
            "type": "array",
            "items": { "type": "string" },
            "minItems": 1,
            "description": "The program and its arguments, for example [\"cargo\", \"test\"]. No shell is involved; for pipes or `&&` use [\"sh\", \"-c\", \"...\"].",
        })),
        ("name".to_owned(), text("Short name for the job, such as `build`; its id becomes `build-1`, `build-2`, ... Default: a name from the command, such as `cargo-test`.")),
        ("tags".to_owned(), json!({
            "type": "array",
            "items": { "type": "string" },
            "description": "Labels to find the job by with `list`. Letters, digits, `_`, `.` and `-`.",
        })),
        ("cwd".to_owned(), text("Absolute path of the directory to run in. Give it: the default is wherever this server was started.")),
        ("env".to_owned(), json!({
            "type": "object",
            "additionalProperties": { "type": "string" },
            "description": "Variables to set for the command.",
        })),
        ("io".to_owned(), json!({
            "type": "string",
            "enum": ["hybrid", "pty", "pipes"],
            "description": "`hybrid` (default): stdout is a terminal, stderr a pipe. `pty`: one terminal for everything. `pipes`: no terminal.",
        })),
        ("reap_s".to_owned(), duration("Stop processes the command leaves behind, this many seconds after it exits.")),
        ("wait".to_owned(), json!({
            "type": "boolean",
            "description": "Wait for the command to exit, up to `timeout_s`, and report as `wait` does. `until`, `fail_on` and `stall_s` wait too.",
        })),
    ]);
    properties
}

impl Tool {
    /// The description, the parameters' schemas and the required parameters.
    fn describe(self, timeout: Duration) -> (&'static str, Value, &'static [&'static str]) {
        match self {
            Self::Run => (
                "Start a command in the background and return its job id at once, or wait for it first. The output is recorded in full. The job keeps running when this call ends or is cancelled.",
                Value::Object(run_properties(timeout)),
                &["command"],
            ),
            Self::Wait => {
                let mut properties = wait_properties(timeout);
                properties.extend([
                    ("id".to_owned(), job_id()),
                    ("since".to_owned(), count("Match output from this cursor on, for example `match.cursor` of an earlier reply. Default 0, the start.")),
                ]);
                (
                    "Wait until a job's command exits, or a condition holds, and report. `fired` says why it returned; `exit_code`, `elapsed_s`, `errors` (if it failed: lines that look like errors), `tail` (the last lines) and `warnings` say how the job is doing. On `timeout` or `stall` the job is still running: call `wait` again, or `kill`. After a stall, `likely_prompt` means it waits for input, which it can't get.",
                    Value::Object(properties),
                    &["id"],
                )
            }
            Self::Read => (
                "Read or search a job's output, without colors and with progress bars in their final state. Without `head` or `tail` it starts at `since`; when `truncated`, continue from `cursor`.",
                json!({
                    "id": job_id(),
                    "grep": text("Regular expression: only lines that match. Start with `(?i)` to ignore case."),
                    "context": count("With `grep`: also return this many lines before and after each match."),
                    "head": count("Only the first lines, or with `grep` the first matches."),
                    "tail": count("Only the last lines, or with `grep` the last matches."),
                    "stream": {
                        "type": "string",
                        "enum": ["out", "err", "both"],
                        "description": "Which output to return. Default `both`.",
                    },
                    "since": count("Start at this cursor, from an earlier reply. Default 0, the start."),
                    "max_bytes": count("Return at most about this much output. Default 16384; 0 for no limit."),
                }),
                &["id"],
            ),
            Self::Status => (
                "Report a job's state, exit code, sizes and timings, without its output.",
                json!({ "id": job_id() }),
                &["id"],
            ),
            Self::List => (
                "List jobs, newest first, including finished ones and jobs started elsewhere.",
                json!({
                    "below": text("Only jobs started in this directory (an absolute path) or below it."),
                    "name": text("Only jobs with this name."),
                    "tag": text("Only jobs with this tag."),
                    "states": {
                        "type": "array",
                        "items": {
                            "type": "string",
                            "enum": ["starting", "running", "draining", "exited", "lost"],
                        },
                        "description": "Only jobs in these states. `draining`: the command exited but left processes or output open.",
                    },
                    "limit": count("Return at most this many. Default 20; `more` counts the rest."),
                }),
                &[],
            ),
            Self::Kill => (
                "Stop every process of a job: the command, or what it left behind after exiting.",
                json!({
                    "id": job_id(),
                    "signal": {
                        "type": "string",
                        "enum": ["TERM", "INT", "HUP", "KILL"],
                        "description": "First signal. Default `TERM`.",
                    },
                    "grace_s": duration("Seconds to wait after the first signal before SIGKILL. Default 10."),
                }),
                &["id"],
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The schemas are written by hand; the parser's own list of fields keeps them honest.
    #[test]
    fn schemas_list_exactly_the_accepted_arguments() {
        for (name, tool) in TOOLS {
            let unknown = Map::from_iter([("?".to_owned(), Value::Null)]);
            let result = tool.call(unknown, Duration::ZERO, &Arc::default());
            let message = result["structuredContent"]["error"]["message"]
                .as_str()
                .unwrap();
            // "unknown field `?`, expected one of `id`, `grep`, ..."
            let (_, expected) = message.split_once("expected").unwrap();
            let accepted: BTreeSet<&str> = expected.split('`').skip(1).step_by(2).collect();

            let (_, properties, required) = tool.describe(Duration::ZERO);
            let described: BTreeSet<&str> = properties
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            assert_eq!(described, accepted, "{name}");
            assert!(required.iter().all(|name| described.contains(name)));
        }
    }
}
