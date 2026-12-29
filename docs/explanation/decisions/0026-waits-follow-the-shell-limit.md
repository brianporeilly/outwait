# 0026. Waits follow the shell's time limit

- **Status:** Accepted
- **Date:** 2026-12-29

## Context

Agent harnesses stop a shell line after some time, often with a signal that can't be handled. If `ow run --wait` still
waits then, the job goes on, but the agent sees nothing: no output, and not even which job it is. It takes the command
for dead, and may start it again.

Waits ended after 9 minutes by default, which fits a limit of 10 minutes. Some harnesses stop at 2. `ow suggest`
already knew the limit from `OUTWAIT_SHELL_TIMEOUT`, but the waits themselves didn't, so every prompt had to
name a fitting `--timeout`.

## Decision

- Without `--timeout`, `ow wait` and `ow run` **end their wait shortly before the limit in `OUTWAIT_SHELL_TIMEOUT`**, by the
  same rule as the waits that `ow suggest` suggests. Without the variable it is still 9 minutes.
- The job's command doesn't inherit the variable, because nothing limits it.
- When a wait ends before the job does, **a hint says how to go on**: how to wait again, read more output, or stop the job. Like
  the hint after a failure ([ADR 0025](0025-show-likely-errors-first.md)), it is also in JSON, and in `ow mcp` it names
  the tools.
- A waiting `ow run` **says which job it waits on after 10 seconds**, on stderr. That helps when `ow` is killed anyway,
  because the variable isn't set or a single call has a shorter limit.

## Alternatives considered

- **Handling the signal:** many harnesses send `SIGKILL`, which can't be handled.
- **A shorter default for everyone:** a long build would then need many calls where one is enough.
- **Naming the job at once:** a line more for every short command, which never needs it.
- **`ow status` in the hint:** the report has the state already, and asking for it again and again is what waiting replaces.

## Consequences

A harness sets one variable, and prompts needn't mention timeouts. An agent that gives a single call a shorter limit
still gets cut off, because `ow` can't see that limit. A wait in the background, which nothing stops, should pass
`--timeout none`.
