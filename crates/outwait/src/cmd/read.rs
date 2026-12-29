//! `outwait read`.

use std::io::Write;

use clap::{Args, ValueEnum};
use outwait_core::job::{Event, JobDir, files};
use outwait_core::search::{self, Found, Hit, Query};
use outwait_core::view::{self, Line, Range, Read, Streams};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::Failure;
use crate::display::{ColorChoice, MAX_LINE_CHARS, Render, Stamper, TsChoice};
use crate::report::JsonLine;
use crate::units::{format_size, parse_size};

/// Print a job's output, as a terminal would show it.
///
/// Progress lines redrawn with `\r` show their final state, escape sequences other than colors
/// are removed, colors are kept only on a terminal, and very long lines are cut. `--raw` prints
/// the output as recorded.
#[derive(Debug, Args)]
pub(crate) struct ReadArgs {
    /// Job id, the start of a short id, or a name for that name's latest job, in this project first.
    id: String,
    /// Only lines that match this regular expression (as shown without color; `(?i)` at the
    /// start ignores case).
    #[arg(long, value_name = "REGEX")]
    grep: Option<Regex>,
    /// With `--grep`: also show N lines before and after each match.
    #[arg(long, short = 'C', value_name = "N", requires = "grep")]
    context: Option<usize>,
    /// With `--grep`: also show N lines before each match (overrides `--context`).
    #[arg(long, short = 'B', value_name = "N", requires = "grep")]
    before: Option<usize>,
    /// With `--grep`: also show N lines after each match (overrides `--context`).
    #[arg(long, short = 'A', value_name = "N", requires = "grep")]
    after: Option<usize>,
    /// Only the first N lines, or with `--grep` the first N matches.
    #[arg(long, value_name = "N", conflicts_with = "tail")]
    head: Option<usize>,
    /// Only the last N lines, or with `--grep` the last N matches.
    #[arg(long, value_name = "N")]
    tail: Option<usize>,
    /// Which output to show.
    #[arg(long, value_enum, default_value_t = StreamArg::Both)]
    stream: StreamArg,
    /// Start at this cursor (from an earlier `read` or `status`).
    #[arg(long, value_name = "CURSOR", default_value_t = 0)]
    since: u64,
    /// Stop after about this much output (0: no limit); continue with `--since`.
    #[arg(long, value_name = "SIZE", default_value = "256K", value_parser = parse_size)]
    max_bytes: u64,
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
    /// Print one JSON object.
    #[arg(long)]
    pub(crate) json: bool,
}

/// `--stream`: which output to show.
#[derive(Debug, Clone, Copy, ValueEnum, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum StreamArg {
    Out,
    Err,
    Both,
}

impl StreamArg {
    pub(crate) fn streams(self) -> Streams {
        match self {
            Self::Out => Streams::Out,
            Self::Err => Streams::Err,
            Self::Both => Streams::Both,
        }
    }
}

/// The JSON reply without `--grep`.
#[derive(Debug, Serialize)]
pub(crate) struct Reply {
    v: u32,
    id: String,
    lines: Vec<JsonLine>,
    cursor: u64,
    truncated: bool,
    omitted_bytes: u64,
}

impl Reply {
    pub(crate) fn new(id: String, read: &Read, render: &Render) -> Self {
        Self {
            v: 1,
            id,
            lines: read
                .lines
                .iter()
                .map(|line| JsonLine::new(line, render))
                .collect(),
            cursor: read.next,
            truncated: read.truncated,
            omitted_bytes: read.omitted_bytes,
        }
    }
}

pub(crate) fn read(args: &ReadArgs) -> Result<u8, Failure> {
    let dir = super::find_from_here(&args.id, args.json)?;
    let id = dir.meta()?.id;
    let range = match (args.head, args.tail) {
        (Some(n), _) => Range::Head(n),
        (None, Some(n)) => Range::Tail(n),
        (None, None) => Range::All,
    };
    let streams = args.stream.streams();
    let max_bytes = usize::try_from(args.max_bytes).unwrap_or(usize::MAX);
    if let Some(pattern) = &args.grep {
        let mut query = Query::new(pattern.clone());
        query.before = args.before.or(args.context).unwrap_or(0);
        query.after = args.after.or(args.context).unwrap_or(0);
        query.range = range;
        query.streams = streams;
        query.max_bytes = max_bytes;
        return grep(args, &dir, id, &query);
    }
    let read = view::read(&dir.file(files::LOG), args.since, range, streams, max_bytes)?;
    let render = Render::new(args.raw, args.color.resolve(args.json), args.max_line);
    let mut out = std::io::stdout().lock();
    if args.json {
        serde_json::to_writer(&mut out, &Reply::new(id, &read, &render))?;
        writeln!(out)?;
        return Ok(crate::exit::SUCCESS);
    }
    let mut stamper = Stamper::new(args.ts, start_unix_ms(&dir)?);
    for line in &read.lines {
        print_line(&mut out, args, &render, &mut stamper, line)?;
    }
    let mut err = std::io::stderr().lock();
    if read.omitted_bytes > 0 {
        writeln!(
            err,
            "note: {} of output in this range were dropped by the log size cap",
            format_size(read.omitted_bytes)
        )?;
    }
    if read.truncated {
        writeln!(
            err,
            "note: stopped at {}; continue with `ow read {id} --since {}`",
            format_size(args.max_bytes),
            read.next
        )?;
    }
    Ok(crate::exit::SUCCESS)
}

fn start_unix_ms(dir: &JobDir) -> Result<u64, Failure> {
    let start = dir.events()?.into_iter().find_map(|event| match event {
        Event::Started { unix_ms, .. } => Some(unix_ms),
        _ => None,
    });
    Ok(start.unwrap_or(0))
}

fn print_line(
    out: &mut impl Write,
    args: &ReadArgs,
    render: &Render,
    stamper: &mut Stamper,
    line: &Line,
) -> std::io::Result<()> {
    out.write_all(stamper.prefix(line.ts_ns).as_bytes())?;
    if args.raw {
        // Exactly as recorded, invalid UTF-8 included.
        out.write_all(&line.text)?;
        out.write_all(b"\n")
    } else {
        writeln!(out, "{}", render.text(line))
    }
}

/// The JSON reply with `--grep`.
#[derive(Debug, Serialize)]
pub(crate) struct GrepReply {
    v: u32,
    id: String,
    lines: Vec<GrepLine>,
    matches: usize,
    cursor: u64,
    truncated: bool,
    omitted_bytes: u64,
}

#[derive(Debug, Serialize)]
struct GrepLine {
    #[serde(flatten)]
    line: JsonLine,
    /// `false` for a line of context.
    #[serde(rename = "match")]
    matched: bool,
}

impl GrepReply {
    pub(crate) fn new(id: String, found: &Found, render: &Render) -> Self {
        Self {
            v: 1,
            id,
            lines: found
                .hits
                .iter()
                .map(|hit| GrepLine {
                    line: JsonLine::new(&hit.line, render),
                    matched: hit.matched,
                })
                .collect(),
            matches: count_matches(found),
            cursor: found.next,
            truncated: found.truncated,
            omitted_bytes: found.omitted_bytes,
        }
    }
}

fn count_matches(found: &Found) -> usize {
    found.hits.iter().filter(|hit| hit.matched).count()
}

/// `read --grep`.
fn grep(args: &ReadArgs, dir: &JobDir, id: String, query: &Query) -> Result<u8, Failure> {
    let found = search::search(&dir.file(files::LOG), args.since, query)?;
    let render = Render::new(args.raw, args.color.resolve(args.json), args.max_line);
    let mut out = std::io::stdout().lock();
    if args.json {
        serde_json::to_writer(&mut out, &GrepReply::new(id, &found, &render))?;
        writeln!(out)?;
        return Ok(crate::exit::SUCCESS);
    }
    let mut stamper = Stamper::new(args.ts, start_unix_ms(dir)?);
    let mut previous: Option<&Hit> = None;
    for hit in &found.hits {
        // As grep does: a line between groups that aren't next to each other.
        let gap = previous.is_some_and(|previous| hit.number > previous.number + 1);
        if gap && query.before + query.after > 0 {
            writeln!(out, "--")?;
        }
        print_line(&mut out, args, &render, &mut stamper, &hit.line)?;
        previous = Some(hit);
    }
    let mut err = std::io::stderr().lock();
    if count_matches(&found) == 0 {
        writeln!(err, "no lines match")?;
    }
    if found.omitted_bytes > 0 {
        writeln!(
            err,
            "note: {} of output in this range were dropped by the log size cap",
            format_size(found.omitted_bytes)
        )?;
    }
    if found.truncated {
        let limit = format_size(args.max_bytes);
        if args.tail.is_some() {
            writeln!(
                err,
                "note: only the newest matches, up to {limit}; `--max-bytes` sets the limit"
            )?;
        } else {
            writeln!(
                err,
                "note: stopped at {limit}; add `--since {}` to search on",
                found.next
            )?;
        }
    }
    Ok(crate::exit::SUCCESS)
}
