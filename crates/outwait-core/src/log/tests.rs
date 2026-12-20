use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use proptest::prelude::*;
use tempfile::TempDir;

use super::format::{
    RecordHeader, decode_segment_header, encode_segment_header, parse_segment_file_name,
    segment_file_name,
};
use super::*;

/// Options for tests: tiny segments, no cap.
fn small_segments(segment_size: u64) -> WriterOptions {
    WriterOptions {
        segment_size,
        max_log: u64::MAX,
    }
}

fn records(batch: &Batch) -> Vec<&Record> {
    batch
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Record(record) => Some(record),
            Item::Omitted { .. } => None,
        })
        .collect()
}

fn segment_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("dir exists")
        .map(|e| {
            e.expect("entry")
                .file_name()
                .into_string()
                .expect("utf-8 name")
        })
        .collect();
    names.sort();
    names
}

fn newest_segment(dir: &Path) -> PathBuf {
    dir.join(segment_names(dir).pop().expect("a segment exists"))
}

#[test]
fn record_header_round_trips() {
    let header = RecordHeader {
        ts_ns: 123_456_789_012,
        len: 1 << 20,
        stream: 2,
    };
    let bytes = header.encode();
    assert_eq!(bytes.len(), 16);
    assert_eq!(
        &bytes[13..],
        &[0, 0, 0],
        "flags and reserved bytes are zero"
    );
    assert_eq!(RecordHeader::decode(&bytes), header);
}

#[test]
fn segment_header_matches_the_spec() {
    let bytes = encode_segment_header(0x1234);
    assert_eq!(&bytes[0..8], b"\x89OWLOG\r\n");
    assert_eq!(&bytes[8..12], &[1, 0, 32, 0], "version 1, header length 32");
    assert_eq!(
        decode_segment_header(&bytes, 0x1234, Path::new("x")).expect("valid"),
        32
    );
    let err = decode_segment_header(&bytes, 0, Path::new("x")).expect_err("start mismatch");
    assert_eq!(err.code(), "log_corrupt");
}

#[test]
fn segment_file_names() {
    assert_eq!(segment_file_name(0), "0000000000000000.owlog");
    assert_eq!(segment_file_name(0xab), "00000000000000ab.owlog");
    assert_eq!(
        parse_segment_file_name("00000000000000ab.owlog"),
        Some(0xab)
    );
    for bad in [
        "00000000000000AB.owlog",
        "ab.owlog",
        "00000000000000ab.owidx",
        "readme",
    ] {
        assert_eq!(parse_segment_file_name(bad), None, "{bad}");
    }
}

#[test]
fn round_trips_streams_timestamps_and_offsets() {
    let dir = TempDir::new().expect("tempdir");
    let mut writer = LogWriter::create(dir.path(), WriterOptions::default()).expect("create");
    assert_eq!(
        writer.append(Stream::Stdout, 10, b"out\n").expect("append"),
        0
    );
    assert_eq!(
        writer.append(Stream::Stderr, 20, b"err\n").expect("append"),
        20
    );
    // An earlier timestamp is raised so timestamps never decrease.
    writer.append(Stream::Pty, 5, b"").expect("append");
    assert_eq!(writer.end(), 56);

    let batch = LogReader::new(dir.path())
        .read(0, usize::MAX)
        .expect("read");
    let got: Vec<_> = records(&batch)
        .iter()
        .map(|r| (r.offset, r.ts_ns, r.stream, r.payload.clone()))
        .collect();
    assert_eq!(
        got,
        vec![
            (0, 10, Stream::Stdout, b"out\n".to_vec()),
            (20, 20, Stream::Stderr, b"err\n".to_vec()),
            (40, 20, Stream::Pty, Vec::new()),
        ]
    );
    assert_eq!(batch.next, 56);
    assert!(!batch.incomplete_tail);
}

#[test]
fn create_refuses_an_existing_log() {
    let dir = TempDir::new().expect("tempdir");
    let _writer = LogWriter::create(dir.path(), WriterOptions::default()).expect("create");
    let err = LogWriter::create(dir.path(), WriterOptions::default()).expect_err("exists");
    assert_eq!(err.code(), "log_already_exists");
}

#[test]
fn splits_payloads_longer_than_the_maximum() {
    let dir = TempDir::new().expect("tempdir");
    let mut writer = LogWriter::create(dir.path(), WriterOptions::default()).expect("create");
    let payload = vec![7u8; MAX_PAYLOAD * 2 + 3];
    writer.append(Stream::Stdout, 0, &payload).expect("append");

    let batch = LogReader::new(dir.path())
        .read(0, usize::MAX)
        .expect("read");
    let lens: Vec<_> = records(&batch).iter().map(|r| r.payload.len()).collect();
    assert_eq!(lens, vec![MAX_PAYLOAD, MAX_PAYLOAD, 3]);
}

#[test]
fn rolls_segments_and_reads_across_them() {
    let dir = TempDir::new().expect("tempdir");
    let mut writer = LogWriter::create(dir.path(), small_segments(40)).expect("create");
    for i in 0..5u8 {
        writer
            .append(Stream::Stdout, u64::from(i), &[b'a' + i; 4])
            .expect("append");
    }
    // 20-byte records, 40-byte segments: two records per segment.
    assert_eq!(
        segment_names(dir.path()),
        [
            "0000000000000000.owlog",
            "0000000000000028.owlog",
            "0000000000000050.owlog"
        ]
    );
    let batch = LogReader::new(dir.path())
        .read(0, usize::MAX)
        .expect("read");
    let offsets: Vec<_> = records(&batch).iter().map(|r| r.offset).collect();
    assert_eq!(offsets, vec![0, 20, 40, 60, 80]);
    assert_eq!(batch.next, 100);
}

#[test]
fn cap_keeps_the_first_and_newest_segments_and_reports_the_gap() {
    let dir = TempDir::new().expect("tempdir");
    // 20-byte records, one per segment; each segment is 32 + 20 = 52 bytes on disk.
    let options = WriterOptions {
        segment_size: 20,
        max_log: 52 * 3,
    };
    let mut writer = LogWriter::create(dir.path(), options).expect("create");
    for i in 0..6u8 {
        writer
            .append(Stream::Stdout, u64::from(i), &[b'0' + i; 4])
            .expect("append");
    }

    let batch = LogReader::new(dir.path())
        .read(0, usize::MAX)
        .expect("read");
    let summary: Vec<String> = batch
        .items
        .iter()
        .map(|item| match item {
            Item::Record(r) => format!("{}:{}", r.offset, String::from_utf8_lossy(&r.payload)),
            Item::Omitted { from, to } => format!("omitted {from}..{to}"),
        })
        .collect();
    // Record 0 (first segment) survives, then a gap, then the newest segments. Each deletion is
    // also described by a meta note.
    assert_eq!(summary[0], "0:0000");
    assert!(summary[1].starts_with("omitted 20.."), "{summary:?}");
    let notes: Vec<String> = records(&batch)
        .iter()
        .filter(|r| r.stream == Stream::Meta)
        .map(|r| String::from_utf8(r.payload.clone()).expect("utf-8"))
        .collect();
    assert!(!notes.is_empty(), "{summary:?}");
    assert!(
        notes
            .iter()
            .all(|n| n.starts_with(r#"{"kind":"omitted","from":"#)),
        "{notes:?}"
    );
    let on_disk: u64 = segment_names(dir.path())
        .iter()
        .map(|n| fs::metadata(dir.path().join(n)).expect("metadata").len())
        .sum();
    assert!(
        on_disk <= 52 * 3 + 64,
        "cap respected apart from the note: {on_disk}"
    );
}

#[test]
fn resumes_from_cursors_including_ones_inside_a_record() {
    let dir = TempDir::new().expect("tempdir");
    let mut writer = LogWriter::create(dir.path(), small_segments(40)).expect("create");
    for i in 0..4u8 {
        writer
            .append(Stream::Stdout, 0, &[b'a' + i; 4])
            .expect("append");
    }
    let reader = LogReader::new(dir.path());
    let from_40 = reader.read(40, usize::MAX).expect("read");
    assert_eq!(
        records(&from_40)
            .iter()
            .map(|r| r.offset)
            .collect::<Vec<_>>(),
        vec![40, 60]
    );
    // A cursor in the middle of record 20 resumes at the next boundary.
    let from_25 = reader.read(25, usize::MAX).expect("read");
    assert_eq!(records(&from_25)[0].offset, 40);
    // At or past the end: nothing, and the cursor stays put.
    let at_end = reader.read(80, usize::MAX).expect("read");
    assert_eq!(at_end.items, Vec::new());
    assert_eq!(at_end.next, 80);
}

#[test]
fn a_partly_written_record_is_not_yet_written() {
    let dir = TempDir::new().expect("tempdir");
    let mut writer = LogWriter::create(dir.path(), WriterOptions::default()).expect("create");
    writer.append(Stream::Stdout, 0, b"done\n").expect("append");
    let header = RecordHeader {
        ts_ns: 1,
        len: 100,
        stream: 0,
    }
    .encode();
    let mut file = OpenOptions::new()
        .append(true)
        .open(newest_segment(dir.path()))
        .expect("open");
    file.write_all(&header).expect("write");
    file.write_all(b"only part of it").expect("write");

    let batch = LogReader::new(dir.path())
        .read(0, usize::MAX)
        .expect("read");
    assert_eq!(records(&batch).len(), 1);
    assert_eq!(batch.next, 21);
    assert!(batch.incomplete_tail);
}

#[test]
fn skips_records_with_unknown_streams() {
    let dir = TempDir::new().expect("tempdir");
    let mut writer = LogWriter::create(dir.path(), WriterOptions::default()).expect("create");
    writer.append(Stream::Stdout, 0, b"a").expect("append");
    let mut file = OpenOptions::new()
        .append(true)
        .open(newest_segment(dir.path()))
        .expect("open");
    file.write_all(
        &RecordHeader {
            ts_ns: 0,
            len: 2,
            stream: 9,
        }
        .encode(),
    )
    .expect("write");
    file.write_all(b"??").expect("write");
    drop(file);

    let batch = LogReader::new(dir.path())
        .read(0, usize::MAX)
        .expect("read");
    assert_eq!(records(&batch).len(), 1);
    assert_eq!(
        batch.next,
        17 + 18,
        "the unknown record is skipped but consumed"
    );
}

#[test]
fn rejects_damaged_segments() {
    let dir = TempDir::new().expect("tempdir");
    fs::write(dir.path().join(segment_file_name(0)), [0u8; 40]).expect("write");
    let err = LogReader::new(dir.path())
        .read(0, usize::MAX)
        .expect_err("bad magic");
    assert_eq!(err.code(), "log_not_a_segment");

    let mut header = encode_segment_header(0);
    header[8] = 2;
    fs::write(dir.path().join(segment_file_name(0)), header).expect("write");
    let err = LogReader::new(dir.path())
        .read(0, usize::MAX)
        .expect_err("version 2");
    assert_eq!(err.code(), "log_unsupported_version");
}

#[test]
fn respects_the_payload_budget_but_always_makes_progress() {
    let dir = TempDir::new().expect("tempdir");
    let mut writer = LogWriter::create(dir.path(), WriterOptions::default()).expect("create");
    for _ in 0..3 {
        writer.append(Stream::Stdout, 0, &[0; 10]).expect("append");
    }
    let reader = LogReader::new(dir.path());
    let first = reader.read(0, 1).expect("read");
    assert_eq!(
        records(&first).len(),
        1,
        "one record even though it exceeds the budget"
    );
    let next = reader.read(first.next, 20).expect("read");
    assert_eq!(records(&next).len(), 2);
}

#[derive(Debug, Clone)]
struct Append {
    stream: Stream,
    payload: Vec<u8>,
}

fn write_strategy() -> impl Strategy<Value = Append> {
    let stream = prop_oneof![
        Just(Stream::Stdout),
        Just(Stream::Stderr),
        Just(Stream::Pty)
    ];
    (stream, prop::collection::vec(any::<u8>(), 0..300))
        .prop_map(|(stream, payload)| Append { stream, payload })
}

proptest! {
    /// Whatever is written comes back in order, byte for byte, however the reads are chunked and
    /// however small the segments.
    #[test]
    fn everything_written_is_read_back(
        writes in prop::collection::vec(write_strategy(), 0..40),
        segment_size in 1u64..400,
        budget in 1usize..1000,
    ) {
        let dir = TempDir::new().expect("tempdir");
        let mut writer = LogWriter::create(dir.path(), small_segments(segment_size)).expect("create");
        for (ts, w) in (0u64..).zip(&writes) {
            writer.append(w.stream, ts, &w.payload).expect("append");
        }

        let reader = LogReader::new(dir.path());
        let mut cursor = 0;
        let mut got = Vec::new();
        loop {
            let batch = reader.read(cursor, budget).expect("read");
            prop_assert!(!batch.incomplete_tail);
            prop_assert!(batch.items.iter().all(|i| matches!(i, Item::Record(_))));
            if batch.items.is_empty() {
                prop_assert_eq!(batch.next, writer.end());
                break;
            }
            prop_assert!(batch.next > cursor, "progress");
            got.extend(records(&batch).into_iter().cloned());
            cursor = batch.next;
        }
        let expected: Vec<_> = writes.iter().map(|w| (w.stream, w.payload.clone())).collect();
        let actual: Vec<_> = got.iter().map(|r| (r.stream, r.payload.clone())).collect();
        prop_assert_eq!(actual, expected);
        prop_assert!(got.windows(2).all(|p| p[0].offset < p[1].offset && p[0].ts_ns <= p[1].ts_ns));
    }
}
