# 0028. `ow run` refuses `timeout` as the command

- **Status:** Accepted
- **Date:** 2026-12-30

## Context

Agents are used to putting `timeout` before slow commands, and keep doing it with `ow`: `ow run --wait -- timeout 300 cargo test`.
In a trial with an agent, this limit ended every job that failed, and the agent often started the same command over with a
longer one. The work until then was lost, which is what `ow` is there to prevent. `ow suggest` even
proposed such commands, because it kept the `timeout` of the original.

## Decision

`ow run` and the `run` tool of `ow mcp` fail if the command is `timeout`, also behind wrappers such as `env` and `nice`. Nothing is
started. The error (`time_limit`) says what to run without the limit, and how to keep it on purpose:
`sh -c 'timeout 300 …'`.

`ow suggest` leaves `timeout` out of what it proposes.

Only `timeout` with a limit and a command counts. What is inside `sh -c` or a script is not checked, nor are options
of other programs.

## Alternatives considered

- **A hint after `timeout` ended the job:** the time is lost by then.
- **Leaving `timeout` out silently:** the command that runs should be the one that was asked for.
- **Refusing it anywhere in the command:** a limit for one step of a script, or for each test, is useful.
- **Refusing it only in the hook:** most setups have no hook, and the mistake is the same there.
- **An option to allow it:** `sh -c` does that already.

## Consequences

- Scripts that use `ow run -- timeout …` have to change.
- An agent can still use `sh -c` to keep the limit, but has to do so on purpose.
