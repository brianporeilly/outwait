# 0009. Follow logs with inotify, kqueue and polling

- **Status:** Proposed
- **Date:** 2026-12-20

## Context

`wait` and `watch` must notice new output, new log segments and the job's exit soon after they
happen, without burning CPU while a job is quiet. Readers are separate processes that only read the
job directory ([ADR 0002](0002-daemonless-per-job-supervisor.md)), so they must learn about changes
from the file system. They watch at most a couple of directories per job; they never watch trees.

## Decision

Readers use a small `Follow` abstraction in `outwait-core`'s `sys` module with three backends:

- **Linux:** `inotify` through `rustix` (safe API). One watch on the job directory and one on its
  `log/` directory, for `IN_MODIFY`, `IN_CREATE`, `IN_MOVED_TO` and `IN_CLOSE_WRITE`. That covers
  appends to the active segment, new segments, and `exit.json` and `events.jsonl` appearing.
- **macOS:** `kqueue` through `rustix`: `EVFILT_VNODE` with `NOTE_WRITE | NOTE_EXTEND` on the
  active segment and `NOTE_WRITE` on both directories. `rustix::event::kevent` is `unsafe` (the
  watched descriptors must outlive the queue); the backend owns those descriptors, which makes the
  `// SAFETY:` argument local.
- **Polling:** used on other platforms, when the backend can't be set up (for example inotify
  watch limits), and when `OUTWAIT_POLL=1` is set (network file systems, tests). Intervals back off
  from 10 ms to 250 ms while nothing changes and reset on change.

Two rules make this robust:

1. **Events are hints, never truth.** After every wake-up the reader re-reads from its cursor and
   re-checks the directory. Missed, merged or spurious events cost latency, not correctness.
2. **Bounded sleep.** Even with a working backend, a reader never sleeps longer than 250 ms between
   checks, so a lost event (inotify queue overflow, an unusual file system) still makes progress.

## Alternatives considered

- **The `notify` crate (9.x):** a general tree watcher. It adds `mio`, `walkdir`, `log`,
  `xxhash-rust` and, on macOS, FSEvents bindings, runs its own thread and channel, and on macOS
  defaults to FSEvents, which coalesces events with a latency window. We need two directory watches
  and a file, with a bounded-sleep fallback anyway.
- **The supervisor pushes notifications** over a Unix socket or FIFO: lower latency, but the
  supervisor would have to manage reader connections, and readers would no longer be
  read-only file consumers, against ADR 0002.
- **Polling only:** simplest, but a fixed interval trades latency against CPU for every waiting
  agent. Kept as the fallback.

## Consequences

- `rustix` gains the `fs` (inotify) and `event` (kqueue) features; no other dependency.
- One `unsafe` call lives in `sys`, with a `// SAFETY:` comment and tests.
- Follow tests run twice: with the native backend and with `OUTWAIT_POLL=1`, so the fallback can't
  rot.
- Windows support will need another backend (or polling) when it comes.
