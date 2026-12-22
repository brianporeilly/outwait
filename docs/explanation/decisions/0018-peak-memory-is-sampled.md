# 0018. A job's peak memory is sampled

- **Status:** Accepted
- **Date:** 2026-12-22

## Context

Whoever sizes a container for agents, or decides how many jobs run at once, needs to know how much memory a
job used. When a command exits, the system reports CPU time for it and the processes it waited for, but the
peak memory only of the **largest single process**. A parallel build runs many processes at once, so that
figure can be several times too low.

## Decision

- **The supervisor samples** the resident memory of all the job's processes, added up: first after 100 ms,
  then at growing intervals, up to every second on Linux and every 5 seconds on macOS.
- **`peak_rss_bytes` is the larger** of the highest sample and the system's figure for the largest process.
  So a short job, or one with a single process, has an exact value.
- **CPU time is the system's**, from `wait4`: the command and the processes it waited for.
- **Recorded once, at the command's exit**, in `exit.json` and the `exited` event.

## Alternatives considered

- **Only the system's figure:** exact and free, but wrong for the jobs where it matters most.
- **A cgroup per job:** exact, including short peaks, but Linux only and usually not permitted in containers.
- **Proportional memory (`smaps_rollup`):** counts shared memory once, but is slow to read for large
  processes, and macOS has nothing like it.
- **Writing the peak while the job runs:** more writes and another file. It can be added if it is needed.

## Consequences

- A peak between two samples can be missed, and memory that processes share counts once for each of them. The
  value is an estimate, good for sizing with some margin.
- Files in memory (`tmpfs`) and the page cache, which count against a container's limit, aren't included.
- `libc` becomes a direct dependency, for `wait4`. It was already an indirect one.
