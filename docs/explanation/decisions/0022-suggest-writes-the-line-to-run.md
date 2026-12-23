# 0022. `ow suggest` writes the line to run instead

- **Status:** Accepted
- **Date:** 2026-12-23

## Context

A refused line costs an agent a turn, and the agent may not follow the advice. A harness could run the better
line at once, but would have to put it together from the text of a suggestion.

## Decision

- `ow suggest --json` has **`line`: the whole line, with everything replaced that has `refuse`**.
- **It does what the original did**, except that a filtered build keeps its own exit code: the same filters see
  the same output in the same order, and what went past them still does.
- **There is no `line` if that isn't certain**, or if only a part could be replaced. A harness then refuses the
  line or runs it as it is.
- A build becomes `{ ...; }`, which is valid wherever a pipeline is. It reads the job by its id, because
  another session may start a job with the same name.

## Alternatives considered

- **The text to replace and its replacement for each suggestion:** the same text can occur twice in a line, and
  replacing only some parts is easy to get wrong.
- **An option of `ow run` for the filters:** a shorter line, but the filters would run in another shell, without
  the variables and functions of this one.
- **The hook rewriting lines by itself:** whether an agent's command may be changed is up to the harness.

## Consequences

The line is long and meant for machines; `use` stays the text for people and models.
