# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project follows
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- `ow mcp` serves outwait's commands as MCP tools (`run`, `wait`, `read`, `status`, `list`, `kill`),
  for agents that use tools rather than a shell. It speaks MCP 2026-07-28 and the older versions
  that open with `initialize`.
- Tags: `ow run --tag TAG` or the `OUTWAIT_TAGS` variable marks jobs, `ow ls --tag` lists them and
  `ow kill --tag` stops them all, for example when an agent session ends. Job reports, `ls --json` and
  `meta.json` have a new `tags` field.
- `--tail all` for `wait` and `run --wait`: with `--timeout`, a quick command returns its output in full,
  and a slow one returns a job id and goes on.
- A lost job's report says in `lost` whether its command is still running.

### Changed

- The output in a wait's report is limited to 16 KiB by default, also over MCP. `--max-bytes` changes the
  limit, and the new `tail_truncated` field says when lines were left out.

### Fixed

- `ow kill` on a lost job no longer signals another process that has got the command's process id since.

## [0.1.0] - 2026-12-22

First release: run long commands in the background, and read, search, wait on and stop them from a
terminal or a coding agent. Linux and macOS. While the version is `0.y.z`, a new minor version can
change flags, JSON output and files on disk.

### Added

- **Background jobs without a daemon.** `ow run` starts a command that keeps running after the
  terminal or agent call that started it ends, and records its output, timings and exit code.
- **Waiting.** `ow wait`, or `ow run --wait`, returns when the command exits, when a line matches
  (`--until`, `--fail-on`), when output stalls (`--stall`, which also reports a likely prompt) or
  after a timeout: 9 minutes by default, `--timeout none` for no limit.
- **Reading.** `ow read` shows output in bounded pieces (`--head`, `--tail`, `--max-bytes`) and
  continues from a cursor (`--since`). Progress bars show their final state, and stdout and stderr
  can be read together or separately. `--ts` adds timestamps, and `--raw` gives the exact bytes.
- **Searching.** `ow read --grep` finds lines, with context (`-C`, `-B`, `-A`).
- **Following.** `ow watch` prints output as it is written, with an optional filter.
- **Stopping and leftovers.** `ow kill` stops a job's processes. Reports warn about processes that a
  command left running, and `ow run --reap` stops them.
- **Managing jobs.** `ow status`, `ow ls` and `ow gc`, which removes finished jobs older than a week.
- **Terminal modes.** By default a command's stdout is a terminal, so programs don't hold back their
  output; `--io pty` and `--io pipes` are the alternatives.
- **Color.** Recorded as written, and shown only on a terminal unless you ask otherwise (`--color`).
  `ow run --color-env off|force` asks the command itself for no color, or for color everywhere.
- **For scripts and agents.** Every command has `--json`. Exit codes follow `timeout(1)`: the
  command's own code, 124 for a timeout or stall, 125 when outwait itself fails.
- Guides for Claude Code, Codex and Strands-based harnesses, with instructions to give an agent.
- Static binaries for Linux (x86-64 and ARM64), and binaries for macOS (Apple silicon and Intel).
