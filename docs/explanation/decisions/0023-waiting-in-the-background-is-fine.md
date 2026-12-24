# 0023. Waiting in the background is fine

- **Status:** Accepted
- **Date:** 2026-12-23

## Context

[ADR 0021](0021-refuse-loops-that-ow-wait-replaces.md) has the hook refuse loops that `ow wait` replaces. Some
harnesses can run a command in the background and tell the agent when it ends, and advise a loop such as
`until grep -q ready log; do sleep 2; done` for that. There, the loop costs the agent no time, and a suggested
wait that ends after 100 seconds looks like the end of the job.

## Decision

- `ow suggest` can be told that a line runs in the background: `--background`, or `run_in_background` in the
  input of `--hook`.
- **Loops and sleeps that wait then pass**, except for a loop with `pgrep -f`, which may find its own shell and
  never end.
- Filtered builds, tests and waits are still refused: they lose the exit code in the background too.
- Suggested waits have no time limit there.

## Alternatives considered

- **Not checking lines in the background:** a build whose failure looks like success is no better there.
- **Refusing the loops all the same:** the agent would get opposite advice from the harness and the hook.

## Consequences

A loop in the background that waits for something that never comes isn't stopped by the hook. The harness may
have a time limit for it.
