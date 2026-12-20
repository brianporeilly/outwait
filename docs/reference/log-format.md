# Output log format (version 1)

**Status:** accepted in [ADR 0010](../explanation/decisions/0010-output-log-format-v1.md).
Segments and records are implemented in `outwait_core::log`; the index (`.owidx`) isn't yet.

Byte-level specification of a job's output log. All integers are little-endian and unsigned.

## Files

Inside a job directory:

| Path | Contents |
| --- | --- |
| `log/<start>.owlog` | a log segment; `<start>` is its first global offset as 16 lowercase hex digits |
| `log/<start>.owidx` | the segment's index (advisory) |

Segments are ordered by `<start>`. The first segment always starts at 0 and is never deleted.

## Global offsets and cursors

The **global offset** of a record is the sum of the record sizes (header plus payload) of every
record written before it in the job, across all segments, deleted ones included. For a record at
file position `p` in a segment with header length `h` and start offset `s`, the global offset is
`s + (p - h)`.

A **cursor** is a global offset that falls on a record boundary. Readers accept a cursor and
resume at the first record at or after it. The total size of the log is the global offset just
past the last complete record.

## Segment header (32 bytes)

| Offset | Size | Field | Value |
| --- | --- | --- | --- |
| 0 | 8 | magic | `89 4F 57 4C 4F 47 0D 0A` (`\x89OWLOG\r\n`) |
| 8 | 2 | version | `1` |
| 10 | 2 | header length | `32`; readers skip to this offset to find the first record |
| 12 | 4 | reserved | `0` |
| 16 | 8 | start offset | global offset of the first record; equals `<start>` in the file name |
| 24 | 8 | reserved | `0` |

## Record

| Offset | Size | Field | Value |
| --- | --- | --- | --- |
| 0 | 8 | timestamp | nanoseconds since the job started, from a monotonic clock |
| 8 | 4 | length | payload length in bytes, at most 1 MiB (1,048,576) |
| 12 | 1 | stream | see below |
| 13 | 1 | flags | `0` (reserved) |
| 14 | 2 | reserved | `0` |
| 16 | length | payload | raw bytes |

Timestamps never decrease within a job. The wall-clock start time is in the job's `meta.json`.

| Stream | Meaning |
| --- | --- |
| `0` | stdout |
| `1` | stderr |
| `2` | PTY output (stdout and stderr merged by the terminal) |
| `3` | `meta`: a UTF-8 JSON object written by the supervisor |
| other | reserved; readers skip the record |

## `meta` records

Each payload is a JSON object with a `kind` field. Readers ignore kinds they don't know.

| `kind` | Fields | Meaning |
| --- | --- | --- |
| `omitted` | `from`, `to` (global offsets) | segments covering `[from, to)` were deleted by the size cap |

## Writing rules

- Exactly one writer, the job's supervisor, appends to the newest segment.
- Each record is written with a single `write`/`writev` of header and payload.
- A new segment starts at a record boundary once the current one reaches the segment size
  (default 64 MiB).
- When the total size of the remaining segments exceeds the cap (default 1 GiB), the oldest
  segments other than the first are deleted until it fits, and an `omitted` record is written.
- The log is synced to disk before `exit.json` is written.

## Reading rules

- Read records in segment order. A gap between one segment's end and the next segment's start is
  an omission; report it.
- An incomplete record at the end of the newest segment is not yet written: stop and retry later.
  If the job has ended, report it as an incomplete tail.
- Skip records with an unknown stream, and honor the header-length field.
- Reject a segment whose magic, version or start offset doesn't match.

## Index (`.owidx`)

A 32-byte header like the segment header, with magic `89 4F 57 49 44 58 0D 0A` (`\x89OWIDX\r\n`)
and the segment's start offset, followed by 40-byte entries:

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 8 | global offset of a record boundary |
| 8 | 8 | that record's timestamp |
| 16 | 8 | newlines (`0x0A`) in stdout payloads before that offset, since the job started |
| 24 | 8 | newlines in stderr payloads before that offset |
| 32 | 8 | newlines in PTY payloads before that offset |

The writer appends an entry at the first record boundary after each 1 MiB of the segment. Readers
may use the index to find a line number or time, then scan forward. A missing, short or
inconsistent index is ignored and can be rebuilt by scanning.
