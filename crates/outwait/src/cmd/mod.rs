//! One module per subcommand.

pub(crate) mod gc;
pub(crate) mod kill;
pub(crate) mod ls;
pub(crate) mod read;
pub(crate) mod run;
pub(crate) mod status;
pub(crate) mod wait;
pub(crate) mod watch;

use outwait_core::job::{self, JobDir};

use crate::Failure;

/// Finds a job by id or name in the state directory.
pub(crate) fn find(id: &str) -> Result<JobDir, Failure> {
    Ok(job::find(&job::state_dir()?, id)?)
}
