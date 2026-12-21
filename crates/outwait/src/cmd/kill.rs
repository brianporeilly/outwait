//! `outwait kill`.

use std::io::Write;
use std::time::Duration;

use clap::Args;
use outwait_core::job::{self, KillOptions, Signal};
use serde::Serialize;

use crate::Failure;
use crate::units::parse_duration;

/// Stop every process of a job: the command, or what it left behind after exiting.
///
/// Sends SIGNAL, waits up to GRACE, then sends SIGKILL to anything left. Exits with 1 if
/// processes survive even that.
#[derive(Debug, Args)]
pub(crate) struct KillArgs {
    /// Job id, or a name for that name's latest job.
    id: String,
    /// First signal: TERM, INT, HUP or KILL.
    #[arg(long, default_value = "TERM")]
    signal: Signal,
    /// How long to wait after the first signal before SIGKILL.
    #[arg(long, value_name = "DURATION", default_value = "10s", value_parser = parse_duration)]
    grace: Duration,
    /// Print one JSON object.
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Debug, Serialize)]
struct Reply<'a> {
    v: u32,
    id: &'a str,
    signal: &'static str,
    signalled: &'a [u32],
    escalated: &'a [u32],
    remaining: &'a [u32],
}

pub(crate) fn kill(args: &KillArgs) -> Result<u8, Failure> {
    let dir = super::find(&args.id)?;
    let id = dir.meta()?.id;
    let report = job::kill(&dir, &KillOptions::new(args.signal, args.grace))?;
    let mut out = std::io::stdout().lock();
    if args.json {
        let reply = Reply {
            v: 1,
            id: &id,
            signal: args.signal.name(),
            signalled: &report.signalled,
            escalated: &report.escalated,
            remaining: &report.remaining,
        };
        serde_json::to_writer(&mut out, &reply)?;
        writeln!(out)?;
    } else if report.signalled.is_empty() {
        writeln!(out, "{id}: nothing to stop")?;
    } else {
        let n = report.signalled.len();
        let processes = if n == 1 { "process" } else { "processes" };
        write!(out, "{id}: sent {} to {n} {processes}", args.signal.name())?;
        if !report.escalated.is_empty() {
            write!(out, "; {} needed SIGKILL", report.escalated.len())?;
        }
        writeln!(out)?;
        if !report.remaining.is_empty() {
            let pids: Vec<String> = report.remaining.iter().map(u32::to_string).collect();
            writeln!(
                std::io::stderr(),
                "warning: still running after SIGKILL: pid {}",
                pids.join(", ")
            )?;
        }
    }
    Ok(if report.remaining.is_empty() {
        crate::exit::SUCCESS
    } else {
        crate::exit::REMAINING
    })
}
