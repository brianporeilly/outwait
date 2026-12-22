//! Lines and totals from a job's output log, for `read`, `status` and `wait`.
//!
//! Records are chunks as the command wrote them; this module reassembles them into lines per
//! stream (stdout and stderr chunks interleave, and a line can span several records). Text is
//! returned exactly as recorded, without the trailing newline; normalizing escapes and `\r`
//! redraws is a separate step.

use std::collections::VecDeque;
use std::path::Path;

use crate::log::{Batch, Item, LogError, LogReader, Record, Stream};

/// How much payload to read from the log per call while scanning.
const SCAN_BATCH: usize = 1024 * 1024;

/// One line of output.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Line {
    /// Where it came from (`Stdout`, `Stderr` or `Pty`).
    pub stream: Stream,
    /// The bytes, without the trailing newline.
    pub text: Vec<u8>,
    /// When the line was completed (or last written to, if `partial`), in nanoseconds since the
    /// job started.
    pub ts_ns: u64,
    /// The line has no newline yet: the command is still writing it, the job ended without one,
    /// or a byte limit cut the read short.
    pub partial: bool,
    /// The cursor of the record that holds the line's first byte.
    pub start: u64,
    /// The cursor just past the record that holds the line's last byte: reading from here
    /// continues after this line (and whatever else that record held).
    pub end: u64,
}

/// Which streams to include.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Streams {
    /// Standard output (and terminal output).
    Out,
    /// Standard error.
    Err,
    /// Both, in the order they were written.
    #[default]
    Both,
}

impl Streams {
    /// Whether output from `stream` is selected (never [`Stream::Meta`]).
    #[must_use]
    pub fn includes(self, stream: Stream) -> bool {
        match (self, stream) {
            (_, Stream::Meta) => false,
            (Self::Both, _)
            | (Self::Out, Stream::Stdout | Stream::Pty)
            | (Self::Err, Stream::Stderr) => true,
            _ => false,
        }
    }
}

/// Per-stream totals. Terminal (`Pty`) output counts as `out`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Counts {
    /// Standard output (and terminal output).
    pub out: u64,
    /// Standard error.
    pub err: u64,
}

impl Counts {
    fn add(&mut self, stream: Stream, n: u64) {
        match stream {
            Stream::Stdout | Stream::Pty => self.out += n,
            Stream::Stderr => self.err += n,
            Stream::Meta => {}
        }
    }
}

/// Totals over a whole log, and its last lines.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Summary {
    /// Bytes of output per stream.
    pub bytes: Counts,
    /// Lines per stream, counting a final line without a newline.
    pub lines: Counts,
    /// Timestamp of the last output, if there was any.
    pub last_output_ns: Option<u64>,
    /// Cursor just past the end of the log.
    pub end: u64,
    /// Bytes of output deleted by the size cap.
    pub omitted_bytes: u64,
    /// The last lines asked for, oldest first.
    pub tail: Vec<Line>,
    /// The byte limit dropped lines that the line limit had room for.
    pub tail_truncated: bool,
}

/// How much of the end of the log [`summarize`] keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tail {
    /// At most this many lines.
    pub lines: usize,
    /// At most this many bytes of recorded text (`0` means no limit), but at least one line.
    pub bytes: usize,
}

impl Tail {
    /// No lines, only the totals.
    pub const NONE: Self = Self { lines: 0, bytes: 0 };
}

/// Reads the whole log in `log_dir` and returns its totals and its last lines from `streams`, as
/// many as `tail` allows. A log that doesn't exist yet reads as empty.
///
/// # Errors
///
/// Errors from [`LogReader::read`].
pub fn summarize(log_dir: &Path, tail: Tail, streams: Streams) -> Result<Summary, LogError> {
    let mut summary = Summary::default();
    let mut lines = Assembler::default();
    let mut kept: VecDeque<Line> = VecDeque::with_capacity(tail.lines.min(1024));
    let mut kept_bytes = 0;
    let mut truncated = false;
    let mut keep = |line: Line| {
        if !streams.includes(line.stream) || tail.lines == 0 {
            return;
        }
        if kept.len() == tail.lines
            && let Some(oldest) = kept.pop_front()
        {
            kept_bytes -= oldest.text.len();
        }
        kept_bytes += line.text.len();
        kept.push_back(line);
        while tail.bytes > 0 && kept_bytes > tail.bytes && kept.len() > 1 {
            if let Some(oldest) = kept.pop_front() {
                kept_bytes -= oldest.text.len();
                truncated = true;
            }
        }
        // Enough lines came after the ones dropped, so none is missing.
        truncated &= kept.len() < tail.lines;
    };
    let end = scan(log_dir, 0, |item| match item {
        Item::Record(record) => {
            if record.stream != Stream::Meta {
                let len = u64::try_from(record.payload.len()).unwrap_or(u64::MAX);
                #[expect(
                    clippy::naive_bytecount,
                    reason = "not worth a dependency until the index makes status cheap"
                )]
                let newlines = record.payload.iter().filter(|&&b| b == b'\n').count();
                summary.bytes.add(record.stream, len);
                summary
                    .lines
                    .add(record.stream, u64::try_from(newlines).unwrap_or(u64::MAX));
                summary.last_output_ns = Some(record.ts_ns);
            }
            lines.push(&record, &mut keep);
        }
        Item::Omitted { from, to } => summary.omitted_bytes += to - from,
    })?;
    lines.finish(&mut |line: Line| {
        summary.lines.add(line.stream, 1);
        keep(line);
    });
    summary.end = end;
    summary.tail = kept.into();
    summary.tail_truncated = truncated;
    Ok(summary)
}

/// What [`read`] returns.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Read {
    /// The lines, oldest first.
    pub lines: Vec<Line>,
    /// Cursor to pass as `since` to continue after what was read.
    pub next: u64,
    /// The byte limit stopped the read before the end of the log.
    pub truncated: bool,
    /// Bytes of output in the range read that the size cap deleted.
    pub omitted_bytes: u64,
}

/// Which part of the log [`read`] returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Range {
    /// Everything from the cursor, up to the byte limit.
    All,
    /// The first `n` lines from the cursor.
    Head(usize),
    /// The last `n` lines of the log after the cursor.
    Tail(usize),
}

/// Reads lines from `streams`, starting at cursor `since`.
///
/// With [`Range::All`], reading stops before the record that would take the output past
/// `max_bytes` (`0` means no limit), so `next` is exact and a cut line is marked `partial`;
/// reading again from `next` continues where it stopped. With [`Range::Head`], `next` points
/// past the record holding the last line returned. With [`Range::Tail`], the whole log is read,
/// `next` is its end, and `max_bytes` drops the oldest of the lines kept.
///
/// # Errors
///
/// Errors from [`LogReader::read`].
pub fn read(
    log_dir: &Path,
    since: u64,
    range: Range,
    streams: Streams,
    max_bytes: usize,
) -> Result<Read, LogError> {
    match range {
        Range::All => read_all(log_dir, since, streams, max_bytes),
        Range::Head(n) => read_head(log_dir, since, n, streams),
        Range::Tail(n) => read_tail(log_dir, since, n, streams, max_bytes),
    }
}

fn read_all(
    log_dir: &Path,
    since: u64,
    streams: Streams,
    max_bytes: usize,
) -> Result<Read, LogError> {
    let reader = LogReader::new(log_dir);
    let budget = if max_bytes == 0 {
        usize::MAX
    } else {
        max_bytes
    };
    let mut out = Read {
        next: since,
        ..Read::default()
    };
    let mut lines = Assembler::default();
    let mut used = 0usize;
    while let Some(batch) = read_batch(&reader, out.next, SCAN_BATCH)? {
        if batch.items.is_empty() {
            break;
        }
        for item in batch.items {
            match item {
                Item::Record(record) => {
                    // Only output from the requested streams counts against the limit.
                    let counted = if streams.includes(record.stream) {
                        record.payload.len()
                    } else {
                        0
                    };
                    if used > 0 && used.saturating_add(counted) > budget {
                        out.truncated = true;
                        break;
                    }
                    used = used.saturating_add(counted);
                    out.next = record.end();
                    lines.push(&record, &mut |line| {
                        if streams.includes(line.stream) {
                            out.lines.push(line);
                        }
                    });
                }
                Item::Omitted { from, to } => {
                    out.omitted_bytes += to - from;
                    out.next = to;
                }
            }
        }
        if out.truncated || used >= budget {
            // Is there more after what was read?
            out.truncated = out.truncated
                || read_batch(&reader, out.next, 1)?.is_some_and(|b| !b.items.is_empty());
            break;
        }
        out.next = batch.next.max(out.next);
    }
    lines.finish(&mut |line| {
        if streams.includes(line.stream) {
            out.lines.push(line);
        }
    });
    Ok(out)
}

fn read_head(log_dir: &Path, since: u64, n: usize, streams: Streams) -> Result<Read, LogError> {
    let reader = LogReader::new(log_dir);
    let mut out = Read {
        next: since,
        ..Read::default()
    };
    let mut lines = Assembler::default();
    'outer: while out.lines.len() < n {
        let Some(batch) = read_batch(&reader, out.next, SCAN_BATCH)? else {
            break;
        };
        if batch.items.is_empty() {
            break;
        }
        for item in batch.items {
            match item {
                Item::Record(record) => {
                    out.next = record.end();
                    lines.push(&record, &mut |line| {
                        if streams.includes(line.stream) && out.lines.len() < n {
                            out.lines.push(line);
                        }
                    });
                    if out.lines.len() >= n {
                        break 'outer;
                    }
                }
                Item::Omitted { from, to } => {
                    out.omitted_bytes += to - from;
                    out.next = to;
                }
            }
        }
        out.next = batch.next.max(out.next);
    }
    if out.lines.len() < n {
        lines.finish(&mut |line| {
            if streams.includes(line.stream) && out.lines.len() < n {
                out.lines.push(line);
            }
        });
    }
    Ok(out)
}

fn read_tail(
    log_dir: &Path,
    since: u64,
    n: usize,
    streams: Streams,
    max_bytes: usize,
) -> Result<Read, LogError> {
    let mut kept: VecDeque<Line> = VecDeque::new();
    let mut omitted_bytes = 0;
    let mut lines = Assembler::default();
    let mut keep = |line: Line| {
        if streams.includes(line.stream) && n > 0 {
            if kept.len() == n {
                kept.pop_front();
            }
            kept.push_back(line);
        }
    };
    let next = scan(log_dir, since, |item| match item {
        Item::Record(record) => lines.push(&record, &mut keep),
        Item::Omitted { from, to } => omitted_bytes += to - from,
    })?;
    lines.finish(&mut keep);
    let mut truncated = false;
    if max_bytes > 0 {
        let mut used = 0usize;
        let mut first = kept.len();
        for (i, line) in kept.iter().enumerate().rev() {
            used = used.saturating_add(line.text.len());
            if used > max_bytes && i + 1 < kept.len() {
                truncated = true;
                break;
            }
            first = i;
        }
        kept.drain(..first);
    }
    Ok(Read {
        lines: kept.into(),
        next,
        truncated,
        omitted_bytes,
    })
}

/// Calls `visit` for every item from `since` to the end; returns the end cursor.
fn scan(log_dir: &Path, since: u64, mut visit: impl FnMut(Item)) -> Result<u64, LogError> {
    let reader = LogReader::new(log_dir);
    let mut cursor = since;
    while let Some(batch) = read_batch(&reader, cursor, SCAN_BATCH)? {
        if batch.items.is_empty() {
            break;
        }
        cursor = batch.next;
        batch.items.into_iter().for_each(&mut visit);
    }
    Ok(cursor)
}

/// Whether [`walk`] goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    Continue,
    Stop,
}

/// What [`walk`] read.
#[derive(Debug, Default)]
pub(crate) struct Walked {
    /// The end of what was read.
    pub(crate) next: u64,
    pub(crate) omitted_bytes: u64,
}

/// Calls `visit` for each line of `streams` from `since`, unfinished ones last, until it says
/// to stop. Its second argument is where the earliest line starts, if any, that began on
/// another stream and isn't complete yet.
pub(crate) fn walk(
    log_dir: &Path,
    since: u64,
    streams: Streams,
    mut visit: impl FnMut(Line, Option<u64>) -> Step,
) -> Result<Walked, LogError> {
    let reader = LogReader::new(log_dir);
    let mut walked = Walked {
        next: since,
        omitted_bytes: 0,
    };
    let mut lines = Assembler::default();
    let mut step = Step::Continue;
    while let Some(batch) = read_batch(&reader, walked.next, SCAN_BATCH)? {
        if batch.items.is_empty() {
            break;
        }
        for item in batch.items {
            match item {
                Item::Record(record) => {
                    walked.next = record.end();
                    if !streams.includes(record.stream) {
                        continue;
                    }
                    let unfinished = lines.earliest_except(record.stream);
                    lines.push(&record, &mut |line| {
                        if step == Step::Continue {
                            step = visit(line, unfinished);
                        }
                    });
                    if step == Step::Stop {
                        return Ok(walked);
                    }
                }
                Item::Omitted { from, to } => {
                    walked.omitted_bytes += to - from;
                    walked.next = to;
                }
            }
        }
        walked.next = batch.next.max(walked.next);
    }
    let mut rest = VecDeque::from(lines.partials());
    while let Some(line) = rest.pop_front() {
        let unfinished = rest.iter().map(|line| line.start).min();
        if visit(line, unfinished) == Step::Stop {
            break;
        }
    }
    Ok(walked)
}

/// Follows a log as it grows: each [`Follower::poll`] reads what was added since the last one
/// and emits the lines it completed.
#[derive(Debug)]
pub struct Follower {
    reader: LogReader,
    cursor: u64,
    lines: Assembler,
}

impl Follower {
    /// Starts following the log in `log_dir` at `since` (0: the start). A cursor in the middle
    /// of a line makes the first line a fragment.
    #[must_use]
    pub fn new(log_dir: &Path, since: u64) -> Self {
        Self {
            reader: LogReader::new(log_dir),
            cursor: since,
            lines: Assembler::default(),
        }
    }

    /// Reads everything added since the last poll and emits each line it completes, from every
    /// stream. Returns whether any output was read. A log that doesn't exist yet has none.
    ///
    /// # Errors
    ///
    /// Errors from [`LogReader::read`].
    pub fn poll(&mut self, mut emit: impl FnMut(Line)) -> Result<bool, LogError> {
        let mut any = false;
        while let Some(batch) = read_batch(&self.reader, self.cursor, SCAN_BATCH)? {
            if batch.items.is_empty() {
                break;
            }
            for item in batch.items {
                match item {
                    Item::Record(record) => {
                        any |= record.stream != Stream::Meta;
                        self.lines.push(&record, &mut emit);
                    }
                    Item::Omitted { .. } => {}
                }
            }
            self.cursor = batch.next;
        }
        Ok(any)
    }

    /// The lines read so far that have no newline yet, marked partial.
    #[must_use]
    pub fn partials(&self) -> Vec<Line> {
        self.lines.partials()
    }

    /// Where the next poll starts: the end of what has been read.
    #[must_use]
    pub fn cursor(&self) -> u64 {
        self.cursor
    }
}

/// One read; `None` if the log doesn't exist yet.
fn read_batch(reader: &LogReader, cursor: u64, budget: usize) -> Result<Option<Batch>, LogError> {
    match reader.read(cursor, budget) {
        Ok(batch) => Ok(Some(batch)),
        Err(LogError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// Reassembles lines per stream from records.
#[derive(Debug, Default)]
struct Assembler {
    /// Unfinished line per stream: stdout, stderr, pty.
    pending: [Option<Pending>; 3],
}

/// A line without its newline so far.
#[derive(Debug)]
struct Pending {
    text: Vec<u8>,
    ts_ns: u64,
    start: u64,
    end: u64,
}

impl Assembler {
    fn slot(stream: Stream) -> Option<usize> {
        match stream {
            Stream::Stdout => Some(0),
            Stream::Stderr => Some(1),
            Stream::Pty => Some(2),
            Stream::Meta => None,
        }
    }

    fn push(&mut self, record: &Record, emit: &mut impl FnMut(Line)) {
        let Some(slot) = Self::slot(record.stream) else {
            return;
        };
        let mut rest = record.payload.as_slice();
        while let Some(newline) = rest.iter().position(|&b| b == b'\n') {
            let (mut text, start) = self.pending[slot]
                .take()
                .map_or((Vec::new(), record.offset), |p| (p.text, p.start));
            text.extend_from_slice(&rest[..newline]);
            emit(Line {
                stream: record.stream,
                text,
                ts_ns: record.ts_ns,
                partial: false,
                start,
                end: record.end(),
            });
            rest = &rest[newline + 1..];
        }
        if !rest.is_empty() {
            let pending = self.pending[slot].get_or_insert_with(|| Pending {
                text: Vec::new(),
                ts_ns: 0,
                start: record.offset,
                end: 0,
            });
            pending.text.extend_from_slice(rest);
            pending.ts_ns = record.ts_ns;
            pending.end = record.end();
        }
    }

    /// Where the earliest unfinished line of the streams other than `stream` starts.
    fn earliest_except(&self, stream: Stream) -> Option<u64> {
        let slot = Self::slot(stream);
        self.pending
            .iter()
            .enumerate()
            .filter(|(i, _)| Some(*i) != slot)
            .filter_map(|(_, pending)| pending.as_ref().map(|pending| pending.start))
            .min()
    }

    /// The unfinished lines, marked partial, in timestamp order.
    fn partials(&self) -> Vec<Line> {
        let mut rest: Vec<Line> = self
            .pending
            .iter()
            .zip([Stream::Stdout, Stream::Stderr, Stream::Pty])
            .filter_map(|(pending, stream)| {
                pending.as_ref().map(|pending| Line {
                    stream,
                    text: pending.text.clone(),
                    ts_ns: pending.ts_ns,
                    partial: true,
                    start: pending.start,
                    end: pending.end,
                })
            })
            .collect();
        rest.sort_by_key(|line| line.ts_ns);
        rest
    }

    /// Emits unfinished lines as partial, in timestamp order.
    fn finish(self, emit: &mut impl FnMut(Line)) {
        self.partials().into_iter().for_each(emit);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log::{LogWriter, WriterOptions};

    fn log(chunks: &[(Stream, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let mut writer = LogWriter::create(dir.path(), WriterOptions::default()).unwrap();
        for (i, (stream, text)) in chunks.iter().enumerate() {
            writer
                .append(*stream, u64::try_from(i).unwrap() * 1000, text.as_bytes())
                .unwrap();
        }
        dir
    }

    fn texts(lines: &[Line]) -> Vec<(Stream, String, bool)> {
        lines
            .iter()
            .map(|l| {
                (
                    l.stream,
                    String::from_utf8(l.text.clone()).unwrap(),
                    l.partial,
                )
            })
            .collect()
    }

    use Stream::{Stderr as E, Stdout as O};

    #[test]
    fn follower_reads_what_was_added() {
        let dir = tempfile::tempdir().unwrap();
        let mut follower = Follower::new(dir.path(), 0);
        let mut seen = Vec::new();
        // No log yet.
        assert!(!follower.poll(|line| seen.push(line)).unwrap());

        let mut writer = LogWriter::create(dir.path(), WriterOptions::default()).unwrap();
        writer.append(O, 1, b"one\ntw").unwrap();
        writer.append(E, 2, b"err").unwrap();
        assert!(follower.poll(|line| seen.push(line)).unwrap());
        assert_eq!(texts(&seen), [(O, "one".into(), false)]);
        assert_eq!(
            texts(&follower.partials()),
            [(O, "tw".into(), true), (E, "err".into(), true)]
        );

        writer.append(O, 3, b"o\n").unwrap();
        seen.clear();
        assert!(follower.poll(|line| seen.push(line)).unwrap());
        assert_eq!(texts(&seen), [(O, "two".into(), false)]);
        // The cursor is past the record that ended the line.
        assert_eq!(seen[0].end, follower.cursor());
        assert_eq!(texts(&follower.partials()), [(E, "err".into(), true)]);

        seen.clear();
        assert!(!follower.poll(|line| seen.push(line)).unwrap());
        assert_eq!(seen, []);
    }

    #[test]
    fn reassembles_lines_per_stream() {
        let dir = log(&[(O, "a1\na"), (E, "e1\ne"), (O, "2\n"), (E, "2"), (O, "\n")]);
        let read = read(dir.path(), 0, Range::All, Streams::Both, 0).unwrap();
        assert_eq!(
            texts(&read.lines),
            [
                (O, "a1".into(), false),
                (E, "e1".into(), false),
                (O, "a2".into(), false),
                (O, String::new(), false),
                (E, "e2".into(), true),
            ]
        );
        assert!(!read.truncated);
    }

    #[test]
    fn filters_streams() {
        let dir = log(&[(O, "out\n"), (E, "err\n")]);
        let only_err = read(dir.path(), 0, Range::All, Streams::Err, 0).unwrap();
        assert_eq!(texts(&only_err.lines), [(E, "err".into(), false)]);
    }

    #[test]
    fn heads_and_tails() {
        let dir = log(&[(O, "1\n2\n3\n"), (O, "4\n5\n")]);
        let head = read(dir.path(), 0, Range::Head(2), Streams::Both, 0).unwrap();
        assert_eq!(texts(&head.lines).len(), 2);
        assert_eq!(head.lines[1].text, b"2");
        let tail = read(dir.path(), 0, Range::Tail(2), Streams::Both, 0).unwrap();
        assert_eq!(
            tail.lines
                .iter()
                .map(|l| l.text.clone())
                .collect::<Vec<_>>(),
            [b"4", b"5"]
        );
        let summary = summarize(dir.path(), Tail::NONE, Streams::Both).unwrap();
        assert_eq!(tail.next, summary.end);
    }

    #[test]
    fn pages_with_a_byte_limit_without_losing_or_repeating_output() {
        let dir = log(&[
            (O, "aaaa\n"),
            (O, "bb"),
            (O, "bb\n"),
            (E, "c\n"),
            (O, "dddd\n"),
        ]);
        let mut cursor = 0;
        let mut pages = Vec::new();
        loop {
            let page = read(dir.path(), cursor, Range::All, Streams::Both, 6).unwrap();
            pages.push(texts(&page.lines));
            cursor = page.next;
            if !page.truncated {
                break;
            }
        }
        let joined: Vec<String> = pages
            .iter()
            .flatten()
            .map(|(_, text, partial)| format!("{text}{}", if *partial { "" } else { "\n" }))
            .collect();
        assert_eq!(joined.concat(), "aaaa\nbbbb\nc\ndddd\n");
        assert!(pages.len() > 1, "{pages:?}");
    }

    #[test]
    fn tail_respects_the_byte_limit_but_keeps_one_line() {
        let dir = log(&[(O, "aaaa\nbbbb\ncccc\n")]);
        let tail = read(dir.path(), 0, Range::Tail(3), Streams::Both, 9).unwrap();
        assert_eq!(tail.lines.len(), 2);
        assert!(tail.truncated);
        let tiny = read(dir.path(), 0, Range::Tail(3), Streams::Both, 1).unwrap();
        assert_eq!(tiny.lines.len(), 1);
    }

    #[test]
    fn summarizes() {
        let dir = log(&[(O, "a\nb\n"), (E, "e"), (O, "c")]);
        let summary = summarize(dir.path(), Tail { lines: 2, bytes: 0 }, Streams::Both).unwrap();
        assert_eq!(summary.bytes, Counts { out: 5, err: 1 });
        assert_eq!(summary.lines, Counts { out: 3, err: 1 });
        assert_eq!(summary.last_output_ns, Some(2000));
        assert_eq!(
            texts(&summary.tail),
            [(E, "e".into(), true), (O, "c".into(), true)]
        );
    }

    #[test]
    fn summarize_limits_the_tail_by_bytes() {
        let dir = log(&[(O, "aaaaaaaa\nbb\ncc\ndd\n")]);
        let tail = |lines, bytes| {
            let summary = summarize(dir.path(), Tail { lines, bytes }, Streams::Both).unwrap();
            let texts = texts(&summary.tail).into_iter().map(|(_, text, _)| text);
            (texts.collect::<Vec<_>>().join(" "), summary.tail_truncated)
        };
        assert_eq!(tail(usize::MAX, 0), ("aaaaaaaa bb cc dd".into(), false));
        assert_eq!(tail(4, 14), ("aaaaaaaa bb cc dd".into(), false));
        assert_eq!(tail(4, 13), ("bb cc dd".into(), true));
        assert_eq!(tail(4, 1), ("dd".into(), true));
        // The first line was over the limit, but wasn't asked for in the end.
        assert_eq!(tail(3, 9), ("bb cc dd".into(), false));
    }

    #[test]
    fn a_missing_log_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("log");
        assert_eq!(
            summarize(&missing, Tail { lines: 5, bytes: 0 }, Streams::Both).unwrap(),
            Summary::default()
        );
        assert_eq!(
            read(&missing, 0, Range::All, Streams::Both, 0).unwrap(),
            Read::default()
        );
    }
}
