//! The job report shared by `status`, `wait` and `run --wait`: JSON and human forms.

use std::io::{self, Write};

use outwait_core::job::{ErrorInfo, Event, JobDir, JobState, Lingering};
use outwait_core::log::Stream;
use outwait_core::view::{self, Line, Streams};
use serde::Serialize;

use crate::Failure;
use crate::display::{MAX_LINE_CHARS, Render};
use crate::exit;
use crate::units::{format_duration, format_size};

/// Why a wait ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Fired {
    /// The command exited (or never started).
    Exit,
    /// `--timeout` passed first.
    Timeout,
    /// The supervisor died without recording an exit.
    Lost,
}

#[derive(Debug, Serialize)]
pub(crate) struct Report {
    v: u32,
    pub(crate) id: String,
    name: Option<String>,
    argv: Vec<String>,
    cwd: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    fired: Option<Fired>,
    /// `wait` only: the timeout it used, `null` for none.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[expect(
        clippy::option_option,
        reason = "absent outside `wait`, `null` for no timeout"
    )]
    pub(crate) timeout_s: Option<Option<f64>>,
    state: &'static str,
    draining: bool,
    pid: Option<u32>,
    exit_code: Option<i32>,
    signal: Option<i32>,
    killed: bool,
    error: Option<ErrorInfo>,
    lingering: Option<Lingering>,
    elapsed_s: Option<f64>,
    idle_s: Option<f64>,
    bytes: Counts,
    lines: Counts,
    omitted_bytes: u64,
    cursor: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    tail: Option<Vec<JsonLine>>,
    /// The tail as recorded, for the human form.
    #[serde(skip)]
    tail_lines: Vec<Line>,
    warnings: Vec<String>,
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

impl Report {
    /// Reads everything about the job. `tail` adds its last lines (for `wait`).
    pub(crate) fn build(
        dir: &JobDir,
        fired: Option<Fired>,
        tail: Option<usize>,
    ) -> Result<Self, Failure> {
        let meta = dir.meta()?;
        let state = dir.state()?;
        let started = dir.events()?.into_iter().find_map(|event| match event {
            Event::Started { unix_ms, pid, .. } => Some((unix_ms, pid)),
            _ => None,
        });
        let summary = view::summarize(
            &dir.file(outwait_core::job::files::LOG),
            tail.unwrap_or(0),
            Streams::Both,
        )?;
        let now = now_unix_ms();
        let (state_name, draining, exit) = match &state {
            JobState::Running => ("running", false, None),
            JobState::Exited { exit, draining } => ("exited", *draining, Some(exit.clone())),
            JobState::Lost => ("lost", false, None),
            _ => ("starting", false, None),
        };
        let elapsed_s = match (&exit, started) {
            (Some(exit), _) => Some(millis_to_secs(exit.elapsed_ms)),
            (None, Some((since, _))) => Some(millis_to_secs(now.saturating_sub(since))),
            (None, None) => None,
        };
        let busy = matches!(state, JobState::Running) || draining;
        let idle_s = match started {
            Some((since, _)) if busy => {
                let last = since + summary.last_output_ns.unwrap_or(0) / 1_000_000;
                Some(millis_to_secs(now.saturating_sub(last)))
            }
            _ => None,
        };
        let mut report = Self {
            v: 1,
            id: meta.id.clone(),
            name: meta.name.clone(),
            argv: meta.argv.clone(),
            cwd: meta.cwd.clone(),
            fired,
            timeout_s: None,
            state: state_name,
            draining,
            pid: started.map(|(_, pid)| pid),
            exit_code: exit.as_ref().and_then(|e| e.exit_code),
            signal: exit.as_ref().and_then(|e| e.signal),
            killed: exit.as_ref().is_some_and(|e| e.killed),
            error: exit.as_ref().and_then(|e| e.error.clone()),
            lingering: exit.as_ref().and_then(|e| e.lingering.clone()),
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
            tail_lines: summary.tail,
            warnings: Vec::new(),
        };
        report.warnings = report.compute_warnings();
        Ok(report)
    }

    fn compute_warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        if self.state == "lost" {
            warnings.push(format!(
                "the supervisor of {} died without recording an exit; its processes may still \
                 be running: stop them with `ow kill {}`",
                self.id, self.id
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

    /// The exit code of `wait` and `run --wait` ([ADR 0012]).
    ///
    /// [ADR 0012]: https://github.com/brianporeilly/outwait/blob/main/docs/explanation/decisions/0012-cli-exit-codes.md
    pub(crate) fn wait_exit_code(&self) -> u8 {
        match self.fired {
            Some(Fired::Timeout) => exit::TIMEOUT,
            Some(Fired::Lost) | None => exit::FAILURE,
            Some(Fired::Exit) => match (&self.error, self.signal, self.exit_code) {
                (Some(error), _, _) if error.code == "spawn_failed" => exit::NOT_STARTED,
                (None, Some(signal), _) => exit::signal(signal),
                (None, None, Some(code)) => u8::try_from(code & 0xff).unwrap_or(exit::FAILURE),
                // Another error ended the job, or the exit is unknown.
                _ => exit::FAILURE,
            },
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
            writeln!(
                out,
                "  output:  {} out ({}), {} err ({})",
                format_size(self.bytes.out),
                count_lines(self.lines.out),
                format_size(self.bytes.err),
                count_lines(self.lines.err)
            )?;
        }
        for warning in &self.warnings {
            writeln!(err, "warning: {warning}")?;
        }
        Ok(())
    }

    /// `build-1 exited with code 0 after 3m12s`, and the like.
    fn outcome(&self) -> String {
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
        if self.fired == Some(Fired::Timeout) {
            let waited = self
                .timeout_s
                .flatten()
                .map_or_else(String::new, |s| format!(" after {}", format_duration(s)));
            line = format!("timed out waiting{waited}: {line}");
        }
        line
    }
}

pub(crate) fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}
