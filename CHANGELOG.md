# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project follows
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- Design, conventions for agents and contributors, and CI for docs and workflows.
- Dual license: MIT OR Apache-2.0.
- Cargo workspace with `outwait-core`, the `outwait` and `ow` binaries (only `--help` and
  `--version` so far), an `outwait-mcp` stub and the `outwait-testbin` test fixture.
- Renovate keeps crates, GitHub Actions, the Rust toolchain and CI tool versions up to date,
  replacing Dependabot.
- PR titles are checked as Conventional Commits; an optional `commit-msg` hook checks commits
  locally.
- Job directories (`meta.json`, `events.jsonl`, `exit.json`, the lock and the derived job state)
  and the per-job supervisor, which runs a command detached with stdout and stderr on pipes and
  records its output and exit.
- A job ends twice (ADR 0011): its exit is recorded when the command exits, with any processes
  or open output it left behind (`lingering`), and it is `drained` once the output is closed and
  no process is left. The supervisor is a child subreaper on Linux. `--reap` stops leftovers
  after a grace period, and `ow kill` stops a job's processes with a signal and then `SIGKILL`.
- The CLI: `ow run` (with `--name`, `--env`, `--cwd`, `--reap`, `--max-log` and `--wait`),
  `ow wait` (with `--timeout`), `ow status`, `ow read` (raw output, paged with `--since` and
  `--max-bytes`) and `ow kill`, each with `--json`. Human output warns about processes a command
  left behind. Exit codes follow `timeout(1)` (ADR 0012): the command's own code, 124 for a
  timeout, 125 for an outwait failure, 127 when the command couldn't start and 128+N for signal N.
- `ow wait` and `ow run --wait` give up after 9 minutes by default, under common agent tool-call
  limits; `--timeout none` waits without a limit.
- `ow read` and the tail of `ow wait` show the normalized view: progress lines redrawn with `\r`
  show their final state, escape sequences other than colors are removed, colors are kept only on
  a terminal (`--color`, `NO_COLOR`, `CLICOLOR_FORCE`), and lines over 2000 characters are cut
  (`--max-line`). `read --raw` shows the output as recorded, and `read --ts` adds timestamps.
- Wait conditions: `ow wait` and `ow run` take `--until REGEX` (exit 0), `--fail-on REGEX` (exit 1)
  and `--stall DURATION` (exit 124, with `likely_prompt`), matched on the normalized output from
  `--since CURSOR`; the report gives the matching line and the cursor after it (ADR 0013). `run`
  waits when given any of them.
- `ow watch` follows a job's output as it is written until the job is drained, with `--grep`,
  `--stream`, `--since`, `--timeout`, the `read` display options and JSON Lines output. `wait` and
  `watch` notice new output through inotify (Linux) or kqueue (macOS), or by polling elsewhere and
  with `OUTWAIT_POLL=1` (ADR 0009).
- How-to guides for using outwait from Claude Code, Codex and Strands-based harnesses, and a
  shared block of agent instructions.
- `ow ls` lists jobs, newest first, filtered by directory, name and state; `ow gc` removes
  finished jobs older than a week (`--older-than`), keeping the newest of each name (`--keep`).
  Durations accept `d` for days.
- `ow run --io hybrid|pty|pipes`. The new default, `hybrid`, puts stdout on a terminal so programs
  don't hold back output, and keeps stderr on a pipe (ADR 0014). Reports have an `io` field.
- `ow read --grep` searches a job's output, with context lines (`-C`, `-B`, `-A`); `--head` and
  `--tail` then count matches.
- `ow run --color-env off|force` asks the command for no color, or for color even on a pipe.
