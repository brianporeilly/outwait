//! Reading the log, concurrently with the writer.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use super::LogError;
use super::format::{
    MAX_PAYLOAD, RECORD_HEADER_LEN, RecordHeader, SEGMENT_HEADER_LEN, Stream, corrupt,
    decode_segment_header, list_segments,
};

/// One record read from the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// Global offset of the record: a cursor that resumes at this record.
    pub offset: u64,
    /// Nanoseconds since the job started.
    pub ts_ns: u64,
    /// Where the bytes came from.
    pub stream: Stream,
    /// The bytes, exactly as recorded.
    pub payload: Vec<u8>,
}

impl Record {
    /// The global offset just past this record: a cursor that resumes after it.
    #[must_use]
    pub fn end(&self) -> u64 {
        self.offset + RECORD_HEADER_LEN + u64::try_from(self.payload.len()).unwrap_or(u64::MAX)
    }
}

/// An entry in a [`Batch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    /// A record.
    Record(Record),
    /// Records in `[from, to)` were deleted by the size cap.
    Omitted {
        /// First omitted global offset.
        from: u64,
        /// Global offset just past the omission.
        to: u64,
    },
}

/// The result of one [`LogReader::read`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Batch {
    /// Records and omissions, in log order.
    pub items: Vec<Item>,
    /// Cursor to pass to the next `read`.
    pub next: u64,
    /// The newest segment ends with a partly written record. While the job runs this means "not
    /// written yet"; after it ended, the supervisor died mid-write.
    pub incomplete_tail: bool,
}

/// Reads a log directory. Cheap to create; holds no open files between calls.
#[derive(Debug, Clone)]
pub struct LogReader {
    dir: PathBuf,
}

impl LogReader {
    /// A reader for the log in `dir`.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// Reads records from the first record boundary at or after `cursor`.
    ///
    /// Stops at the end of the log, or before the record that would take the payload total past
    /// `max_payload_bytes` (at least one record is always returned if one is available). Records
    /// with an unknown stream are skipped.
    ///
    /// # Errors
    ///
    /// [`LogError::Io`], or [`LogError::NotASegment`], [`LogError::UnsupportedVersion`] or
    /// [`LogError::Corrupt`] for a damaged log.
    pub fn read(&self, cursor: u64, max_payload_bytes: usize) -> Result<Batch, LogError> {
        let mut batch = Batch {
            items: Vec::new(),
            next: cursor,
            incomplete_tail: false,
        };
        let mut payload_total = 0usize;
        let segments = list_segments(&self.dir)?;
        let newest = segments.len().saturating_sub(1);

        for (index, (start, path)) in segments.iter().enumerate() {
            let is_newest = index == newest;
            let Some(mut segment) = SegmentFile::open(path, *start, is_newest)? else {
                batch.incomplete_tail = true;
                break;
            };
            if segment.end <= batch.next && !is_newest {
                continue;
            }
            if batch.next < *start {
                batch.items.push(Item::Omitted {
                    from: batch.next,
                    to: *start,
                });
                batch.next = *start;
            }
            let mut pos = *start;
            while pos < segment.end {
                if segment.end - pos < RECORD_HEADER_LEN {
                    return segment.incomplete(pos, is_newest, batch);
                }
                let header = segment.read_header()?;
                let len = usize::try_from(header.len).unwrap_or(usize::MAX);
                if len > MAX_PAYLOAD {
                    return Err(segment.corrupt(pos, "record is longer than the maximum"));
                }
                let record_end = pos + RECORD_HEADER_LEN + u64::from(header.len);
                if record_end > segment.end {
                    return segment.incomplete(pos, is_newest, batch);
                }
                let wanted = pos >= batch.next;
                let stream = Stream::from_byte(header.stream);
                let over_budget =
                    payload_total > 0 && payload_total.saturating_add(len) > max_payload_bytes;
                if wanted && stream.is_some() && over_budget {
                    return Ok(batch);
                }
                match stream.filter(|_| wanted) {
                    Some(stream) => {
                        let payload = segment.read_payload(len)?;
                        payload_total += len;
                        let record = Record {
                            offset: pos,
                            ts_ns: header.ts_ns,
                            stream,
                            payload,
                        };
                        batch.items.push(Item::Record(record));
                    }
                    None => segment.skip_payload(header.len)?,
                }
                if record_end > batch.next {
                    batch.next = record_end;
                }
                pos = record_end;
            }
        }
        Ok(batch)
    }
}

/// An open segment positioned at its first record.
struct SegmentFile {
    path: PathBuf,
    file: BufReader<File>,
    header_len: u64,
    start: u64,
    /// Global offset just past the segment's last byte.
    end: u64,
}

impl SegmentFile {
    /// Opens and checks a segment. `None` means the newest segment's header isn't fully written.
    fn open(path: &Path, start: u64, is_newest: bool) -> Result<Option<Self>, LogError> {
        let mut file = File::open(path).map_err(LogError::io(path))?;
        let size = file.metadata().map_err(LogError::io(path))?.len();
        if size < SEGMENT_HEADER_LEN {
            if is_newest {
                return Ok(None);
            }
            return Err(corrupt(path, 0, "segment is shorter than its header"));
        }
        let mut header = [0; 32];
        file.read_exact(&mut header).map_err(LogError::io(path))?;
        let header_len = decode_segment_header(&header, start, path)?;
        if size < header_len {
            return Err(corrupt(
                path,
                10,
                "segment is shorter than its header length",
            ));
        }
        file.seek(SeekFrom::Start(header_len))
            .map_err(LogError::io(path))?;
        Ok(Some(Self {
            path: path.into(),
            file: BufReader::with_capacity(64 << 10, file),
            header_len,
            start,
            end: start + (size - header_len),
        }))
    }

    fn read_header(&mut self) -> Result<RecordHeader, LogError> {
        let mut bytes = [0; 16];
        self.file
            .read_exact(&mut bytes)
            .map_err(LogError::io(&self.path))?;
        Ok(RecordHeader::decode(&bytes))
    }

    fn read_payload(&mut self, len: usize) -> Result<Vec<u8>, LogError> {
        let mut payload = vec![0; len];
        self.file
            .read_exact(&mut payload)
            .map_err(LogError::io(&self.path))?;
        Ok(payload)
    }

    fn skip_payload(&mut self, len: u32) -> Result<(), LogError> {
        self.file
            .seek_relative(i64::from(len))
            .map_err(LogError::io(&self.path))
    }

    /// A record runs past the end of the segment: fine at the tail of the newest segment.
    fn incomplete(&self, pos: u64, is_newest: bool, mut batch: Batch) -> Result<Batch, LogError> {
        if is_newest {
            batch.incomplete_tail = true;
            Ok(batch)
        } else {
            Err(self.corrupt(pos, "record runs past the end of a finished segment"))
        }
    }

    fn corrupt(&self, pos: u64, reason: &'static str) -> LogError {
        corrupt(&self.path, pos - self.start + self.header_len, reason)
    }
}
