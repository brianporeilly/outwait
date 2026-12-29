//! Finding a job by its id, its name or the start of its short id.

use std::path::{Path, PathBuf};

use super::{JOBS_DIR, JobDir, JobError, Meta, files, ids, store, validate_name};

/// The shortest start of a short id that is looked up.
pub const MIN_SHORT_ID_LEN: usize = 3;

/// The job that [`find_in`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Found {
    /// The job.
    pub dir: JobDir,
    /// Where the job runs, if it was found by a name or by the start of its short id, but wasn't
    /// started in the project.
    pub elsewhere: Option<String>,
}

/// Finds a job by id, by name, or by the start of its short id, in this order. A name means its newest
/// job: `build` finds `build-3` if that is the highest-numbered `build-<n>`.
///
/// # Errors
///
/// [`JobError::NotFound`], [`JobError::Ambiguous`], or [`JobError::Io`] reading the jobs directory.
pub fn find(state_dir: &Path, reference: &str) -> Result<JobDir, JobError> {
    lookup(state_dir, reference, None).map(|found| found.dir)
}

/// Like [`find`], but a name means its newest job that was started in `project`, or the newest one
/// anywhere if there is none.
///
/// # Errors
///
/// As for [`find`].
pub fn find_in(state_dir: &Path, reference: &str, project: &Path) -> Result<Found, JobError> {
    lookup(state_dir, reference, Some(project))
}

/// The project that `dir` is in: the closest directory upwards with a `.git`, or `dir` itself.
#[must_use]
pub fn project_of(dir: &Path) -> PathBuf {
    dir.ancestors()
        .find(|dir| dir.join(".git").exists())
        .unwrap_or(dir)
        .to_owned()
}

fn lookup(state_dir: &Path, reference: &str, project: Option<&Path>) -> Result<Found, JobError> {
    let not_found = || JobError::NotFound {
        id: reference.into(),
    };
    // Ids and names share one alphabet, which also keeps `..` and `/` out of paths.
    validate_name(reference).map_err(|_| not_found())?;
    let jobs = state_dir.join(JOBS_DIR);
    let exact = JobDir::new(jobs.join(reference));
    if exact.file(files::META).is_file() {
        return Ok(Found {
            dir: exact,
            elsewhere: None,
        });
    }
    let named: Vec<JobDir> = ids::newest_first(&jobs, reference)?
        .into_iter()
        .map(|id| JobDir::new(jobs.join(id)))
        .filter(|dir| dir.file(files::META).is_file())
        .collect();
    if let Some(newest) = named.first() {
        let Some(project) = project else {
            return Ok(Found {
                dir: newest.clone(),
                elsewhere: None,
            });
        };
        let here = named
            .iter()
            .find(|dir| dir.meta().is_ok_and(|meta| started_in(&meta, project)));
        return match here {
            Some(dir) => Ok(Found {
                dir: dir.clone(),
                elsewhere: None,
            }),
            None => Ok(Found {
                elsewhere: Some(newest.meta()?.cwd),
                dir: newest.clone(),
            }),
        };
    }
    let (dir, meta) = by_short_id(state_dir, reference)?.ok_or_else(not_found)?;
    let is_whole = meta.short_id() == Some(reference);
    let is_here = project.is_none_or(|project| started_in(&meta, project));
    Ok(Found {
        dir,
        elsewhere: (!is_whole && !is_here).then_some(meta.cwd),
    })
}

/// The only job whose short id starts with `start`.
fn by_short_id(state_dir: &Path, start: &str) -> Result<Option<(JobDir, Meta)>, JobError> {
    if start.len() < MIN_SHORT_ID_LEN {
        return Ok(None);
    }
    // A job that can't be read, or is removed meanwhile, can't be meant.
    let mut matching: Vec<(JobDir, Meta)> = store::list(state_dir)?
        .into_iter()
        .filter_map(|dir| dir.meta().ok().map(|meta| (dir, meta)))
        .filter(|(_, meta)| meta.short_id().is_some_and(|id| id.starts_with(start)))
        .collect();
    if matching.len() > 1 {
        matching.sort_by_key(|(_, meta)| std::cmp::Reverse(meta.created_unix_ms));
        return Err(JobError::Ambiguous {
            start: start.into(),
            matching: matching
                .iter()
                .map(|(_, meta)| {
                    let short_id = meta.short_id().unwrap_or_default();
                    if short_id == meta.id {
                        meta.id.clone()
                    } else {
                        format!("{short_id} ({})", meta.id)
                    }
                })
                .collect(),
        });
    }
    Ok(matching.pop())
}

/// Whether the job runs in `project` or was started from there.
fn started_in(meta: &Meta, project: &Path) -> bool {
    [Some(&meta.cwd), meta.started_from.as_ref()]
        .into_iter()
        .flatten()
        .map(Path::new)
        .any(|dir| {
            // `--cwd` may have been given through a symbolic link.
            dir.starts_with(project) || dir.canonicalize().is_ok_and(|dir| dir.starts_with(project))
        })
}

#[cfg(test)]
mod tests {
    use super::super::{JobSpec, create};
    use super::*;

    /// Creates a job that would run in `cwd`; returns its id and short id.
    fn job(state: &Path, name: Option<&str>, cwd: &str) -> (String, String) {
        let mut spec = JobSpec::new(["true"], cwd);
        spec.name = name.map(Into::into);
        let meta = create(state, &spec).unwrap().meta().unwrap();
        let short_id = meta.short_id().unwrap().to_owned();
        (meta.id, short_id)
    }

    /// Replaces the short id that a job has recorded.
    fn set_short_id(state: &Path, id: &str, short_id: Option<&str>) {
        let path = state.join(JOBS_DIR).join(id).join(files::META);
        let mut meta: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        meta["short_id"] = short_id.into();
        std::fs::write(&path, meta.to_string()).unwrap();
    }

    fn id_of(dir: &JobDir) -> String {
        dir.meta().unwrap().id
    }

    #[test]
    fn a_name_means_the_newest_job_in_the_project() {
        let state = tempfile::tempdir().unwrap();
        for cwd in ["/a/sub", "/a", "/b", "/ab"] {
            job(state.path(), Some("build"), cwd);
        }
        let found = |project: &str| {
            let found = find_in(state.path(), "build", Path::new(project)).unwrap();
            (id_of(&found.dir), found.elsewhere)
        };
        assert_eq!(found("/a"), ("build-2".into(), None));
        assert_eq!(found("/a/sub"), ("build-1".into(), None));
        assert_eq!(found("/b"), ("build-3".into(), None));
        assert_eq!(found("/c"), ("build-4".into(), Some("/ab".into())));
        assert_eq!(id_of(&find(state.path(), "build").unwrap()), "build-4");
        // An id is exact, wherever the job was started.
        let exact = find_in(state.path(), "build-3", Path::new("/a")).unwrap();
        assert_eq!(
            (id_of(&exact.dir), exact.elsewhere),
            ("build-3".into(), None)
        );
    }

    #[test]
    fn a_job_belongs_to_where_it_was_started_from_too() {
        let state = tempfile::tempdir().unwrap();
        let mut spec = JobSpec::new(["true"], "/tmp/out");
        spec.name = Some("build".into());
        spec.started_from = Some("/a/sub".into());
        create(state.path(), &spec).unwrap();
        for project in ["/a", "/tmp/out"] {
            let found = find_in(state.path(), "build", Path::new(project)).unwrap();
            assert_eq!(found.elsewhere, None, "{project}");
        }
    }

    #[test]
    fn the_start_of_a_short_id_is_enough() {
        let state = tempfile::tempdir().unwrap();
        let (id, _) = job(state.path(), Some("build"), "/a");
        let (other, _) = job(state.path(), Some("test"), "/b");
        set_short_id(state.path(), &id, Some("3f9a2c1b"));
        set_short_id(state.path(), &other, Some("3f97zzzz"));
        let by = |start: &str| find(state.path(), start).map(|dir| id_of(&dir));
        assert_eq!(by("3f9a").unwrap(), id);
        assert_eq!(by("3f97zzzz").unwrap(), other);
        assert!(matches!(by("3f"), Err(JobError::NotFound { .. })));
        assert!(matches!(by("3f9b"), Err(JobError::NotFound { .. })));
        let error = by("3f9").unwrap_err();
        assert_eq!(error.code(), "ambiguous_id");
        let message = error.to_string();
        assert!(message.contains("3f9a2c1b (build-1)"), "{message}");
        assert!(message.contains("3f97zzzz (test-1)"), "{message}");
        // Only the whole short id is exact.
        let elsewhere = |start: &str| {
            find_in(state.path(), start, Path::new("/a"))
                .unwrap()
                .elsewhere
        };
        assert_eq!(elsewhere("3f9a"), None);
        assert_eq!(elsewhere("3f97"), Some("/b".into()));
        assert_eq!(elsewhere("3f97zzzz"), None);
    }

    #[test]
    fn a_name_wins_over_the_start_of_a_short_id() {
        let state = tempfile::tempdir().unwrap();
        let (id, _) = job(state.path(), Some("build"), "/a");
        set_short_id(state.path(), &id, Some("test0000"));
        let (named, _) = job(state.path(), Some("test"), "/a");
        assert_eq!(id_of(&find(state.path(), "test").unwrap()), named);
        assert_eq!(id_of(&find(state.path(), "test0").unwrap()), id);
    }

    #[test]
    fn jobs_from_before_short_ids() {
        let state = tempfile::tempdir().unwrap();
        let (random, _) = job(state.path(), None, "/a");
        let (named, _) = job(state.path(), Some("build"), "/a");
        set_short_id(state.path(), &random, None);
        set_short_id(state.path(), &named, None);
        assert_eq!(id_of(&find(state.path(), &random[..6]).unwrap()), random);
        assert_eq!(
            find(state.path(), &named)
                .unwrap()
                .meta()
                .unwrap()
                .short_id(),
            None
        );
    }

    #[test]
    fn a_project_is_the_closest_repository() {
        let root = tempfile::tempdir().unwrap();
        let sub = root.path().join("repo/sub");
        std::fs::create_dir_all(&sub).unwrap();
        assert_eq!(project_of(&sub), sub);
        // A worktree has a file there.
        std::fs::write(root.path().join("repo/.git"), "gitdir: x").unwrap();
        assert_eq!(project_of(&sub), root.path().join("repo"));
    }
}
