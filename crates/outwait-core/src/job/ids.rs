//! Job ids: `<name>-<n>` for named jobs, random characters otherwise. Short ids are random too.

use std::fs;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use super::JobError;
use super::fsutil;

/// Longest accepted `--name` or `--tag`.
pub const MAX_NAME_LEN: usize = 64;

/// Characters of random ids: lowercase letters and digits, without `i`, `l`, `o` and `u`.
const ALPHABET: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";
const RANDOM_ID_LEN: usize = 8;

/// Checks a job name: 1 to 64 ASCII letters, digits, `_`, `.` or `-`, starting with a letter or
/// digit.
///
/// # Errors
///
/// [`JobError::InvalidName`].
pub fn validate_name(name: &str) -> Result<(), JobError> {
    if well_formed(name) {
        Ok(())
    } else {
        Err(JobError::InvalidName { name: name.into() })
    }
}

/// Checks a tag, which follows the rules of [`validate_name`].
///
/// # Errors
///
/// [`JobError::InvalidTag`].
pub fn validate_tag(tag: &str) -> Result<(), JobError> {
    if well_formed(tag) {
        Ok(())
    } else {
        Err(JobError::InvalidTag { tag: tag.into() })
    }
}

fn well_formed(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_LEN
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// Creates a new, empty job directory in `jobs` and returns its id and path.
pub(crate) fn allocate(jobs: &Path, name: Option<&str>) -> Result<(String, PathBuf), JobError> {
    // Another process may take the id we picked; pick again.
    for _ in 0..100 {
        let id = match name {
            Some(name) => format!("{name}-{}", next_number(jobs, name)?),
            None => random_id(),
        };
        let path = jobs.join(&id);
        if fsutil::create_dir_new(&path)? {
            return Ok((id, path));
        }
    }
    Err(JobError::io(jobs)(std::io::Error::other(
        "could not pick an unused job id",
    )))
}

/// One more than the highest `n` of existing `<name>-<n>` jobs, starting at 1.
fn next_number(jobs: &Path, name: &str) -> Result<u64, JobError> {
    let highest = numbers(jobs, name)?.into_iter().max().unwrap_or(0);
    Ok(highest.saturating_add(1))
}

/// The ids of the `<name>-<n>` jobs, highest `n` first.
pub(crate) fn newest_first(jobs: &Path, name: &str) -> Result<Vec<String>, JobError> {
    if !jobs.exists() {
        return Ok(Vec::new());
    }
    let mut numbers = numbers(jobs, name)?;
    numbers.sort_unstable_by(|a, b| b.cmp(a));
    Ok(numbers.iter().map(|n| format!("{name}-{n}")).collect())
}

/// The `n` of the existing `<name>-<n>` jobs, in no particular order.
fn numbers(jobs: &Path, name: &str) -> Result<Vec<u64>, JobError> {
    let entries = fs::read_dir(jobs).map_err(JobError::io(jobs))?;
    let mut numbers = Vec::new();
    for entry in entries {
        let entry = entry.map_err(JobError::io(jobs))?;
        numbers.extend(
            entry
                .file_name()
                .to_str()
                .and_then(|file| number_of(file, name)),
        );
    }
    Ok(numbers)
}

/// `Some(n)` if `id` is `<name>-<n>`, with `n` written without leading zeros.
fn number_of(id: &str, name: &str) -> Option<u64> {
    let digits = id.strip_prefix(name)?.strip_prefix('-')?;
    let canonical = !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && !(digits.len() > 1 && digits.starts_with('0'));
    canonical.then(|| digits.parse().ok()).flatten()
}

/// 8 random characters.
pub(crate) fn random_id() -> String {
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u128(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos()),
    );
    hasher.write_u32(std::process::id());
    let mut bits = hasher.finish();
    let mut id = String::with_capacity(RANDOM_ID_LEN);
    for _ in 0..RANDOM_ID_LEN {
        id.push(char::from(
            ALPHABET[usize::try_from(bits % 32).unwrap_or(0)],
        ));
        bits /= 32;
    }
    id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for good in ["build", "b", "a.b-c_d", "Build2", &"x".repeat(MAX_NAME_LEN)] {
            assert!(validate_name(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "-x",
            ".x",
            "_x",
            "a b",
            "a/b",
            "é",
            &"x".repeat(MAX_NAME_LEN + 1),
        ] {
            assert!(validate_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn numbers_of_named_ids() {
        assert_eq!(number_of("build-1", "build"), Some(1));
        assert_eq!(number_of("build-42", "build"), Some(42));
        assert_eq!(number_of("build-01", "build"), None);
        assert_eq!(number_of("build-", "build"), None);
        assert_eq!(number_of("build-x", "build"), None);
        assert_eq!(number_of("builder-1", "build"), None);
        assert_eq!(number_of("build-1-2", "build"), None);
        assert_eq!(number_of("build-1-2", "build-1"), Some(2));
    }

    #[test]
    fn named_ids_count_up() {
        let jobs = tempfile::tempdir().unwrap();
        let first = allocate(jobs.path(), Some("build")).unwrap();
        let second = allocate(jobs.path(), Some("build")).unwrap();
        fs::create_dir(jobs.path().join("build-10")).unwrap();
        let third = allocate(jobs.path(), Some("build")).unwrap();
        assert_eq!(
            [first.0, second.0, third.0],
            ["build-1", "build-2", "build-11"]
        );
        assert!(second.1.is_dir());
    }

    #[test]
    fn jobs_of_a_name() {
        let none: [&str; 0] = [];
        let jobs = tempfile::tempdir().unwrap();
        assert_eq!(
            newest_first(&jobs.path().join("missing"), "build").unwrap(),
            none
        );
        assert_eq!(newest_first(jobs.path(), "build").unwrap(), none);
        for id in ["build-1", "build-3", "build-2", "builder-9", "build-1-7"] {
            fs::create_dir(jobs.path().join(id)).unwrap();
        }
        assert_eq!(
            newest_first(jobs.path(), "build").unwrap(),
            ["build-3", "build-2", "build-1"]
        );
        assert_eq!(newest_first(jobs.path(), "build-1").unwrap(), ["build-1-7"]);
    }

    #[test]
    fn random_ids_are_short_and_distinct() {
        let jobs = tempfile::tempdir().unwrap();
        let a = allocate(jobs.path(), None).unwrap().0;
        let b = allocate(jobs.path(), None).unwrap().0;
        assert_ne!(a, b);
        for id in [a, b] {
            assert_eq!(id.len(), RANDOM_ID_LEN);
            assert!(id.bytes().all(|byte| ALPHABET.contains(&byte)), "{id}");
        }
    }
}
