//! The job report shared by `status`, `wait` and `run --wait`: JSON and human forms.

use std::collections::BTreeSet;
use std::io::{self, Write};
use std::time::Duration;

use outwait_core::errors::{self, ErrorLine, Errors};
use outwait_core::job::{
    ErrorInfo, Event, ExitRecord, IoMode, JobDir, JobState, Lingering, LostCommand, Resources,
};
use outwait_core::log::Stream;
use outwait_core::view::{self, Line, Streams, Summary, Tail};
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
    short_id: Option<String>,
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
    /// `wait` only: lines before the tail that look like errors, if the command failed, or else
    /// the end of stderr.
    #[serde(skip_serializing_if = "Option::is_none")]
    errors: Option<Vec<JsonLine>>,
    /// With `errors`: more lines look like errors.
    #[serde(skip_serializing_if = "Option::is_none")]
    errors_truncated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tail: Option<Vec<JsonLine>>,
    /// With `tail`: the byte limit left out lines that were asked for.
    #[serde(skip_serializing_if = "Option::is_none")]
    tail_truncated: Option<bool>,
    /// The errors as recorded, for the human form.
    #[serde(skip)]
    error_lines: Vec<ErrorLine>,
    /// The errors are the end of stderr, because no line looks like an error.
    #[serde(skip)]
    only_stderr: bool,
    /// The tail as recorded, for the human form.
    #[serde(skip)]
    tail_lines: Vec<Line>,
    /// `wait` only: how to read the rest of a failed command's output, if some was left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    hint: Option<String>,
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

fn count(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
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

fn json_lines<'a>(lines: impl Iterator<Item = &'a Line>) -> Vec<JsonLine> {
    lines
        .map(|line| JsonLine::new(line, &Render::JSON))
        .collect()
}

/// Whether the command failed by itself.
fn is_failure(exit: &ExitRecord) -> bool {
    !exit.killed && exit.error.is_none() && exit.exit_code != Some(0)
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
    /// If the command failed: at most this many lines for those that look like errors.
    pub(crate) errors: usize,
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

    /// The size of a line as printed.
    fn size(self, line: &Line) -> usize {
        let json = JsonLine::new(line, &Render::JSON);
        // One more for the comma or the newline.
        1 + if self.json {
            serde_json::to_string(&json).map_or(0, |json| json.len())
        } else {
            json.text.len()
        }
    }

    /// How many of `lines`, from the first on, fit into `bytes`.
    fn fitting<'a>(self, lines: impl Iterator<Item = &'a Line>, bytes: usize) -> usize {
        let mut left = bytes;
        let fitting = lines.take_while(|line| {
            let len = self.size(line);
            let fits = len <= left;
            left = left.saturating_sub(len);
            fits
        });
        fitting.count()
    }

    /// The first of `lines` to print, so that they fit into `bytes`, but at least the last.
    fn first(self, lines: &[Line], bytes: usize) -> usize {
        if self.max_bytes == 0 {
            return 0;
        }
        let fitting = self.fitting(lines.iter().rev(), bytes);
        lines.len() - fitting.max(1).min(lines.len())
    }

    /// Where the tail starts in `summary.tail`, and if the command failed, the lines before it
    /// that look like errors.
    /// They get at least half of the byte limit if they need it.
    fn choose(
        self,
        dir: &JobDir,
        summary: &Summary,
        failed: bool,
    ) -> Result<(usize, Errors), Failure> {
        let (lines, max_bytes) = (&summary.tail, self.max_bytes);
        let first = self.first(lines, max_bytes);
        let total = summary.lines.out + summary.lines.err;
        let below = |first| total.saturating_sub(count(lines.len() - first));
        if !failed || self.errors == 0 || below(first) == 0 {
            return Ok((first, Errors::default()));
        }
        let half = self.first(lines, max_bytes / 2);
        let log = dir.file(outwait_core::job::files::LOG);
        let mut errors = errors::find(&log, below(half), self.errors)?;
        if errors.lines.is_empty() {
            return Ok((first, errors));
        }
        if max_bytes > 0 {
            let used: usize = lines[half..].iter().map(|line| self.size(line)).sum();
            let left = max_bytes.saturating_sub(used);
            let fitting = self.fitting(errors.lines.iter().map(|line| &line.line), left);
            errors.truncated |= errors.lines[fitting..].iter().any(|line| line.matched);
            errors.lines.truncate(fitting);
        }
        Ok((half, errors))
    }
}

/// When the command started, its process id and how its streams are connected, if it has started.
fn started(dir: &JobDir) -> Result<Option<(u64, u32, Option<IoMode>)>, Failure> {
    Ok(dir.events()?.into_iter().find_map(|event| match event {
        Event::Started {
            unix_ms, pid, io, ..
        } => Some((unix_ms, pid, io)),
        _ => None,
    }))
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
        let started = started(dir)?;
        let mut summary = view::summarize(
            &dir.file(outwait_core::job::files::LOG),
            tail.map_or(Tail::NONE, TailLimit::while_reading),
            Streams::Both,
        )?;
        let now = now_unix_ms();
        let (state_name, draining, exit) = match &state {
            JobState::Running => ("running", false, None),
            JobState::Exited { exit, draining } => ("exited", *draining, Some(exit.clone())),
            JobState::Lost => ("lost", false, None),
            _ => ("starting", false, None),
        };
        let failed = fired == Some(Fired::Exit) && exit.as_ref().is_some_and(is_failure);
        let (first, errors) = match tail {
            Some(tail) => tail.choose(dir, &summary, failed)?,
            None => (0, Errors::default()),
        };
        summary.tail.drain(..first);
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
            short_id: meta.short_id().map(Into::into),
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
            errors: tail.map(|_| json_lines(errors.lines.iter().map(|line| &line.line))),
            errors_truncated: tail.map(|_| errors.truncated),
            tail: tail.map(|_| json_lines(summary.tail.iter())),
            tail_truncated: tail.map(|_| first > 0 || summary.tail_truncated),
            error_lines: errors.lines,
            only_stderr: errors.only_stderr,
            tail_lines: summary.tail,
            hint: None,
            warnings: Vec::new(),
        };
        report.warnings = report.compute_warnings();
        report.hint = (failed && tail.is_some())
            .then(|| report.how_to_read())
            .flatten();
        if report.io != meta.io {
            report.warnings.push(
                "no pseudo-terminal was available, so stdout is a pipe and the command may hold \
                 back its output (`ow run --io pipes` asks for that without this warning)"
                    .to_owned(),
            );
        }
        Ok(report)
    }

    /// What there is to read after a failure, so that the command isn't run again for it.
    fn kept(&self) -> String {
        let Counts { out, err } = self.lines;
        let streams = if err == 0 || out == 0 {
            String::new()
        } else {
            format!(" ({out} stdout, {err} stderr)")
        };
        let kept = if self.omitted_bytes > 0 {
            "most output is kept"
        } else {
            "all output is kept"
        };
        format!(
            "{kept}, {}{streams}; no need to run it again to see more",
            count_lines(out + err)
        )
    }

    /// The hint, if the tail leaves out lines.
    fn how_to_read(&self) -> Option<String> {
        if self.lines.out + self.lines.err <= count(self.tail_lines.len()) {
            return None;
        }
        let id = &self.id;
        let stderr = if self.lines.err > 0 && self.lines.out > 0 {
            format!(", `ow read {id} --stream err --tail 50` shows the end of stderr")
        } else {
            String::new()
        };
        Some(format!(
            "{}: `ow read {id} --grep REGEX -C 5` searches it{stderr}",
            self.kept()
        ))
    }

    /// The wait ended before the job did.
    fn goes_on(&self) -> bool {
        matches!(self.fired, Some(Fired::Timeout | Fired::Stall)) && self.state == "running"
    }

    /// Names the tools of `ow mcp` in the hint, not commands.
    pub(crate) fn hint_for_tools(&mut self) {
        if self.goes_on() {
            self.hint = Some(format!(
                "{} is still running: call `wait` to wait again, `read` with `tail` or `grep` for \
                 its output so far, or `kill` to stop it",
                self.id
            ));
        } else if self.hint.is_some() {
            self.hint = Some(format!(
                "{}: call `read` with `grep` and `context` to search it, or with `stream` and `tail`",
                self.kept()
            ));
        }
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
        if self.goes_on() {
            let id = &self.id;
            self.hint = Some(format!(
                "{id} is still running; `ow wait {id}` waits again, `ow read {id} --tail 50` shows \
                 more of its output so far, `ow kill {id}` stops it"
            ));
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
            if self.tail_truncated == Some(true) && self.hint.is_none() {
                writeln!(
                    err,
                    "note: earlier lines were left out (--max-bytes); `ow read {}` shows them",
                    self.id
                )?;
            }
            let render = Render::new(false, color, MAX_LINE_CHARS);
            self.print_errors(out, &render)?;
            for line in &self.tail_lines {
                writeln!(out, "{}", render.text(line))?;
            }
            writeln!(out, "{}", self.outcome())?;
            if let Some(hint) = &self.hint {
                writeln!(err, "note: {hint}")?;
            }
        } else {
            writeln!(out, "{}", self.outcome())?;
            if let Some(short_id) = &self.short_id {
                writeln!(out, "  short:   {short_id}")?;
            }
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

    /// The lines that look like errors, and a heading for the tail, if there are any.
    fn print_errors(&self, out: &mut impl Write, render: &Render) -> io::Result<()> {
        if self.error_lines.is_empty() {
            return Ok(());
        }
        let heading = if self.only_stderr {
            "last lines of stderr"
        } else {
            "lines that look like errors"
        };
        writeln!(out, "--- {heading} ---")?;
        for line in &self.error_lines {
            if line.after_gap {
                writeln!(out, "--")?;
            }
            writeln!(out, "{}", render.text(&line.line))?;
        }
        if !self.tail_lines.is_empty() {
            let last = count_lines(count(self.tail_lines.len()));
            writeln!(out, "--- last {last} ---")?;
        }
        Ok(())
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
