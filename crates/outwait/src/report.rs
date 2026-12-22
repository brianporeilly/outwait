//! The job report shared by `status`, `wait` and `run --wait`: JSON and human forms.

use std::collections::BTreeSet;
use std::io::{self, Write};
use std::time::Duration;

use outwait_core::job::{
    ErrorInfo, Event, IoMode, JobDir, JobState, Lingering, LostCommand, Resources,
};
use outwait_core::log::Stream;
use outwait_core::view::{self, Line, Streams, Tail};
use outwait_core::wait::{Fired, Outcome};
use serde::Serialize;

use crate::Failure;
use crate::display::{MAX_LINE_CHARS, Render};
use crate::exit;
use crate::units::{format_duration, format_size};

#[derive(Debug, Serialize)]
pub(crate) struct Report {
    v: u32,
    /// `watch --json` only: `"end"`, to tell this object from the line objects before it.
    #[serde(skip_serializing_if = "Option::is_none")]
    event: Option<&'static str>,
    pub(crate) id: String,
    name: Option<String>,
    tags: BTreeSet<String>,
    argv: Vec<String>,
    cwd: String,
    /// How the command's streams are connected.
    io: IoMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    fired: Option<Fired>,
    /// `wait` only: the timeout it used, `null` for none.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[expect(
        clippy::option_option,
        reason = "absent outside `wait`, `null` for no timeout"
    )]
    timeout_s: Option<Option<f64>>,
    /// `wait` only: the line that matched `--until` or `--fail-on`.
    #[serde(rename = "match", skip_serializing_if = "Option::is_none")]
    matched: Option<JsonMatch>,
    /// `wait` only, after a stall: the last line looks like a prompt waiting for input.
    #[serde(skip_serializing_if = "Option::is_none")]
    likely_prompt: Option<bool>,
    /// `wait` only: the `--stall` duration, for the human form.
    #[serde(skip)]
    stall_s: Option<f64>,
    state: &'static str,
    draining: bool,
    pid: Option<u32>,
    exit_code: Option<i32>,
    signal: Option<i32>,
    killed: bool,
    error: Option<ErrorInfo>,
    lingering: Option<Lingering>,
    /// Lost jobs only.
    #[serde(skip_serializing_if = "Option::is_none")]
    lost: Option<Lost>,
    /// Known once the command has exited.
    usage: Option<JsonUsage>,
    elapsed_s: Option<f64>,
    idle_s: Option<f64>,
    bytes: Counts,
    lines: Counts,
    omitted_bytes: u64,
    cursor: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    tail: Option<Vec<JsonLine>>,
    /// With `tail`: the byte limit left out lines that were asked for.
    #[serde(skip_serializing_if = "Option::is_none")]
    tail_truncated: Option<bool>,
    /// The tail as recorded, for the human form.
    #[serde(skip)]
    tail_lines: Vec<Line>,
    warnings: Vec<String>,
}

/// What became of a lost job's command: [`LostCommand`] in JSON.
#[derive(Debug, Serialize)]
struct Lost {
    command: &'static str,
    pids: Vec<u32>,
}

impl From<LostCommand> for Lost {
    fn from(command: LostCommand) -> Self {
        let (command, pids) = match command {
            LostCommand::Running { pids } => ("running", pids),
            LostCommand::Gone => ("gone", Vec::new()),
            LostCommand::Unknown { pids } => ("unknown", pids),
            // `LostCommand` is non-exhaustive.
            _ => ("unknown", Vec::new()),
        };
        Self { command, pids }
    }
}

/// [`Resources`] in JSON.
#[derive(Debug, Serialize)]
struct JsonUsage {
    peak_rss_bytes: u64,
    user_s: f64,
    system_s: f64,
}

impl From<Resources> for JsonUsage {
    fn from(usage: Resources) -> Self {
        Self {
            peak_rss_bytes: usage.peak_rss_bytes,
            user_s: millis_to_secs(usage.user_ms),
            system_s: millis_to_secs(usage.system_ms),
        }
    }
}

#[derive(Debug, Serialize)]
struct Counts {
    out: u64,
    err: u64,
}

/// A line of output in JSON.
#[derive(Debug, Serialize)]
pub(crate) struct JsonLine {
    stream: &'static str,
    text: String,
    ts_s: f64,
    partial: bool,
}

/// A line that matched, in JSON: the line and the cursor just after it.
#[derive(Debug, Serialize)]
pub(crate) struct JsonMatch {
    #[serde(flatten)]
    line: JsonLine,
    cursor: u64,
}

impl JsonLine {
    pub(crate) fn new(line: &Line, render: &Render) -> Self {
        Self {
            stream: stream_name(line.stream),
            text: render.text(line),
            ts_s: nanos_to_secs(line.ts_ns),
            partial: line.partial,
        }
    }
}

pub(crate) fn stream_name(stream: Stream) -> &'static str {
    match stream {
        Stream::Stderr => "err",
        Stream::Pty => "pty",
        _ => "out",
    }
}

fn count_lines(n: u64) -> String {
    if n == 1 {
        "1 line".to_owned()
    } else {
        format!("{n} lines")
    }
}

#[expect(clippy::cast_precision_loss, reason = "display precision is enough")]
fn nanos_to_secs(nanos: u64) -> f64 {
    nanos as f64 / 1e9
}

#[expect(clippy::cast_precision_loss, reason = "display precision is enough")]
fn millis_to_secs(millis: u64) -> f64 {
    millis as f64 / 1e3
}

/// How much output a wait's report includes, from the end.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TailLimit {
    /// At most this many lines; `usize::MAX` for all.
    pub(crate) lines: usize,
    /// At most about this many bytes as printed (`0`: no limit), but at least one line.
    pub(crate) max_bytes: usize,
    /// Count the bytes of the JSON form, not of the text.
    pub(crate) json: bool,
}

/// Recorded bytes to keep while reading the log, when the tail has a byte limit. A line can be far
/// longer as recorded than as printed, for example a progress bar.
const TAIL_BUFFER: usize = 8 << 20;

impl TailLimit {
    /// What to keep while reading the log, before it is known how long the lines are as printed.
    fn while_reading(self) -> Tail {
        Tail {
            lines: self.lines,
            bytes: if self.max_bytes == 0 {
                0
            } else {
                self.max_bytes.max(TAIL_BUFFER)
            },
        }
    }

    /// The first of `lines` to print, so that they fit the byte limit.
    fn first(self, lines: &[Line]) -> usize {
        if self.max_bytes == 0 {
            return 0;
        }
        let mut left = self.max_bytes;
        let fitting = lines.iter().rev().take_while(|line| {
            let json = JsonLine::new(line, &Render::JSON);
            // One more for the comma or the newline.
            let len = 1 + if self.json {
                serde_json::to_string(&json).map_or(0, |json| json.len())
            } else {
                json.text.len()
            };
            let fits = len <= left;
            left = left.saturating_sub(len);
            fits
        });
        lines.len() - fitting.count().max(1).min(lines.len())
    }
}

impl Report {
    /// Reads everything about the job. `tail` adds its last lines (for `wait`).
    pub(crate) fn build(
        dir: &JobDir,
        fired: Option<Fired>,
        tail: Option<TailLimit>,
    ) -> Result<Self, Failure> {
        let meta = dir.meta()?;
        let state = dir.state()?;
        let started = dir.events()?.into_iter().find_map(|event| match event {
            Event::Started {
                unix_ms, pid, io, ..
            } => Some((unix_ms, pid, io)),
            _ => None,
        });
        let mut summary = view::summarize(
            &dir.file(outwait_core::job::files::LOG),
            tail.map_or(Tail::NONE, TailLimit::while_reading),
            Streams::Both,
        )?;
        let first = tail.map_or(0, |tail| tail.first(&summary.tail));
        summary.tail.drain(..first);
        let now = now_unix_ms();
        let (state_name, draining, exit) = match &state {
            JobState::Running => ("running", false, None),
            JobState::Exited { exit, draining } => ("exited", *draining, Some(exit.clone())),
            JobState::Lost => ("lost", false, None),
            _ => ("starting", false, None),
        };
        let elapsed_s = match (&exit, started) {
            (Some(exit), _) => Some(millis_to_secs(exit.elapsed_ms)),
            (None, Some((since, ..))) => Some(millis_to_secs(now.saturating_sub(since))),
            (None, None) => None,
        };
        let busy = matches!(state, JobState::Running) || draining;
        let idle_s = match started {
            Some((since, ..)) if busy => {
                let last = since + summary.last_output_ns.unwrap_or(0) / 1_000_000;
                Some(millis_to_secs(now.saturating_sub(last)))
            }
            _ => None,
        };
        let mut report = Self {
            v: 1,
            event: None,
            id: meta.id.clone(),
            name: meta.name.clone(),
            tags: meta.tags,
            argv: meta.argv.clone(),
            cwd: meta.cwd.clone(),
            io: started.and_then(|(.., io)| io).unwrap_or(meta.io),
            fired,
            timeout_s: None,
            matched: None,
            likely_prompt: None,
            stall_s: None,
            state: state_name,
            draining,
            pid: started.map(|(_, pid, _)| pid),
            exit_code: exit.as_ref().and_then(|e| e.exit_code),
            signal: exit.as_ref().and_then(|e| e.signal),
            killed: exit.as_ref().is_some_and(|e| e.killed),
            error: exit.as_ref().and_then(|e| e.error.clone()),
            lingering: exit.as_ref().and_then(|e| e.lingering.clone()),
            lost: match state {
                JobState::Lost => Some(dir.lost_command()?.into()),
                _ => None,
            },
            usage: exit.as_ref().and_then(|e| e.usage).map(Into::into),
            elapsed_s,
            idle_s,
            bytes: Counts {
                out: summary.bytes.out,
                err: summary.bytes.err,
            },
            lines: Counts {
                out: summary.lines.out,
                err: summary.lines.err,
            },
            omitted_bytes: summary.omitted_bytes,
            cursor: summary.end,
            tail: tail.map(|_| {
                summary
                    .tail
                    .iter()
                    .map(|line| JsonLine::new(line, &Render::JSON))
                    .collect()
            }),
            tail_truncated: tail.map(|_| first > 0 || summary.tail_truncated),
            tail_lines: summary.tail,
            warnings: Vec::new(),
        };
        report.warnings = report.compute_warnings();
        if report.io != meta.io {
            report.warnings.push(
                "no pseudo-terminal was available, so stdout is a pipe and the command may hold \
                 back its output (`ow run --io pipes` asks for that without this warning)"
                    .to_owned(),
            );
        }
        Ok(report)
    }

    fn compute_warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        if let Some(lost) = &self.lost {
            let pids: Vec<String> = lost.pids.iter().map(u32::to_string).collect();
            let pids = if pids.is_empty() {
                String::new()
            } else {
                format!(" (pid {})", pids.join(", "))
            };
            let id = &self.id;
            let command = match lost.command {
                "running" => format!(
                    "its command is still running{pids}, but its output is no longer recorded; \
                     stop it with `ow kill {id}`"
                ),
                "gone" => "its command is gone too, and how it ended is unknown".to_owned(),
                _ => format!(
                    "processes that may be its command's are still running{pids}; `ow kill {id}` \
                     stops them"
                ),
            };
            warnings.push(format!(
                "the supervisor of {id} died without recording an exit; {command}"
            ));
        }
        if let Some(lingering) = self.lingering.as_ref().filter(|_| self.draining) {
            let them = if lingering.pids.len() == 1 {
                "it"
            } else {
                "them"
            };
            let stop = format!("stop {them} with `ow kill {}`", self.id);
            if lingering.pids.is_empty() {
                warnings.push(format!(
                    "the command exited, but something outside the job still holds its output \
                     open; {} keeps recording until it closes",
                    self.id
                ));
            } else {
                let pids: Vec<String> = lingering.pids.iter().map(u32::to_string).collect();
                let n = pids.len();
                let processes = if n == 1 { "process" } else { "processes" };
                warnings.push(format!(
                    "the command exited but left {n} {processes} running (pid {}); {stop}",
                    pids.join(", ")
                ));
            }
        }
        if self.omitted_bytes > 0 {
            warnings.push(format!(
                "{} of output were dropped by the log size cap",
                format_size(self.omitted_bytes)
            ));
        }
        warnings
    }

    /// Adds what only a wait knows: the timeout and stall it used and how it ended.
    pub(crate) fn set_wait(
        &mut self,
        outcome: &Outcome,
        timeout: Option<Duration>,
        stall: Option<Duration>,
    ) {
        self.set_timeout(timeout);
        self.stall_s = stall.map(|stall| stall.as_secs_f64());
        self.matched = outcome.matched.as_ref().map(|line| JsonMatch {
            line: JsonLine::new(line, &Render::JSON),
            cursor: line.end,
        });
        if outcome.fired == Fired::Stall {
            self.likely_prompt = Some(outcome.likely_prompt);
        }
    }

    /// The exit code of `wait` and `run --wait` ([ADR 0012], [ADR 0013]).
    ///
    /// [ADR 0012]: https://github.com/brianporeilly/outwait/blob/main/docs/explanation/decisions/0012-cli-exit-codes.md
    /// [ADR 0013]: https://github.com/brianporeilly/outwait/blob/main/docs/explanation/decisions/0013-exit-codes-for-wait-conditions.md
    pub(crate) fn wait_exit_code(&self) -> u8 {
        match self.fired {
            Some(Fired::Match) => exit::SUCCESS,
            Some(Fired::FailMatch) => exit::FAIL_MATCH,
            Some(Fired::Timeout | Fired::Stall) => exit::TIMEOUT,
            Some(Fired::Exit) => match (&self.error, self.signal, self.exit_code) {
                (Some(error), _, _) if error.code == "spawn_failed" => exit::NOT_STARTED,
                (None, Some(signal), _) => exit::signal(signal),
                (None, None, Some(code)) => u8::try_from(code & 0xff).unwrap_or(exit::FAILURE),
                // Another error ended the job, or the exit is unknown.
                _ => exit::FAILURE,
            },
            // Lost, no wait, or a `Fired` added later.
            _ => exit::FAILURE,
        }
    }

    pub(crate) fn print_json(&self, out: &mut impl Write) -> io::Result<()> {
        serde_json::to_writer(&mut *out, self)?;
        writeln!(out)
    }

    /// Human form: for `wait`, the tail lines (normalized, with colors if `color`) and then a
    /// one-line outcome; for `status`, a few labelled lines. Warnings go to `err`.
    pub(crate) fn print_human(
        &self,
        out: &mut impl Write,
        err: &mut impl Write,
        color: bool,
    ) -> io::Result<()> {
        if self.tail.is_some() {
            if self.tail_truncated == Some(true) {
                writeln!(
                    err,
                    "note: earlier lines were left out (--max-bytes); `ow read {}` shows them",
                    self.id
                )?;
            }
            let render = Render::new(false, color, MAX_LINE_CHARS);
            for line in &self.tail_lines {
                writeln!(out, "{}", render.text(line))?;
            }
            writeln!(out, "{}", self.outcome())?;
        } else {
            writeln!(out, "{}", self.outcome())?;
            writeln!(out, "  command: {}", self.argv.join(" "))?;
            writeln!(out, "  cwd:     {}", self.cwd)?;
            if let Some(pid) = self.pid {
                writeln!(out, "  pid:     {pid}")?;
            }
            let mut times = Vec::new();
            if let Some(elapsed) = self.elapsed_s {
                times.push(format!("elapsed {}", format_duration(elapsed)));
            }
            if let Some(idle) = self.idle_s {
                times.push(format!("idle {}", format_duration(idle)));
            }
            if !times.is_empty() {
                writeln!(out, "  time:    {}", times.join(", "))?;
            }
            if let Some(usage) = &self.usage {
                writeln!(
                    out,
                    "  usage:   {} peak memory, {} CPU time",
                    format_size(usage.peak_rss_bytes),
                    format_duration(usage.user_s + usage.system_s)
                )?;
            }
            writeln!(
                out,
                "  output:  {} out ({}), {} err ({})",
                format_size(self.bytes.out),
                count_lines(self.lines.out),
                format_size(self.bytes.err),
                count_lines(self.lines.err)
            )?;
        }
        self.print_warnings(err)
    }

    /// The warnings, one `warning: ...` line each.
    pub(crate) fn print_warnings(&self, err: &mut impl Write) -> io::Result<()> {
        for warning in &self.warnings {
            writeln!(err, "warning: {warning}")?;
        }
        Ok(())
    }

    /// Records the timeout of a wait or a watch (`None`: no limit).
    pub(crate) fn set_timeout(&mut self, timeout: Option<Duration>) {
        self.timeout_s = Some(timeout.map(|timeout| timeout.as_secs_f64()));
    }

    /// Marks the JSON object as an event of `watch --json`.
    pub(crate) fn set_event(&mut self, event: &'static str) {
        self.event = Some(event);
    }

    /// `build-1 exited with code 0 after 3m12s`, and the like.
    pub(crate) fn outcome(&self) -> String {
        let id = &self.id;
        let after = self
            .elapsed_s
            .map_or_else(String::new, |s| format!(" after {}", format_duration(s)));
        let how = match (self.state, &self.error, self.signal, self.exit_code) {
            ("exited", Some(error), _, _) => format!("failed to start: {}", error.message),
            ("exited", None, Some(signal), _) => format!("was killed by signal {signal}{after}"),
            ("exited", None, None, Some(code)) => format!("exited with code {code}{after}"),
            ("lost", ..) => "lost its supervisor".to_owned(),
            (state, ..) => format!("is {state}{after}"),
        };
        let mut line = format!("{id} {how}");
        if self.killed {
            line.push_str(" (stopped by ow kill)");
        }
        if self.draining {
            line.push_str("; still draining");
        }
        let matched = || {
            self.matched
                .as_ref()
                .map_or_else(String::new, |m| format!(" `{}`", m.line.text))
        };
        match self.fired {
            Some(Fired::Timeout) => {
                let waited = self
                    .timeout_s
                    .flatten()
                    .map_or_else(String::new, |s| format!(" after {}", format_duration(s)));
                line = format!("timed out waiting{waited}: {line}");
            }
            Some(Fired::Stall) => {
                let quiet = self
                    .stall_s
                    .map_or_else(String::new, |s| format!(" for {}", format_duration(s)));
                line = format!("no output{quiet}: {line}");
                if self.likely_prompt == Some(true) {
                    line.push_str("; it looks like it is waiting for input");
                }
            }
            Some(Fired::Match) => line = format!("matched{}: {line}", matched()),
            Some(Fired::FailMatch) => line = format!("failure matched{}: {line}", matched()),
            _ => {}
        }
        line
    }
}

pub(crate) fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}
