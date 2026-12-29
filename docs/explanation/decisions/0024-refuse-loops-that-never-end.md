# 0024. The hook refuses loops that never end

- **Status:** Accepted
- **Date:** 2026-12-29

## Context

[ADR 0021](0021-refuse-loops-that-ow-wait-replaces.md) has the hook refuse a loop only if an `ow wait` does the
same. `pgrep -f` also finds the shell that runs it, so this loop never ends, and nothing does the same:

```sh
while pgrep -f 'cargo build' || ! ls target/*.wasm; do sleep 15; done
```

The hook let it pass. In recorded agent sessions, such loops held the agent until the harness's time limit.

## Decision

This amends ADR 0021: `ow suggest` also sets `refuse` for a loop that **is certain never to end**, in the
background too:

- it goes on as long as a `pgrep -f` finds something, whatever its other checks say;
- the pattern matches itself as written in the line, without variables, which `[c]argo build` doesn't;
- nothing in it leaves the loop.

The suggestion is to wait for the process with `ow wait --pid`, which leaves out that shell, and then to check
the rest once. That can be followed, as [ADR 0019](0019-the-hook-refuses-only-what-can-be-followed.md) asks.
There is no `line` to run instead, because it wouldn't do the same.

## Alternatives considered

- **Refusing every loop with `pgrep -f`:** some handle the shell they run in, or have another way out.
- **Translating the other checks as well:** whoever wrote the loop expected them to hold once the process has ended,
  so looking once is enough.

## Consequences

This assumes that the shell has the line as an argument, as in `bash -c LINE`. A harness that types lines into an
open shell wouldn't have the problem, but the suggestion works there too.

A loop with such a check in a more complex condition still passes.
