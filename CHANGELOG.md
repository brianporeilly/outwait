# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project follows
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- `ow suggest LINE` says whether a shell line should use `ow` instead, why and how: for wait loops, sleeping
  before a look, and builds, tests or `ow wait` piped into a filter. With `--hook` it acts as an agent's
  pre-tool-use hook and refuses the lines that have a replacement. For a loop that waits for a line in a file
  or for a process, that is the `ow wait` that does the same.
  `--json` has the whole line with these replacements, for a harness to run (`line`).
  `--background` is for a line that the agent doesn't wait for.
- `ow run --quiet` leaves out the hint on stderr.
- `ow mcp --wait-timeout DURATION` sets how long a wait lasts when the call doesn't say.
- `ow wait --pid PID...` and `ow wait --file FILE` wait for something that `ow` didn't start: for processes to
  end, for a line in a file (`--until`, `--fail-on`), or for a file to have content.
- `usage` in job reports: the peak memory of all the job's processes together, and the CPU time. `exit.json`
  and the `exited` event have it too.

### Changed

- `--timeout`, `--stall`, `--head`, `--tail`, `--max-bytes`, `--json`, `--wait` and `--quiet` may be given twice,
  and the last one counts.
- `ow run` with `--timeout`, `--tail` or `--max-bytes` but no wait says to add `--wait`, with `--json` as a JSON
  error.

### Fixed

- `ow read` no longer reports a broken pipe when its reader stops early, as in `ow read build | head`.

## [0.2.0] - 2026-12-22

For agents and the harnesses that run them: MCP tools, tags to clean up after a session, and a way to
detach from a slow command instead of killing it.

### Added

- **MCP server.** `ow mcp` offers `run`, `wait`, `read`, `status`, `list` and `kill` as tools, for agents
  that use tools rather than a shell. To set it up, see
  [connect an agent over MCP](https://github.com/brianporeilly/outwait/blob/main/docs/how-to/connect-over-mcp.md).
- **Tags.** `ow run --tag TAG`, or `OUTWAIT_TAGS` in the environment, marks jobs. `ow ls --tag` lists them
  and `ow kill --tag` stops them all, for example when an agent session ends. Reports and `ls --json`
  have a new `tags` field.
- **Detaching from slow commands.** `ow run --wait --tail all --timeout 100s` returns a quick command's
  output, up to the size limit below, and a job id for a slow one, which goes on.
- **Lost jobs explained.** If a job's supervisor died, the report says in `lost` whether the command is
  still running.

### Changed

- **Wait reports have a size limit:** 16 KiB of output by default. `--max-bytes` changes it, `0` removes
  it, and the new `tail_truncated` field says when lines were left out.

### Fixed

- `ow kill` on a lost job could stop an unrelated process that had since got the same process id. It
  now checks first.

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
