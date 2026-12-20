# 0010. Output log format, version 1

- **Status:** Accepted
- **Date:** 2026-12-20

## Context

The supervisor records everything a job prints; any number of readers read it concurrently, often
while it grows. The design asks for: every byte kept, stdout and stderr in arrival order with
timestamps, cheap tails and resumable reads, line and time lookups on large logs, a disk cap that
keeps the start and the end, and safe behavior when the supervisor dies mid-write. The format is a
public contract (other tools and future versions read it), so it's decided before code.

## Decision

The exact layout is specified in the [output log format reference](../../reference/log-format.md).
In short:

- **Segmented, append-only binary log.** Output goes to `log/<start>.owlog` files in the job
  directory, where `<start>` is the segment's first global offset in 16 hex digits. Each segment
  starts with a 32-byte header (magic, version 1, header length, start offset).
- **Chunk records, not lines.** Each record is a 16-byte header (monotonic nanoseconds since job
  start, payload length, stream) followed by the raw bytes from one read. Streams are stdout,
  stderr, merged PTY output and supervisor `meta` records (JSON). Line splitting, normalization and
  search happen in readers.
- **Global offsets are cursors.** A cursor is the global byte offset of a record boundary, stable
  for the life of the job and unaffected by deleted segments.
- **Single writer, lock-free readers.** Only the supervisor writes, one `write` per record. A
  reader treats an incomplete record at the end as not yet written; once the job has ended, it
  reports the incomplete tail instead.
- **Head and tail retention.** New segments start at 64 MiB by default. When the log exceeds its
  cap (1 GiB by default), the supervisor deletes the oldest segments *except the first*, and writes
  a `meta` record saying which offsets were omitted. Readers report the gap.
- **Advisory index.** Each segment has a `.owidx` sidecar with an entry about every 1 MiB:
  global offset, timestamp and cumulative newline counts per stream. Readers use it for line and
  time lookups and fall back to scanning when it's missing or short; it can always be rebuilt.
- **Durability:** no `fsync` per record. The supervisor syncs the log before writing `exit.json`.
- **Forward compatibility:** readers skip unknown stream values and unknown `meta` kinds, and
  honor the header-length field. Any other change bumps the version.

## Alternatives considered

- **One growing file:** can't drop the middle under a disk cap without rewriting, and rewriting
  races with readers.
- **One record per line:** lines can be enormous or never end (progress bars), and splitting
  costs the writer CPU on every byte.
- **Text or JSON Lines:** needs escaping for arbitrary bytes and is slower to seek.
- **Separate files per stream:** loses the order between stdout and stderr.
- **SQLite:** a large dependency and a poor fit for streaming tails.
- **Per-record checksums:** local files with a single writer don't justify the cost; the reserved
  bytes leave room to add them in a later version.

## Consequences

- Readers need a small amount of logic to walk segments and handle gaps.
- Interleaving between stdout and stderr is exact at chunk granularity, as the supervisor received
  them, which is the best any observer can do.
- Line numbers are per stream. Combined views order records by offset and label each line with its
  stream.
- On power loss, output not yet synced can be lost; a crash of only the supervisor loses nothing
  already written.
