//! `outwait gc`.

use std::io::{self, Write};
use std::time::Duration;

use clap::Args;
use outwait_core::job::{self, GcOptions};
use serde::Serialize;

use crate::Failure;
use crate::units::{format_size, parse_duration};

/// Remove old finished jobs and their logs.
///
/// Removes jobs that are over (exited and drained, or lost) and ended at least `--older-than`
/// ago, except the `--keep` newest of each name. Running and draining jobs are never removed.
#[derive(Debug, Args)]
pub(crate) struct GcArgs {
    /// Remove jobs that ended at least this long ago.
    #[arg(long, value_name = "DURATION", value_parser = parse_duration, default_value = "7d")]
    older_than: Duration,
    /// Keep the N newest finished jobs of each name, however old (jobs without a name count as
    /// one name).
    #[arg(long, value_name = "N", default_value_t = 1)]
    keep: usize,
    /// Show what would be removed, without removing anything.
    #[arg(long, short = 'n')]
    dry_run: bool,
    /// Print one JSON object.
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Debug, Serialize)]
struct Reply {
    v: u32,
    dry_run: bool,
    removed: Vec<RemovedJob>,
    freed_bytes: u64,
    kept: usize,
    warnings: Vec<String>,
}

#[derive(Debug, Serialize)]
struct RemovedJob {
    id: String,
    bytes: u64,
}

pub(crate) fn gc(args: &GcArgs) -> Result<u8, Failure> {
    let options = GcOptions::new(args.older_than, args.keep, args.dry_run);
    let report = job::gc(&job::state_dir()?, &options)?;
    let removed: Vec<RemovedJob> = report
        .removed
        .into_iter()
        .map(|removed| RemovedJob {
            id: removed.id,
            bytes: removed.bytes,
        })
        .collect();
    let reply = Reply {
        v: 1,
        dry_run: args.dry_run,
        freed_bytes: removed.iter().map(|job| job.bytes).sum(),
        removed,
        kept: report.kept,
        warnings: report
            .failed
            .iter()
            .map(|(id, error)| format!("could not remove {id}: {error}"))
            .collect(),
    };
    let mut out = io::stdout().lock();
    if args.json {
        serde_json::to_writer(&mut out, &reply)?;
        writeln!(out)?;
    } else {
        let verb = if args.dry_run {
            "would remove"
        } else {
            "removed"
        };
        for job in &reply.removed {
            writeln!(out, "{verb} {} ({})", job.id, format_size(job.bytes))?;
        }
        let jobs = |n: usize| if n == 1 { "job" } else { "jobs" };
        writeln!(
            out,
            "{verb} {} {}, {}; kept {} {}",
            reply.removed.len(),
            jobs(reply.removed.len()),
            format_size(reply.freed_bytes),
            reply.kept,
            jobs(reply.kept),
        )?;
        let mut err = io::stderr().lock();
        for warning in &reply.warnings {
            writeln!(err, "warning: {warning}")?;
        }
    }
    if reply.warnings.is_empty() {
        Ok(crate::exit::SUCCESS)
    } else {
        Ok(crate::exit::FAILURE)
    }
}
