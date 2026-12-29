//! All the jobs in a state directory: listing them, and removing old ones.

use std::fs;
use std::io;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use super::{JOBS_DIR, JobDir, JobError, JobState, fsutil};

/// Prefix of a job directory being removed. Ids start with a letter or digit, so no job has it.
const REMOVING: &str = ".removing-";

/// Starting jobs younger than this are never removed: their supervisor may still be coming up.
const ABANDONED_AFTER: Duration = Duration::from_secs(3600);

/// Every job in `state_dir`, in no particular order. Directories without a `meta.json` (being
/// created or removed) are skipped.
///
/// # Errors
///
/// [`JobError::Io`] if the jobs directory exists but can't be read.
pub fn list(state_dir: &Path) -> Result<Vec<JobDir>, JobError> {
    let jobs = state_dir.join(JOBS_DIR);
    let entries = match fs::read_dir(&jobs) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(JobError::io(&jobs)(error)),
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry.map_err(JobError::io(&jobs))?;
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let dir = JobDir::new(entry.path());
        if dir.file(super::files::META).is_file() {
            found.push(dir);
        }
    }
    Ok(found)
}

/// Disk space a job takes and when it last changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Usage {
    /// Total size of the job's files, in bytes.
    pub bytes: u64,
    /// The newest modification time of the job's files, in milliseconds since the Unix epoch.
    pub modified_unix_ms: u64,
}

impl JobDir {
    /// Adds up the job's files.
    ///
    /// # Errors
    ///
    /// [`JobError::Io`] if the directory can't be read. Files that disappear meanwhile are
    /// skipped.
    pub fn usage(&self) -> Result<Usage, JobError> {
        let mut usage = Usage {
            bytes: 0,
            modified_unix_ms: 0,
        };
        add_usage(self.path(), &mut usage)?;
        Ok(usage)
    }
}

fn add_usage(dir: &Path, usage: &mut Usage) -> Result<(), JobError> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(JobError::io(dir)(error)),
    };
    for entry in entries {
        let entry = entry.map_err(JobError::io(dir))?;
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if metadata.is_dir() {
            add_usage(&entry.path(), usage)?;
            continue;
        }
        usage.bytes += metadata.len();
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |since| {
                u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
            });
        usage.modified_unix_ms = usage.modified_unix_ms.max(modified);
    }
    Ok(())
}

/// Which jobs [`gc`] removes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct GcOptions {
    /// Remove only jobs that ended at least this long ago.
    pub older_than: Duration,
    /// Keep this many of the newest finished jobs of each name, however old. Jobs without a
    /// name, or named after their command, count as one name.
    pub keep: usize,
    /// Only report what would be removed.
    pub dry_run: bool,
}

impl GcOptions {
    /// Options with the given age and count.
    #[must_use]
    pub fn new(older_than: Duration, keep: usize, dry_run: bool) -> Self {
        Self {
            older_than,
            keep,
            dry_run,
        }
    }
}

/// A job [`gc`] removed, or would have.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Removed {
    /// The job's id.
    pub id: String,
    /// The disk space it took.
    pub bytes: u64,
}

/// What [`gc`] did.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct GcReport {
    /// The jobs removed (or, with `dry_run`, to be removed), oldest first.
    pub removed: Vec<Removed>,
    /// How many jobs are left.
    pub kept: usize,
    /// Jobs that could not be read or removed, with the error. They are kept.
    pub failed: Vec<(String, JobError)>,
}

/// Removes finished jobs: those that exited and are fully drained, lost ones, and ones that
/// never started (after an hour). A job is removed if it ended at least
/// [`older_than`](GcOptions::older_than) ago and isn't among the
/// [`keep`](GcOptions::keep) newest of its name. Jobs still running or draining are never
/// removed.
///
/// A job is first renamed out of the way, so readers see it whole or not at all, then deleted.
///
/// # Errors
///
/// [`JobError::Io`] if the jobs directory can't be read. Errors about single jobs are in
/// [`GcReport::failed`].
pub fn gc(state_dir: &Path, options: &GcOptions) -> Result<GcReport, JobError> {
    let now = fsutil::now_unix_ms();
    let mut report = GcReport::default();
    // Leftovers of a removal that was interrupted.
    if !options.dry_run {
        remove_leftovers(&state_dir.join(JOBS_DIR));
    }
    let mut candidates = Vec::new();
    for dir in list(state_dir)? {
        let id = dir
            .path()
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        match finished(&dir, now) {
            Ok(Some(candidate)) => candidates.push((id, dir, candidate)),
            Ok(None) => report.kept += 1,
            Err(error) => {
                report.kept += 1;
                report.failed.push((id, error));
            }
        }
    }
    // Newest first, so the first `keep` of each name are the ones to keep.
    candidates.sort_by(|a, b| {
        b.2.created_unix_ms
            .cmp(&a.2.created_unix_ms)
            .then(b.0.cmp(&a.0))
    });
    let mut seen = std::collections::HashMap::<Option<String>, usize>::new();
    let cutoff =
        now.saturating_sub(u64::try_from(options.older_than.as_millis()).unwrap_or(u64::MAX));
    for (id, dir, candidate) in candidates {
        let newer = seen.entry(candidate.name.clone()).or_default();
        *newer += 1;
        let keep = *newer <= options.keep || candidate.ended_unix_ms > cutoff;
        if keep {
            report.kept += 1;
            continue;
        }
        let bytes = candidate.bytes;
        if !options.dry_run
            && let Err(error) = remove(&dir, &id)
        {
            report.kept += 1;
            report.failed.push((id, error));
            continue;
        }
        report.removed.push(Removed { id, bytes });
    }
    report.removed.reverse();
    Ok(report)
}

/// A finished job, as [`gc`] sees it.
struct Candidate {
    name: Option<String>,
    created_unix_ms: u64,
    ended_unix_ms: u64,
    bytes: u64,
}

/// `Some` if the job is over for good, with when it ended.
fn finished(dir: &JobDir, now: u64) -> Result<Option<Candidate>, JobError> {
    let meta = dir.meta()?;
    let usage = dir.usage()?;
    let ended_unix_ms = match dir.state()? {
        JobState::Exited {
            draining: false,
            exit,
        } => exit.ended_unix_ms.max(usage.modified_unix_ms),
        JobState::Lost => usage.modified_unix_ms,
        JobState::Starting
            if now.saturating_sub(usage.modified_unix_ms)
                >= u64::try_from(ABANDONED_AFTER.as_millis()).unwrap_or(u64::MAX) =>
        {
            usage.modified_unix_ms
        }
        _ => return Ok(None),
    };
    Ok(Some(Candidate {
        name: meta.name.filter(|_| !meta.name_from_command),
        created_unix_ms: meta.created_unix_ms,
        ended_unix_ms,
        bytes: usage.bytes,
    }))
}

/// Renames the job out of the way, then deletes it.
fn remove(dir: &JobDir, id: &str) -> Result<(), JobError> {
    let jobs = dir.path().parent().unwrap_or(dir.path());
    let doomed = jobs.join(format!("{REMOVING}{id}"));
    fs::rename(dir.path(), &doomed).map_err(JobError::io(dir.path()))?;
    fs::remove_dir_all(&doomed).map_err(JobError::io(&doomed))
}

/// Deletes what interrupted removals left behind; best effort.
fn remove_leftovers(jobs: &Path) {
    let Ok(entries) = fs::read_dir(jobs) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with(REMOVING) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}
