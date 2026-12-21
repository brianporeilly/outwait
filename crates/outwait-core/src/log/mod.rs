//! The output log: a job's recorded output in the
//! [version 1 format](https://github.com/brianporeilly/outwait/blob/main/docs/reference/log-format.md).
//!
//! The supervisor appends with [`LogWriter`]; any number of readers read concurrently with
//! [`LogReader`], resuming from cursors (global byte offsets of record boundaries).
//!
//! ```
//! use outwait_core::log::{Item, LogReader, LogWriter, Stream, WriterOptions};
//!
//! let dir = tempfile::tempdir()?;
//! let mut writer = LogWriter::create(dir.path(), WriterOptions::default())?;
//! writer.append(Stream::Stdout, 0, b"hello\n")?;
//! writer.append(Stream::Stderr, 1_000, b"oops\n")?;
//!
//! let batch = LogReader::new(dir.path()).read(0, usize::MAX)?;
//! let Item::Record(first) = &batch.items[0] else { unreachable!() };
//! assert_eq!(first.payload, b"hello\n");
//! assert_eq!(batch.items.len(), 2);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod format;
mod reader;
mod writer;

#[cfg(test)]
mod tests;

use std::io;
use std::path::{Path, PathBuf};

pub use format::{MAX_PAYLOAD, Stream};
pub use reader::{Batch, Item, LogReader, Record};
pub use writer::{LogWriter, WriterOptions};

/// An error reading or writing an output log.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum LogError {
    /// The file system refused an operation.
    #[error("cannot access {}: {source}", path.display())]
    Io {
        /// The file or directory involved.
        path: PathBuf,
        /// The underlying error.
        source: io::Error,
    },
    /// A file named like a segment doesn't start with the segment magic.
    #[error("{} is not an outwait log segment", path.display())]
    NotASegment {
        /// The file.
        path: PathBuf,
    },
    /// A segment uses a format version this build can't read.
    #[error("{} uses log format version {version}, which this outwait can't read", path.display())]
    UnsupportedVersion {
        /// The file.
        path: PathBuf,
        /// The version found in its header.
        version: u16,
    },
    /// A segment's contents contradict the format.
    #[error("{} is damaged at file position {position}: {reason}", path.display())]
    Corrupt {
        /// The file.
        path: PathBuf,
        /// Byte position in the file where the problem was found.
        position: u64,
        /// What is wrong.
        reason: &'static str,
    },
    /// [`LogWriter::create`] found an existing log.
    #[error("{} already contains a log", path.display())]
    AlreadyExists {
        /// The log directory.
        path: PathBuf,
    },
}

impl LogError {
    /// Stable `snake_case` code for JSON output.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Io { .. } => "log_io",
            Self::NotASegment { .. } => "log_not_a_segment",
            Self::UnsupportedVersion { .. } => "log_unsupported_version",
            Self::Corrupt { .. } => "log_corrupt",
            Self::AlreadyExists { .. } => "log_already_exists",
        }
    }

    pub(crate) fn io(path: impl Into<PathBuf>) -> impl FnOnce(io::Error) -> Self {
        let path = path.into();
        move |source| Self::Io { path, source }
    }
}

/// The newest segment file of the log in `dir`, if it has one.
#[cfg_attr(
    not(target_os = "macos"),
    expect(dead_code, reason = "used by the kqueue watcher")
)]
pub(crate) fn newest_segment(dir: &Path) -> Option<PathBuf> {
    format::list_segments(dir).ok()?.pop().map(|(_, path)| path)
}
