//! Small file helpers that keep job state private to the user (directories `0700`, files `0600`).

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

use super::JobError;

pub(crate) fn create_dir_all(path: &Path) -> Result<(), JobError> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(JobError::io(path))
}

/// Creates one directory; `Ok(false)` if it already exists.
pub(crate) fn create_dir_new(path: &Path) -> Result<bool, JobError> {
    match DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(JobError::io(path)(error)),
    }
}

pub(crate) fn create_new(path: &Path) -> Result<File, JobError> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(JobError::io(path))
}

pub(crate) fn open_append(path: &Path) -> Result<File, JobError> {
    OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(path)
        .map_err(JobError::io(path))
}

/// Writes `value` as one line of JSON, replacing `path` atomically, so readers never see a
/// partial file.
pub(crate) fn write_json_atomic(path: &Path, value: &impl Serialize) -> Result<(), JobError> {
    let mut bytes = serde_json::to_vec(value).map_err(JobError::json(path))?;
    bytes.push(b'\n');
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(JobError::io(&tmp))?;
    file.write_all(&bytes).map_err(JobError::io(&tmp))?;
    drop(file);
    fs::rename(&tmp, path).map_err(JobError::io(path))
}

/// Reads a JSON file, `Ok(None)` if it doesn't exist.
pub(crate) fn read_json<T: serde::de::DeserializeOwned>(
    path: &Path,
) -> Result<Option<T>, JobError> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(JobError::json(path)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(JobError::io(path)(error)),
    }
}

/// Milliseconds since the Unix epoch (0 if the clock is before 1970).
pub(crate) fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}
