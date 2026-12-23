//! One module per subcommand.

pub(crate) mod gc;
pub(crate) mod kill;
pub(crate) mod ls;
pub(crate) mod read;
pub(crate) mod run;
pub(crate) mod status;
pub(crate) mod suggest;
pub(crate) mod wait;
mod wait_outside;
pub(crate) mod watch;

use outwait_core::job::{self, JobDir};

use crate::Failure;

/// Parses a `--tag`.
fn parse_tag(text: &str) -> Result<String, job::JobError> {
    job::validate_tag(text).map(|()| text.to_owned())
}

/// Finds a job by id or name in the state directory.
pub(crate) fn find(id: &str) -> Result<JobDir, Failure> {
    Ok(job::find(&job::state_dir()?, id)?)
}
