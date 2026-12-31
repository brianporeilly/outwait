# Decisions

Architecture decision records (ADRs): short documents that capture one decision, its context and
its consequences. How to write one: [record a decision](../../how-to/record-a-decision.md).

| ADR | Title | Status |
| --- | --- | --- |
| [0000](0000-template.md) | Template | n/a |
| [0001](0001-record-architecture-decisions.md) | Record architecture decisions | Accepted |
| [0002](0002-daemonless-per-job-supervisor.md) | Daemonless, one supervisor per job | Accepted |
| [0003](0003-toolchain-and-quality-gates.md) | Toolchain pinning and quality gates | Accepted |
| [0004](0004-diataxis-documentation.md) | Documentation follows Diátaxis | Accepted |
| [0005](0005-single-agent-instructions-file.md) | One agent instructions file | Accepted |
| [0006](0006-dual-mit-apache-license.md) | Dual license under MIT or Apache-2.0 | Accepted |
| [0007](0007-renovate-for-dependency-updates.md) | Renovate for dependency updates | Accepted |
| [0008](0008-conventional-commits-and-semver.md) | Conventional Commits and Semantic Versioning | Accepted |
| [0009](0009-follow-logs-with-inotify-kqueue-and-polling.md) | Follow logs with inotify, kqueue and polling | Accepted |
| [0010](0010-output-log-format-v1.md) | Output log format, version 1 | Accepted |
| [0011](0011-a-job-ends-twice.md) | A job ends twice: when its command exits, and when it is drained | Accepted |
| [0012](0012-cli-exit-codes.md) | CLI exit codes follow `timeout(1)` | Accepted |
| [0013](0013-exit-codes-for-wait-conditions.md) | Exit codes for wait conditions | Accepted |
| [0014](0014-stdout-is-a-terminal-by-default.md) | stdout is a terminal by default | Accepted |
| [0015](0015-releases-are-drafted-by-our-own-workflow.md) | Releases are drafted by our own workflow and published by hand | Accepted |
| [0016](0016-mcp-server-in-the-cli.md) | The MCP server is part of the CLI, without an SDK | Accepted |
| [0017](0017-suggest-flags-patterns-not-durations.md) | `ow suggest` flags patterns, not durations | Accepted |
| [0018](0018-peak-memory-is-sampled.md) | A job's peak memory is sampled | Accepted |
| [0019](0019-the-hook-refuses-only-what-can-be-followed.md) | The hook refuses only what can be followed | Accepted |
| [0020](0020-wait-for-what-ow-did-not-start.md) | `ow wait` can wait for what `ow` didn't start | Accepted |
| [0021](0021-refuse-loops-that-ow-wait-replaces.md) | The hook refuses loops that `ow wait` replaces | Accepted |
| [0022](0022-suggest-writes-the-line-to-run.md) | `ow suggest` writes the line to run instead | Accepted |
| [0023](0023-waiting-in-the-background-is-fine.md) | Waiting in the background is fine | Accepted |
| [0024](0024-refuse-loops-that-never-end.md) | The hook refuses loops that never end | Accepted |
| [0025](0025-show-likely-errors-first.md) | A failed wait shows likely errors first | Accepted |
| [0026](0026-waits-follow-the-shell-limit.md) | Waits follow the shell's time limit | Accepted |
| [0027](0027-jobs-are-named-after-their-command.md) | Jobs are named after their command | Accepted |
| [0028](0028-refuse-timeout-as-the-command.md) | `ow run` refuses `timeout` as the command | Accepted |
| [0029](0029-publish-to-crates-io.md) | Both crates are published to crates.io, from the published release | Accepted |
