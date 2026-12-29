//! `outwait kill`.

use std::io::{self, Write};
use std::thread;
use std::time::Duration;

use clap::Args;
use outwait_core::job::{self, JobDir, JobState, KillOptions, LostCommand, Signal};
use serde::Serialize;

use crate::units::parse_duration;
use crate::{ErrorBody, Failure};

/// Stop every process of a job: the command, or what it left behind after exiting.
///
/// Sends SIGNAL, waits up to GRACE, then sends SIGKILL to anything left. Exits with 1 if
/// processes survive even that.
#[derive(Debug, Args)]
pub(crate) struct KillArgs {
    /// Job id, the start of a short id, or a name for that name's latest job in this project.
    #[arg(required_unless_present = "tag")]
    id: Option<String>,
    /// Stop every running job with this tag, and what finished ones left behind.
    #[arg(long, value_name = "TAG", conflicts_with = "id", value_parser = super::parse_tag)]
    tag: Option<String>,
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

/// What stopping one job did.
#[derive(Debug, Serialize)]
struct Stopped {
    id: String,
    signal: &'static str,
    signalled: Vec<u32>,
    escalated: Vec<u32>,
    remaining: Vec<u32>,
}

#[derive(Debug, Serialize)]
pub(crate) struct Reply {
    v: u32,
    #[serde(flatten)]
    stopped: Stopped,
}

/// The reply for `--tag`.
#[derive(Debug, Serialize)]
struct TagReply {
    v: u32,
    tag: String,
    /// The jobs that had something to stop.
    jobs: Vec<Stopped>,
    /// Jobs that couldn't be stopped because of an error.
    failed: Vec<FailedJob>,
    /// Lost jobs with processes that may not be theirs, left alone: see [`stop_tagged`].
    lost: Vec<String>,
}

#[derive(Debug, Serialize)]
struct FailedJob {
    id: String,
    error: ErrorBody,
}

/// Stops the job's processes.
pub(crate) fn stop(dir: &JobDir, signal: Signal, grace: Duration) -> Result<Reply, Failure> {
    let stopped = stop_processes(dir, &KillOptions::new(signal, grace))?;
    Ok(Reply { v: 1, stopped })
}

fn stop_processes(dir: &JobDir, options: &KillOptions) -> Result<Stopped, Failure> {
    let report = job::kill(dir, options)?;
    Ok(Stopped {
        id: dir.meta()?.id,
        signal: options.signal.name(),
        signalled: report.signalled,
        escalated: report.escalated,
        remaining: report.remaining,
    })
}

/// Stops the jobs tagged `tag` side by side, so one that takes the whole grace period doesn't hold
/// up the others.
///
/// Lost jobs are only named if it can't be confirmed that the processes found are theirs, because
/// another job or program may have their process ids by now: a risk to take for one job, not for a
/// whole list.
fn stop_tagged(tag: String, options: &KillOptions) -> Result<TagReply, Failure> {
    let mut reply = TagReply {
        v: 1,
        tag,
        jobs: Vec::new(),
        failed: Vec::new(),
        lost: Vec::new(),
    };
    let mut running = Vec::new();
    for dir in job::list(&job::state_dir()?)? {
        // A job removed meanwhile has nothing to stop.
        let Ok(meta) = dir.meta() else { continue };
        if !meta.tags.contains(&reply.tag) {
            continue;
        }
        match dir.state() {
            Ok(JobState::Lost) if matches!(dir.lost_command(), Ok(LostCommand::Unknown { .. })) => {
                reply.lost.push(meta.id);
            }
            // `kill` returns at once if the job is over.
            _ => running.push((meta.id, dir)),
        }
    }
    let results: Vec<_> = thread::scope(|scope| {
        let threads: Vec<_> = running
            .iter()
            .map(|(_, dir)| scope.spawn(|| stop_processes(dir, options)))
            .collect();
        threads
            .into_iter()
            .map(|thread| {
                thread.join().unwrap_or_else(|_| {
                    Err(io::Error::other("the thread stopping it crashed").into())
                })
            })
            .collect()
    });
    for ((id, _), result) in running.into_iter().zip(results) {
        match result {
            Ok(stopped) if stopped.signalled.is_empty() => {}
            Ok(stopped) => reply.jobs.push(stopped),
            Err(failure) => reply.failed.push(FailedJob {
                id,
                error: failure.into_body(),
            }),
        }
    }
    reply.jobs.sort_by(|a, b| a.id.cmp(&b.id));
    reply.failed.sort_by(|a, b| a.id.cmp(&b.id));
    reply.lost.sort();
    Ok(reply)
}

pub(crate) fn kill(args: &KillArgs) -> Result<u8, Failure> {
    let mut out = io::stdout().lock();
    if let Some(tag) = &args.tag {
        let reply = stop_tagged(tag.clone(), &KillOptions::new(args.signal, args.grace))?;
        if args.json {
            serde_json::to_writer(&mut out, &reply)?;
            writeln!(out)?;
        } else {
            print_tagged(&mut out, &reply)?;
        }
        return Ok(if !reply.failed.is_empty() {
            crate::exit::FAILURE
        } else if reply.jobs.iter().any(|job| !job.remaining.is_empty()) {
            crate::exit::REMAINING
        } else {
            crate::exit::SUCCESS
        });
    }
    let dir = super::find_to_stop(args.id.as_deref().unwrap_or_default())?;
    let reply = stop(&dir, args.signal, args.grace)?;
    if args.json {
        serde_json::to_writer(&mut out, &reply)?;
        writeln!(out)?;
    } else {
        print_stopped(&mut out, &reply.stopped)?;
    }
    Ok(if reply.stopped.remaining.is_empty() {
        crate::exit::SUCCESS
    } else {
        crate::exit::REMAINING
    })
}

fn print_tagged(out: &mut impl Write, reply: &TagReply) -> io::Result<()> {
    if reply.jobs.is_empty() && reply.failed.is_empty() {
        writeln!(out, "nothing to stop with tag {}", reply.tag)?;
    }
    for job in &reply.jobs {
        print_stopped(out, job)?;
    }
    for job in &reply.failed {
        writeln!(io::stderr(), "warning: {}: {}", job.id, job.error.message)?;
    }
    for id in &reply.lost {
        writeln!(
            io::stderr(),
            "warning: {id} lost its supervisor, and the processes found may not be its own, so they \
             were left alone; `ow kill {id}` stops them"
        )?;
    }
    Ok(())
}

fn print_stopped(out: &mut impl Write, stopped: &Stopped) -> io::Result<()> {
    let id = &stopped.id;
    if stopped.signalled.is_empty() {
        return writeln!(out, "{id}: nothing to stop");
    }
    let n = stopped.signalled.len();
    let processes = if n == 1 { "process" } else { "processes" };
    write!(out, "{id}: sent {} to {n} {processes}", stopped.signal)?;
    if !stopped.escalated.is_empty() {
        write!(out, "; {} needed SIGKILL", stopped.escalated.len())?;
    }
    writeln!(out)?;
    if !stopped.remaining.is_empty() {
        let pids: Vec<String> = stopped.remaining.iter().map(u32::to_string).collect();
        writeln!(
            io::stderr(),
            "warning: {id}: still running after SIGKILL: pid {}",
            pids.join(", ")
        )?;
    }
    Ok(())
}
