//! `outwait read`.

use std::io::Write;

use clap::{Args, ValueEnum};
use outwait_core::job::files;
use outwait_core::view::{self, Range, Streams};
use serde::Serialize;

use crate::Failure;
use crate::report::JsonLine;
use crate::units::{format_size, parse_size};

/// Print a job's output, as recorded (escapes and `\r` are not cleaned up yet).
#[derive(Debug, Args)]
pub(crate) struct ReadArgs {
    /// Job id, or a name for that name's latest job.
    id: String,
    /// Only the first N lines.
    #[arg(long, value_name = "N", conflicts_with = "tail")]
    head: Option<usize>,
    /// Only the last N lines.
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
    /// Print one JSON object.
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum StreamArg {
    Out,
    Err,
    Both,
}

#[derive(Debug, Serialize)]
struct Reply<'a> {
    v: u32,
    id: &'a str,
    lines: Vec<JsonLine>,
    cursor: u64,
    truncated: bool,
    omitted_bytes: u64,
}

pub(crate) fn read(args: &ReadArgs) -> Result<u8, Failure> {
    let dir = super::find(&args.id)?;
    let id = dir.meta()?.id;
    let range = match (args.head, args.tail) {
        (Some(n), _) => Range::Head(n),
        (None, Some(n)) => Range::Tail(n),
        (None, None) => Range::All,
    };
    let streams = match args.stream {
        StreamArg::Out => Streams::Out,
        StreamArg::Err => Streams::Err,
        StreamArg::Both => Streams::Both,
    };
    let max_bytes = usize::try_from(args.max_bytes).unwrap_or(usize::MAX);
    let read = view::read(&dir.file(files::LOG), args.since, range, streams, max_bytes)?;

    let mut out = std::io::stdout().lock();
    if args.json {
        let reply = Reply {
            v: 1,
            id: &id,
            lines: read.lines.iter().map(JsonLine::new).collect(),
            cursor: read.next,
            truncated: read.truncated,
            omitted_bytes: read.omitted_bytes,
        };
        serde_json::to_writer(&mut out, &reply)?;
        writeln!(out)?;
        return Ok(crate::exit::SUCCESS);
    }
    for line in &read.lines {
        out.write_all(&line.text)?;
        out.write_all(b"\n")?;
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
