# 0005. One agent instructions file

- **Status:** Accepted
- **Date:** 2026-12-19

## Context

Agent harnesses read different instruction files: `AGENTS.md`, `CLAUDE.md`, `GEMINI.md`. Separate
files drift apart.

## Decision

`AGENTS.md` is the only instructions file. `CLAUDE.md` and `GEMINI.md` are symlinks to it, checked
by `just agent-files` in CI. `AGENTS.md` stays short and links to the conventions in `docs/`
instead of repeating them. Harness-specific notes, if ever needed, go in a clearly marked section
of `AGENTS.md`.

## Alternatives considered

- **Per-harness files with copied content:** they diverge.
- **Per-harness files that only say "read AGENTS.md":** an extra hop some harnesses don't follow.

## Consequences

Windows contributors need `core.symlinks` enabled. Adding support for another harness's file name
is one symlink plus a line in `scripts/check-agent-files.sh`.
