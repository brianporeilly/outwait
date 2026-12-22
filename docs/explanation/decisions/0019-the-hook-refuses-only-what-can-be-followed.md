# 0019. The hook refuses only what can be followed

- **Status:** Accepted
- **Date:** 2026-12-22

## Context

[ADR 0017](0017-suggest-flags-patterns-not-durations.md) has `ow suggest --hook` refuse every line with a
suggestion. A trial on recorded agent sessions showed a difference between the rules:

- For a build or test piped into a filter, the agent can run the suggested command at once.
- When an agent writes a loop that waits for a process or a file, the command it waits for usually runs
  already, started without `ow`. The suggestion says what should have happened earlier. Refusing the loop
  leaves the agent without any way to wait.

## Decision

- Each suggestion has `refuse`. **The hook refuses a line only if a suggestion has it set.**
- It is set for filtered builds, tests and waits, and for polling an `ow` job, which `ow wait` replaces.
- It isn't set for loops and sleeps that wait for another process or file. `ow suggest` still reports them.

## Alternatives considered

- **Refusing only the first time:** the hook would need to remember lines, and the first refusal is just as
  hard to follow.
- **No longer flagging these waits:** they are still worth measuring, and the advice is right for next time.

## Consequences

The hook lets loops pass that may never end. If `ow` learns to wait for processes or files that it didn't
start, these suggestions can be followed too, and the hook can refuse them.
