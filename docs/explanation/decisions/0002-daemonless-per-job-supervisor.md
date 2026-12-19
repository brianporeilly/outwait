# 0002. Daemonless, one supervisor per job

- **Status:** Accepted
- **Date:** 2026-12-19

## Context

Jobs must outlive the CLI call that started them, the agent session and context compaction. Someone
must own the child's stdio, record its output and exit status, and be able to kill its process
tree. See the [design](../design.md#2-architecture-daemonless-one-supervisor-per-job).

## Decision

- No daemon. `outwait run` starts one detached **supervisor** per job, which owns the child and
  writes all state as files in the job directory. Readers (`wait`, `watch`, `read`, `status`) are
  independent processes that only read those files.
- The supervisor is started by **re-executing our own binary** (`outwait __supervise <job-dir>`)
  through `std::process::Command`, never by `fork()` without `exec()`.
- The child runs in its own process group. On Linux the supervisor is a child subreaper, so
  descendants that daemonize can still be found and killed.
- Liveness is an `flock` the supervisor holds on the job directory: lock free and no exit record
  means the job is `lost`.

## Alternatives considered

- **Daemon (as in pueue):** needs a socket protocol, versioning and lifecycle management, and is a
  single point of failure. Revisit only if a feature needs a central process (for example,
  cross-host jobs).
- **`fork()` in the CLI process:** unsafe once any thread exists, and hard to reason about in Rust.
- **Delegate to `systemd-run`:** Linux only; kept as an optional `--cgroup` mode.

## Consequences

State is inspectable with ordinary tools and survives crashes of any reader. Each job costs one
extra small process. Cross-process coordination happens only through the file system, so the job
directory layout and log format are versioned contracts.
