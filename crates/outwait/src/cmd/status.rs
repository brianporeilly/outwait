//! `outwait status`.

use clap::Args;

use crate::Failure;
use crate::report::Report;

/// Report a job's state, exit, sizes and timings, without its output.
#[derive(Debug, Args)]
pub(crate) struct StatusArgs {
    /// Job id, the start of a short id, or a name for that name's latest job, in this project first.
    id: String,
    /// Print one JSON object.
    #[arg(long)]
    pub(crate) json: bool,
}

pub(crate) fn status(args: &StatusArgs) -> Result<u8, Failure> {
    let report = Report::build(&super::find_from_here(&args.id, args.json)?, None, None)?;
    let (mut out, mut err) = (std::io::stdout().lock(), std::io::stderr().lock());
    if args.json {
        report.print_json(&mut out)?;
    } else {
        report.print_human(&mut out, &mut err, false)?;
    }
    Ok(crate::exit::SUCCESS)
}
