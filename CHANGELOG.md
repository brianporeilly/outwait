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
  records its output and exit. Not reachable from the CLI yet, apart from the internal
  `__supervise` subcommand.
- A job ends twice (ADR 0011): its exit is recorded when the command exits, with any processes
  or open output it left behind (`lingering`), and it is `drained` once the output is closed and
  no process is left. The supervisor is a child subreaper on Linux. `--reap` (in the library so
  far) stops leftovers after a grace period, and `job::kill` stops a job's processes with a
  signal and then `SIGKILL`.
