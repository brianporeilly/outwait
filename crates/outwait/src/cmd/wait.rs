//! `outwait wait`.

use std::thread;
use std::time::{Duration, Instant};

use clap::Args;
use outwait_core::job::{JobDir, JobState};

use crate::Failure;
use crate::display::ColorChoice;
use crate::report::{Fired, Report};
use crate::units::parse_duration;

/// How often to look at the job's state while waiting.
const POLL: Duration = Duration::from_millis(100);

/// Options shared by `wait` and `run --wait`.
#[derive(Debug, Args)]
pub(crate) struct WaitOptions {
    /// Stop waiting after this long (for example 30s, 10m); exits with 124 if it passes.
    #[arg(long, value_name = "DURATION", value_parser = parse_duration)]
    timeout: Option<Duration>,
    /// How many of the last lines of output to include.
    #[arg(long, value_name = "N", default_value_t = 10)]
    tail: usize,
}

/// Wait until a job's command exits, then report how it ended.
///
/// Exits with the command's exit code, 128+N if signal N ended it, 127 if it couldn't start,
/// 124 on timeout and 125 if outwait failed.
#[derive(Debug, Args)]
pub(crate) struct WaitArgs {
    /// Job id, or a name for that name's latest job.
    id: String,
    #[command(flatten)]
    options: WaitOptions,
    /// Print one JSON object.
    #[arg(long)]
    pub(crate) json: bool,
}

pub(crate) fn wait(args: &WaitArgs) -> Result<u8, Failure> {
    wait_and_report(&super::find(&args.id)?, &args.options, args.json)
}

/// Waits up to a second for a job without leftovers to finish draining.
fn settle(dir: &JobDir) {
    let deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < deadline
        && matches!(dir.state(), Ok(JobState::Exited { draining: true, .. }))
    {
        thread::sleep(Duration::from_millis(5));
    }
}

/// Waits for the command's exit (not for the job to drain), then prints the report.
pub(crate) fn wait_and_report(
    dir: &JobDir,
    options: &WaitOptions,
    json: bool,
) -> Result<u8, Failure> {
    let deadline = options.timeout.map(|timeout| Instant::now() + timeout);
    let fired = loop {
        match dir.state()? {
            JobState::Exited { exit, draining } => {
                // Nothing was left behind, so the drain is a moment away; let it finish so the
                // report doesn't say "still draining" for a job that is simply over.
                if draining && exit.lingering.is_none() {
                    settle(dir);
                }
                break Fired::Exit;
            }
            JobState::Lost => break Fired::Lost,
            _ => {}
        }
        let now = Instant::now();
        if deadline.is_some_and(|deadline| now >= deadline) {
            break Fired::Timeout;
        }
        let pause = deadline.map_or(POLL, |deadline| POLL.min(deadline - now));
        thread::sleep(pause);
    };
    let report = Report::build(dir, Some(fired), Some(options.tail))?;
    let (mut out, mut err) = (std::io::stdout().lock(), std::io::stderr().lock());
    if json {
        report.print_json(&mut out)?;
    } else {
        report.print_human(&mut out, &mut err, ColorChoice::Auto.resolve(false))?;
    }
    Ok(report.wait_exit_code())
}
