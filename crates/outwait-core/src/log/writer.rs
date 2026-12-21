//! Appending to the log. Only the job's supervisor writes.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use super::LogError;
use super::format::{
    MAX_PAYLOAD, RECORD_HEADER_LEN, RecordHeader, SEGMENT_HEADER_LEN, Stream,
    encode_segment_header, list_segments, segment_file_name,
};

/// Sizes that control segment rollover and retention.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WriterOptions {
    /// Start a new segment once the current one holds this many bytes of records.
    pub segment_size: u64,
    /// Delete the oldest segments, except the first, while the log is larger than this.
    pub max_log: u64,
}

impl Default for WriterOptions {
    /// 64 MiB segments and a 1 GiB cap, as in ADR 0010.
    fn default() -> Self {
        Self {
            segment_size: 64 << 20,
            max_log: 1 << 30,
        }
    }
}

/// Appends records to a log directory.
#[derive(Debug)]
pub struct LogWriter {
    dir: PathBuf,
    options: WriterOptions,
    file: File,
    /// Segments still on disk, oldest first; the last one is being written.
    segments: Vec<Segment>,
    /// Global offset just past the last record.
    end: u64,
    last_ts: u64,
    buf: Vec<u8>,
}

#[derive(Debug, Clone, Copy)]
struct Segment {
    start: u64,
    /// Bytes of records in the segment, excluding its header.
    len: u64,
}

impl LogWriter {
    /// Starts a new log in `dir`, creating the directory if needed.
    ///
    /// # Errors
    ///
    /// [`LogError::AlreadyExists`] if `dir` already holds segments, or [`LogError::Io`].
    pub fn create(dir: &Path, options: WriterOptions) -> Result<Self, LogError> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(LogError::io(dir))?;
        if !list_segments(dir)?.is_empty() {
            return Err(LogError::AlreadyExists { path: dir.into() });
        }
        Ok(Self {
            file: create_segment(dir, 0)?,
            dir: dir.into(),
            options,
            segments: vec![Segment { start: 0, len: 0 }],
            end: 0,
            last_ts: 0,
            buf: Vec::new(),
        })
    }

    /// The global offset just past the last record: the cursor a reader would resume from.
    #[must_use]
    pub fn end(&self) -> u64 {
        self.end
    }

    /// Appends `payload` from `stream`, splitting it into records of at most [`MAX_PAYLOAD`]
    /// bytes, then applies the size cap. Returns the global offset of the first record.
    ///
    /// `ts_ns` is nanoseconds since the job started; a timestamp earlier than the previous
    /// record's is raised to it, so timestamps never decrease.
    ///
    /// # Errors
    ///
    /// [`LogError::Io`] if a segment can't be written, created or deleted.
    pub fn append(&mut self, stream: Stream, ts_ns: u64, payload: &[u8]) -> Result<u64, LogError> {
        let first = self.end;
        if payload.is_empty() {
            self.write_record(stream, ts_ns, &[])?;
        }
        for chunk in payload.chunks(MAX_PAYLOAD) {
            self.write_record(stream, ts_ns, chunk)?;
        }
        self.enforce_cap()?;
        Ok(first)
    }

    /// Flushes the log to disk. The supervisor calls this before writing `exit.json`.
    ///
    /// # Errors
    ///
    /// [`LogError::Io`] if the file system reports a failure.
    pub fn sync(&mut self) -> Result<(), LogError> {
        let path = self.current_path();
        self.file.sync_all().map_err(LogError::io(path))
    }

    fn write_record(&mut self, stream: Stream, ts_ns: u64, chunk: &[u8]) -> Result<(), LogError> {
        if self.current().len >= self.options.segment_size {
            self.roll()?;
        }
        self.last_ts = self.last_ts.max(ts_ns);
        let len = u32::try_from(chunk.len()).expect("chunks are at most MAX_PAYLOAD bytes");
        let header = RecordHeader {
            ts_ns: self.last_ts,
            len,
            stream: stream.to_byte(),
        };
        self.buf.clear();
        self.buf.extend_from_slice(&header.encode());
        self.buf.extend_from_slice(chunk);
        // One write per record, so readers see whole records or a short tail, never a mix.
        let path = self.current_path();
        self.file.write_all(&self.buf).map_err(LogError::io(path))?;
        let size = RECORD_HEADER_LEN + u64::from(len);
        self.current_mut().len += size;
        self.end += size;
        Ok(())
    }

    fn roll(&mut self) -> Result<(), LogError> {
        self.file = create_segment(&self.dir, self.end)?;
        self.segments.push(Segment {
            start: self.end,
            len: 0,
        });
        Ok(())
    }

    /// Deletes the oldest segments after the first while over the cap, keeping the newest, and
    /// records what was dropped.
    fn enforce_cap(&mut self) -> Result<(), LogError> {
        let mut omitted: Option<(u64, u64)> = None;
        while self.total_size() > self.options.max_log && self.segments.len() > 2 {
            let segment = self.segments.remove(1);
            let path = self.dir.join(segment_file_name(segment.start));
            fs::remove_file(&path).map_err(LogError::io(path))?;
            let from = omitted.map_or(segment.start, |(from, _)| from);
            omitted = Some((from, segment.start + segment.len));
        }
        if let Some((from, to)) = omitted {
            let note = format!(r#"{{"kind":"omitted","from":{from},"to":{to}}}"#);
            self.write_record(Stream::Meta, self.last_ts, note.as_bytes())?;
        }
        Ok(())
    }

    fn total_size(&self) -> u64 {
        self.segments
            .iter()
            .map(|s| SEGMENT_HEADER_LEN + s.len)
            .sum()
    }

    fn current(&self) -> Segment {
        *self.segments.last().expect("a writer always has a segment")
    }

    fn current_mut(&mut self) -> &mut Segment {
        self.segments
            .last_mut()
            .expect("a writer always has a segment")
    }

    fn current_path(&self) -> PathBuf {
        self.dir.join(segment_file_name(self.current().start))
    }
}

fn create_segment(dir: &Path, start: u64) -> Result<File, LogError> {
    let path = dir.join(segment_file_name(start));
    let mut file = OpenOptions::new()
        .append(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .map_err(LogError::io(&path))?;
    file.write_all(&encode_segment_header(start))
        .map_err(LogError::io(&path))?;
    Ok(file)
}
