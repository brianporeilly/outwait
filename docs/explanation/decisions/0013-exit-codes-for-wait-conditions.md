# 0013. Exit codes for wait conditions

- **Status:** Accepted
- **Date:** 2026-12-21

## Context

[ADR 0012](0012-cli-exit-codes.md) set `wait`'s exit codes for the outcomes it had then: the
command's exit, a timeout and a lost job. `wait` and `run` now also end on a line that matches
`--until`, a line that matches `--fail-on`, and `--stall` (no output for a while). Each needs a
status that a script or a harness can branch on without parsing JSON.

## Decision

This extends ADR 0012 without changing its codes:

| Outcome | `fired` | Code |
| --- | --- | --- |
| A line matched `--until` | `match` | 0 |
| A line matched `--fail-on` | `fail_match` | 1 |
| No output for the `--stall` duration | `stall` | 124 |

When several hold at the same check, the first in this order wins: `fail_match`, `match`, `exit`,
`lost`, `stall`, `timeout`. So a failure line beats a ready line, and a match in output written
before the command exited beats the exit.

## Alternatives considered

- **A code of its own for a stall** (for example 2): tells a stall from a timeout without JSON,
  but any code in 1–123 collides with command codes, and both outcomes mean the same thing to a
  caller: "stopped waiting; the job is still running". `fired` tells them apart.
- **125 for `--fail-on`:** keeps 1 free for commands, but 125 means "outwait failed", and a
  failure line is the job's failure, not outwait's. 1 is the conventional "failed" status, and a
  command that exits with 1 means the same.
- **The command's code for a match after it exited:** the match is what the caller asked about,
  so its code wins; `exit_code` is in the report either way.

## Consequences

- `ow wait ID --until READY` exits with 0 exactly when the job got ready, whatever happens later.
- `--fail-on` and a command exiting with 1 look the same by status; `fired` distinguishes them.
- `stall` and `timeout` both mean the job keeps running and `wait` can be called again.
