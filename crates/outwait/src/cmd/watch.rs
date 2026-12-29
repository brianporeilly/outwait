//! `outwait watch`.

use std::io::{self, Write};
use std::time::Duration;

use clap::Args;
use outwait_core::job::Event;
use outwait_core::view::Line;
use outwait_core::wait;
use regex::Regex;
use serde::Serialize;

use super::read::StreamArg;
use crate::Failure;
use crate::display::{ColorChoice, MAX_LINE_CHARS, Render, Stamper, TsChoice};
use crate::report::{JsonLine, Report};
use crate::units::parse_duration;

/// Follow a job's output as it is written, until the job is over.
///
/// Prints each line once it is complete, as `read` shows it, and lines still without a newline
/// when the job ends. Stops once the command has exited and nothing of the job is left (or with
/// `--timeout`), then prints how the job ended on stderr and exits like `wait`.
#[derive(Debug, Args)]
pub(crate) struct WatchArgs {
    /// Job id, the start of a short id, or a name for that name's latest job, in this project first.
    id: String,
    /// Only lines that match this regular expression (as `read` shows them, without color).
    #[arg(long, value_name = "REGEX")]
    grep: Option<Regex>,
    /// Which output to show.
    #[arg(long, value_enum, default_value_t = StreamArg::Both)]
    stream: StreamArg,
    /// Start at this cursor (default: the start, so earlier output is shown first).
    #[arg(long, value_name = "CURSOR", default_value_t = 0)]
    since: u64,
    /// Stop after this long (exits with 124); by default, watch until the job is over.
    #[arg(long, value_name = "DURATION", value_parser = parse_duration)]
    timeout: Option<Duration>,
    /// Print the output as recorded: no `\r` handling, every escape sequence kept, no cut lines.
    #[arg(long, conflicts_with_all = ["color", "max_line"])]
    raw: bool,
    /// Keep colors and styles: `auto` keeps them on a terminal, unless `NO_COLOR` is set.
    #[arg(long, value_enum, default_value_t = ColorChoice::Auto)]
    color: ColorChoice,
    /// Cut lines longer than N characters (0: no limit).
    #[arg(long, value_name = "N", default_value_t = MAX_LINE_CHARS)]
    max_line: usize,
    /// Put a timestamp before each line (human output; JSON lines always have `ts_s`).
    #[arg(long, value_enum, default_value_t = TsChoice::None)]
    ts: TsChoice,
    /// Print one JSON object per line, then one for the end.
    #[arg(long)]
    pub(crate) json: bool,
}

/// One line, in `--json` mode.
#[derive(Debug, Serialize)]
struct LineEvent {
    v: u32,
    event: &'static str,
    #[serde(flatten)]
    line: JsonLine,
    cursor: u64,
}

pub(crate) fn watch(args: &WatchArgs) -> Result<u8, Failure> {
    let dir = super::find_from_here(&args.id, args.json)?;
    let render = Render::new(args.raw, args.color.resolve(args.json), args.max_line);
    let start_unix_ms = dir
        .events()?
        .into_iter()
        .find_map(|event| match event {
            Event::Started { unix_ms, .. } => Some(unix_ms),
            _ => None,
        })
        .unwrap_or(0);
    let mut stamper = Stamper::new(args.ts, start_unix_ms);
    let streams = args.stream.streams();
    let plain = Render::JSON;
    let mut out = io::stdout().lock();
    let mut failed = None;
    let mut show = |line: &Line| -> io::Result<()> {
        if !streams.includes(line.stream) {
            return Ok(());
        }
        if let Some(grep) = &args.grep {
            let text = outwait_core::normalize::normalize(
                &line.text,
                &outwait_core::normalize::Options {
                    color: false,
                    max_chars: 0,
                },
            );
            if !grep.is_match(&text) {
                return Ok(());
            }
        }
        if args.json {
            let event = LineEvent {
                v: 1,
                event: "line",
                line: JsonLine::new(line, if args.raw { &render } else { &plain }),
                cursor: line.end,
            };
            serde_json::to_writer(&mut out, &event)?;
            writeln!(out)?;
        } else {
            out.write_all(stamper.prefix(line.ts_ns).as_bytes())?;
            if args.raw {
                out.write_all(&line.text)?;
                out.write_all(b"\n")?;
            } else {
                writeln!(out, "{}", render.text(line))?;
            }
        }
        // Lines should appear as they come, even through a pipe.
        out.flush()
    };
    let fired = wait::follow(&dir, args.since, args.timeout, |line| match show(line) {
        Ok(()) => true,
        Err(error) => {
            failed = Some(error);
            false
        }
    })?;
    if let Some(error) = failed {
        // A reader that went away (`ow watch ID | head`) isn't a failure.
        if error.kind() == io::ErrorKind::BrokenPipe {
            return Ok(crate::exit::SUCCESS);
        }
        return Err(error.into());
    }
    let Some(fired) = fired else {
        return Ok(crate::exit::SUCCESS);
    };
    let mut report = Report::build(&dir, Some(fired), None)?;
    report.set_timeout(args.timeout);
    if args.json {
        report.set_event("end");
        report.print_json(&mut out)?;
    } else {
        let mut err = io::stderr().lock();
        writeln!(err, "{}", report.outcome())?;
        report.print_warnings(&mut err)?;
    }
    Ok(report.wait_exit_code())
}
