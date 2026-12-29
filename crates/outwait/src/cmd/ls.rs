//! `outwait ls`.

use std::collections::BTreeSet;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::{Args, ValueEnum};
use outwait_core::job::{self, JobDir, JobState};
use serde::{Deserialize, Serialize};

use crate::Failure;
use crate::report::now_unix_ms;
use crate::units::{format_duration, format_size};

/// List jobs, newest first.
#[derive(Debug, Args)]
pub(crate) struct LsArgs {
    /// Only jobs started in the current directory or below it.
    #[arg(long)]
    here: bool,
    /// Only jobs with this name.
    #[arg(long, value_name = "NAME")]
    name: Option<String>,
    /// Only jobs with this tag.
    #[arg(long, value_name = "TAG", value_parser = super::parse_tag)]
    tag: Option<String>,
    /// Only jobs in these states (repeat, or separate with commas).
    #[arg(long, value_enum, value_delimiter = ',', value_name = "STATE")]
    state: Vec<StateArg>,
    /// Show at most N jobs.
    #[arg(long, value_name = "N", default_value_t = 20, conflicts_with = "all")]
    limit: usize,
    /// Show every job.
    #[arg(long)]
    all: bool,
    /// Print one JSON object.
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum StateArg {
    Starting,
    Running,
    /// The command exited; leftover processes or output are still open.
    Draining,
    Exited,
    Lost,
}

/// One job in the list.
#[derive(Debug, Serialize)]
struct Entry {
    id: String,
    short_id: Option<String>,
    name: Option<String>,
    tags: BTreeSet<String>,
    argv: Vec<String>,
    cwd: String,
    state: &'static str,
    draining: bool,
    exit_code: Option<i32>,
    signal: Option<i32>,
    killed: bool,
    /// Why it failed to start, if it did.
    error: Option<String>,
    created_unix_ms: u64,
    elapsed_s: Option<f64>,
    disk_bytes: u64,
    #[serde(skip)]
    filter_state: StateArg,
}

#[derive(Debug, Serialize)]
pub(crate) struct Reply {
    v: u32,
    jobs: Vec<Entry>,
    /// Jobs that matched but weren't shown because of `--limit`.
    more: usize,
}

/// Which jobs to list.
#[derive(Debug)]
pub(crate) struct Filter {
    /// Only jobs started in this directory or below it.
    pub(crate) below: Option<PathBuf>,
    pub(crate) name: Option<String>,
    pub(crate) tag: Option<String>,
    /// Any of these states; empty for all.
    pub(crate) states: Vec<StateArg>,
    pub(crate) limit: usize,
}

pub(crate) fn ls(args: &LsArgs) -> Result<u8, Failure> {
    let filter = Filter {
        below: if args.here {
            Some(std::env::current_dir()?)
        } else {
            None
        },
        name: args.name.clone(),
        tag: args.tag.clone(),
        states: args.state.clone(),
        limit: if args.all { usize::MAX } else { args.limit },
    };
    let now = now_unix_ms();
    let reply = list(&filter, now)?;
    let mut out = io::stdout().lock();
    if args.json {
        serde_json::to_writer(&mut out, &reply)?;
        writeln!(out)?;
    } else {
        print_table(&mut out, &reply, now)?;
    }
    Ok(crate::exit::SUCCESS)
}

/// The jobs that `filter` lets through, newest first.
pub(crate) fn list(filter: &Filter, now: u64) -> Result<Reply, Failure> {
    let mut jobs = Vec::new();
    for dir in job::list(&job::state_dir()?)? {
        // A job removed meanwhile isn't worth failing for.
        let Ok(entry) = entry(&dir, now) else {
            continue;
        };
        let wanted = filter
            .below
            .as_deref()
            .is_none_or(|below| Path::new(&entry.cwd).starts_with(below))
            && filter
                .name
                .as_ref()
                .is_none_or(|name| entry.name.as_ref() == Some(name))
            && filter
                .tag
                .as_ref()
                .is_none_or(|tag| entry.tags.contains(tag))
            && (filter.states.is_empty() || filter.states.contains(&entry.filter_state));
        if wanted {
            jobs.push(entry);
        }
    }
    jobs.sort_by(|a, b| {
        b.created_unix_ms
            .cmp(&a.created_unix_ms)
            .then_with(|| b.id.cmp(&a.id))
    });
    let more = jobs.len().saturating_sub(filter.limit);
    jobs.truncate(filter.limit);
    Ok(Reply { v: 1, jobs, more })
}

fn entry(dir: &JobDir, now: u64) -> Result<Entry, Failure> {
    let meta = dir.meta()?;
    let usage = dir.usage()?;
    let (state, draining, exit, filter_state) = match dir.state()? {
        JobState::Starting => ("starting", false, None, StateArg::Starting),
        JobState::Running => ("running", false, None, StateArg::Running),
        JobState::Exited { exit, draining } => {
            let filter = if draining {
                StateArg::Draining
            } else {
                StateArg::Exited
            };
            ("exited", draining, Some(exit), filter)
        }
        JobState::Lost => ("lost", false, None, StateArg::Lost),
        _ => ("unknown", false, None, StateArg::Lost),
    };
    #[expect(clippy::cast_precision_loss, reason = "display only")]
    let elapsed_s = match (&exit, state) {
        (Some(exit), _) => Some(exit.elapsed_ms as f64 / 1000.0),
        (None, "running") => Some(now.saturating_sub(meta.created_unix_ms) as f64 / 1000.0),
        _ => None,
    };
    Ok(Entry {
        short_id: meta.short_id().map(Into::into),
        id: meta.id,
        name: meta.name,
        tags: meta.tags,
        argv: meta.argv,
        cwd: meta.cwd,
        state,
        draining,
        exit_code: exit.as_ref().and_then(|exit| exit.exit_code),
        signal: exit.as_ref().and_then(|exit| exit.signal),
        killed: exit.as_ref().is_some_and(|exit| exit.killed),
        error: exit
            .as_ref()
            .and_then(|exit| exit.error.as_ref().map(|error| error.message.clone())),
        created_unix_ms: meta.created_unix_ms,
        elapsed_s,
        disk_bytes: usage.bytes,
        filter_state,
    })
}

/// Longest command shown in the table, in characters.
const COMMAND_WIDTH: usize = 60;

fn print_table(out: &mut impl Write, reply: &Reply, now: u64) -> io::Result<()> {
    if reply.jobs.is_empty() {
        return writeln!(io::stderr(), "no jobs");
    }
    let rows: Vec<[String; 8]> = reply
        .jobs
        .iter()
        .map(|job| {
            let state = if job.draining { "draining" } else { job.state };
            let result = match (job.exit_code, job.signal, &job.error) {
                (_, _, Some(_)) => "error".to_owned(),
                (_, Some(signal), _) => format!("signal {signal}"),
                (Some(code), ..) => code.to_string(),
                _ => String::new(),
            };
            #[expect(clippy::cast_precision_loss, reason = "display only")]
            let age = now.saturating_sub(job.created_unix_ms) as f64 / 1000.0;
            [
                job.id.clone(),
                job.short_id.clone().unwrap_or_default(),
                state.to_owned(),
                result,
                format!("{} ago", format_duration(age)),
                job.elapsed_s.map_or_else(String::new, format_duration),
                format_size(job.disk_bytes),
                command(&job.argv),
            ]
        })
        .collect();
    let header = [
        "ID", "SHORT", "STATE", "EXIT", "STARTED", "TIME", "SIZE", "COMMAND",
    ];
    let mut widths = header.map(str::len);
    for row in &rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.chars().count());
        }
    }
    let line = |out: &mut dyn Write, cells: &[&str]| -> io::Result<()> {
        let mut text = String::new();
        for (i, cell) in cells.iter().enumerate() {
            if i + 1 == cells.len() {
                text.push_str(cell);
            } else {
                let pad = widths[i] - cell.chars().count() + 2;
                text.push_str(cell);
                text.extend(std::iter::repeat_n(' ', pad));
            }
        }
        writeln!(out, "{}", text.trim_end())
    };
    line(out, &header)?;
    for row in &rows {
        line(out, &row.each_ref().map(String::as_str))?;
    }
    if reply.more > 0 {
        writeln!(
            io::stderr(),
            "{} more; use --all or --limit to see them",
            reply.more
        )?;
    }
    Ok(())
}

/// The command as one line, shortened to [`COMMAND_WIDTH`] characters.
fn command(argv: &[String]) -> String {
    let text = argv.join(" ").replace(['\n', '\r', '\t'], " ");
    if text.chars().count() <= COMMAND_WIDTH {
        return text;
    }
    let mut short: String = text.chars().take(COMMAND_WIDTH - 1).collect();
    short.push('…');
    short
}
