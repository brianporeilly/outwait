//! Byte layout of segments and records, per docs/reference/log-format.md.

use std::fs;
use std::path::{Path, PathBuf};

use super::LogError;

/// Largest payload in one record. [`LogWriter::append`](super::LogWriter::append) splits longer
/// payloads.
pub const MAX_PAYLOAD: usize = 1 << 20;

pub(super) const MAGIC: [u8; 8] = *b"\x89OWLOG\r\n";
pub(super) const VERSION: u16 = 1;
pub(super) const SEGMENT_HEADER_LEN: u64 = 32;
pub(super) const RECORD_HEADER_LEN: u64 = 16;
const EXTENSION: &str = ".owlog";

/// Where a record's bytes came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stream {
    /// The job's standard output.
    Stdout,
    /// The job's standard error.
    Stderr,
    /// Terminal output, where the terminal merged stdout and stderr.
    Pty,
    /// A JSON object written by the supervisor, such as a note about omitted segments.
    Meta,
}

impl Stream {
    pub(super) fn to_byte(self) -> u8 {
        match self {
            Self::Stdout => 0,
            Self::Stderr => 1,
            Self::Pty => 2,
            Self::Meta => 3,
        }
    }

    pub(super) fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0 => Some(Self::Stdout),
            1 => Some(Self::Stderr),
            2 => Some(Self::Pty),
            3 => Some(Self::Meta),
            _ => None,
        }
    }
}

/// The fixed 16-byte header in front of every payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct RecordHeader {
    pub(super) ts_ns: u64,
    pub(super) len: u32,
    pub(super) stream: u8,
}

impl RecordHeader {
    pub(super) fn encode(self) -> [u8; 16] {
        let mut bytes = [0; 16];
        bytes[0..8].copy_from_slice(&self.ts_ns.to_le_bytes());
        bytes[8..12].copy_from_slice(&self.len.to_le_bytes());
        bytes[12] = self.stream;
        bytes
    }

    pub(super) fn decode(bytes: &[u8; 16]) -> Self {
        Self {
            ts_ns: u64::from_le_bytes(array(&bytes[0..8])),
            len: u32::from_le_bytes(array(&bytes[8..12])),
            stream: bytes[12],
        }
    }
}

pub(super) fn encode_segment_header(start: u64) -> [u8; 32] {
    let mut bytes = [0; 32];
    bytes[0..8].copy_from_slice(&MAGIC);
    bytes[8..10].copy_from_slice(&VERSION.to_le_bytes());
    bytes[10..12].copy_from_slice(&32u16.to_le_bytes());
    bytes[16..24].copy_from_slice(&start.to_le_bytes());
    bytes
}

/// Checks a segment header against the file name's start offset; returns the header length.
pub(super) fn decode_segment_header(
    bytes: &[u8; 32],
    expected_start: u64,
    path: &Path,
) -> Result<u64, LogError> {
    if bytes[0..8] != MAGIC {
        return Err(LogError::NotASegment { path: path.into() });
    }
    let version = u16::from_le_bytes(array(&bytes[8..10]));
    if version != VERSION {
        return Err(LogError::UnsupportedVersion {
            path: path.into(),
            version,
        });
    }
    let header_len = u64::from(u16::from_le_bytes(array(&bytes[10..12])));
    if header_len < SEGMENT_HEADER_LEN {
        return Err(corrupt(path, 10, "header length is too small"));
    }
    if u64::from_le_bytes(array(&bytes[16..24])) != expected_start {
        return Err(corrupt(
            path,
            16,
            "start offset doesn't match the file name",
        ));
    }
    Ok(header_len)
}

pub(super) fn segment_file_name(start: u64) -> String {
    format!("{start:016x}{EXTENSION}")
}

pub(super) fn parse_segment_file_name(name: &str) -> Option<u64> {
    let hex = name.strip_suffix(EXTENSION)?;
    let lower_hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    if hex.len() != 16 || !hex.bytes().all(lower_hex) {
        return None;
    }
    u64::from_str_radix(hex, 16).ok()
}

/// Segments in `dir`, ordered by start offset. Other files are ignored.
pub(super) fn list_segments(dir: &Path) -> Result<Vec<(u64, PathBuf)>, LogError> {
    let mut segments = Vec::new();
    for entry in fs::read_dir(dir).map_err(LogError::io(dir))? {
        let entry = entry.map_err(LogError::io(dir))?;
        if let Some(start) = entry.file_name().to_str().and_then(parse_segment_file_name) {
            segments.push((start, entry.path()));
        }
    }
    segments.sort_unstable_by_key(|(start, _)| *start);
    Ok(segments)
}

pub(super) fn corrupt(path: &Path, position: u64, reason: &'static str) -> LogError {
    LogError::Corrupt {
        path: path.into(),
        position,
        reason,
    }
}

fn array<const N: usize>(slice: &[u8]) -> [u8; N] {
    let mut out = [0; N];
    out.copy_from_slice(slice);
    out
}
