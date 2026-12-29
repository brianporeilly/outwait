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

use std::io::{self, Write};
use std::path::PathBuf;

use outwait_core::job::{self, Found, JobDir};

use crate::Failure;

/// Parses a `--tag`.
fn parse_tag(text: &str) -> Result<String, job::JobError> {
    job::validate_tag(text).map(|()| text.to_owned())
}

/// Finds a job by id, name or the start of its short id, wherever it was started.
pub(crate) fn find(id: &str) -> Result<JobDir, Failure> {
    Ok(job::find(&job::state_dir()?, id)?)
}

/// The project that this process was started in.
fn project() -> PathBuf {
    // The directory may be deleted by now. Jobs have absolute paths, so none is in `.`.
    std::env::current_dir().map_or_else(|_| PathBuf::from("."), |dir| job::project_of(&dir))
}

/// Like [`find`], but a name looks in the current project first. Says on stderr if the job was started
/// elsewhere, except for `json`, which may be read together with stderr.
fn find_from_here(id: &str, json: bool) -> Result<JobDir, Failure> {
    let Found { dir, elsewhere, .. } = job::find_in(&job::state_dir()?, id, &project())?;
    if let Some(cwd) = elsewhere.filter(|_| !json) {
        writeln!(
            io::stderr(),
            "note: this project has no job `{id}`; {} was started in {cwd}",
            dir.meta()?.id
        )?;
    }
    Ok(dir)
}

/// Like [`find`], but refuses a job of another project unless `id` is exact: it's too late to look at
/// the note once the job is stopped.
fn find_to_stop(id: &str) -> Result<JobDir, Failure> {
    let Found { dir, elsewhere, .. } = job::find_in(&job::state_dir()?, id, &project())?;
    let Some(cwd) = elsewhere else {
        return Ok(dir);
    };
    let found = dir.meta()?.id;
    Err(Failure {
        code: "job_elsewhere",
        message: format!(
            "this project has no job `{id}`. {found} was started in {cwd}; `ow kill {found}` stops it"
        ),
        exit: crate::exit::FAILURE,
        id: Some(found),
        unread: false,
    })
}
