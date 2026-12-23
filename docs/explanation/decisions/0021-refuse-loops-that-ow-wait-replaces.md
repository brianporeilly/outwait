# 0021. The hook refuses loops that `ow wait` replaces

- **Status:** Accepted
- **Date:** 2026-12-23

## Context

[ADR 0019](0019-the-hook-refuses-only-what-can-be-followed.md) lets loops that wait for a process or a file
pass, because the agent had nothing else to run. Since
[ADR 0020](0020-wait-for-what-ow-did-not-start.md), `ow wait` can wait for both.

## Decision

This amends ADR 0019; its rule stays: refuse only what can be followed.

- `ow suggest` **translates a loop into the `ow wait` that does the same**, with its file, pattern and pids, and
  the hook refuses the loop.
- **Only if the whole loop is understood:** which way round the check is, how several are joined, what decides
  on `break`, and every part of the `grep` pattern. Otherwise the suggestion is general, and the hook lets the
  loop pass.
- If the wait could end earlier or later than the loop, it is suggested but not insisted on: `[ -f done ]`, whose
  file may stay empty, and `pgrep NAME`, where new processes may start.
- `sleep 60; tail x.log` isn't refused: what the agent is looking for isn't in the line.

## Alternatives considered

- **Refusing every such loop with a general hint:** the agent has to work out the command, and for some loops
  there is none.
- **Passing `grep` patterns on as they are:** `\|` and `+` mean something else to `grep`, so the wait could
  miss its line or stop at another one.

## Consequences

A new kind of loop needs code before the hook can refuse it. A wrong translation is worse than none, so
anything unclear stays allowed.
