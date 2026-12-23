# 0020. `ow wait` can wait for what `ow` didn't start

- **Status:** Accepted
- **Date:** 2026-12-23

## Context

Agents write loops that wait for a line in a log, for a process, or for a file, because the command runs
already: started with `&`, by the harness's own background mode, or by someone else. `ow wait` needs a job, so
`ow suggest` has nothing to offer at that point
([ADR 0019](0019-the-hook-refuses-only-what-can-be-followed.md)). Such loops often have no time limit, and
`pgrep -f` can find the shell that runs the loop, which then never ends.

## Decision

- **`ow wait --pid PID...`** waits until none of the processes runs. **`ow wait --file FILE`** waits for a line
  (`--until`, `--fail-on`), for the file to stop growing (`--stall`), or for it to have content. Together, the
  first to happen ends the wait. The time limit is the same as for a job.
- **The exit code is never guessed.** The system gives it only to the parent. The end of the processes is
  `fired: "ended"`, exits with 0, and says that the exit code can't be known. If a line was expected and never
  came, it exits with 1.
- **`ow` doesn't wait for its own callers**, so `--pid $(pgrep -f ...)` is safe.
- Changes are seen by looking again, after 50 ms at first and at most every second.

## Alternatives considered

- **Taking over a running process as a job:** its output already goes elsewhere and its exit code is out of
  reach, so most of what a job offers would be missing.
- **`ow wait --match PATTERN`** in place of `pgrep`: another pattern language for processes, when `pgrep` works.
- **A separate command:** the conditions, limits and exit codes are those of `wait`.
- **File notifications:** they don't work on every file system, and a second is soon enough here.

## Consequences

It is tempting to use this in place of `ow run`. The documentation and the reply say what is missing. The
suggestions of `ow suggest` for such loops can name a command to run now, and the hook can then refuse them.
