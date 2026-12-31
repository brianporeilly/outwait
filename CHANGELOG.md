# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project follows
[Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.7.1] - 2026-12-31

### Added

- **On crates.io:** `cargo install --locked outwait` builds it from source, and `cargo binstall outwait` installs the binaries
  of the release. The crate named `ow` is another project.

## [0.7.0] - 2026-12-31

A time limit in front of a command no longer throws away the work of a job.

### Breaking changes

- **`ow run` refuses `timeout` before the command,** as in `ow run -- timeout 300 cargo test`. It would stop the command and lose
  its work, while a job is there to go on when a wait ends. Leave it out, or use `sh -c 'timeout 300 …'` for a command that
  must be stopped. The same goes for `ow mcp`.

### Fixed

- `ow suggest` no longer keeps `timeout` in the command to run instead.

## [0.6.1] - 2026-12-30

Jobs get names you can recognize and guess, and a short id that always means the same job.
Version 0.6.0 was never released.

### Breaking changes

- **Jobs without `--name` are named after their command.** `cargo test` becomes `cargo-test-1`, and `ow wait cargo-test` finds
  it. Before, the id was 8 random characters and `name` was null in JSON. `id=$(ow run -- …)` works as before. Only the program
  and a known subcommand, task or script are used, because other arguments can hold secrets.
- **A job name means its newest job in the current project.** Only if there is none, it is the newest one anywhere, with a note
  that says where it was started. The project is the closest directory upwards with a `.git`. `ow mcp` still looks everywhere.
- **`ow kill NAME` no longer stops a job of another project.** It fails with `job_elsewhere` and names the exact id to use.

### Added

- **Every job has a short id** that isn't used again, such as `3f9a2c1b`, and its start is enough: `ow read 3f9`. `ow ls`
  shows it, and it is `short_id` in JSON.

### Changed

- `ow suggest` leaves out `--name` where the job gets a good name anyway.
- `ow gc --keep` counts all jobs named after their command as one name.

## [0.5.0] - 2026-12-29

A wait that is cut short no longer leaves you without a trace of the job.

### Added

- **A hint when a wait ends before the job does,** after a timeout or stall: how to wait again, read more output or stop
  the job. On stderr, or as `hint` in JSON and `ow mcp`.
- **Ctrl-C says that the job goes on.** As before, it stops only the wait of `ow wait` or `ow run --wait`; now a note names
  the commands to wait again, follow the output or stop the job. `SIGTERM` does the same.
- An `ow run` that waits for more than 10 seconds says on stderr which job it waits on, so that the job can be found if the
  call is cut off. `--quiet` and `--json` leave that out.

### Changed

- **Waits end before the shell does.** Without `--timeout`, `ow wait` and `ow run` stop waiting shortly before the limit in
  `OUTWAIT_SHELL_TIMEOUT`, if it is set: after 100 seconds for `2m`. Otherwise it is still 9 minutes.
- The command of a job no longer inherits `OUTWAIT_SHELL_TIMEOUT`, because nothing limits the job.

## [0.4.0] - 2026-12-29

Shows why a command failed right away, and how to find the rest of its output.

### Added

- **Likely errors first.** When a command fails, `ow wait` and `ow run --wait` show the first lines that look like errors
  before the last lines of output, or the end of stderr if no line does. In JSON and `ow mcp` they are in `errors`, with
  `errors_truncated`. `--errors N` sets how many lines (default 30, 0 for none).
- **A hint after a failure** says how many lines of output were kept and how to search them, so that nothing needs to run
  again: on stderr, or as `hint` in JSON.
- `ow suggest --shell-timeout DURATION|none`, or `OUTWAIT_SHELL_TIMEOUT` in the environment, says how long the harness
  lets a shell line run. Suggested waits then last almost that long, instead of always 100 seconds.

### Changed

- The `ow suggest` hook also refuses loops that never end because `pgrep -f` finds the shell running them, if they check
  something else too, such as `while pgrep -f 'make a' || ! ls out/*.o`.
- The line that `ow suggest` gives to run instead of a filtered build prints the hint on stderr if the build fails.

## [0.3.0] - 2026-12-24

Helps agents keep a build's exit code and wait without loops, also for things that `ow` didn't start.

### Added

- **`ow suggest`** says whether a shell line should use `ow` instead, why and how. It finds loops that wait,
  a `sleep` before a check, and builds, tests or waits piped into a filter such as `tail`, which hides their exit
  code.
  - With `--hook` it is an agent's pre-tool-use hook, and refuses the lines that have a replacement. The hook
    is optional.
  - With `--json` it also gives the whole line to run instead (`line`), for harnesses.
  - `--background` is for a line that the agent doesn't wait for. The hook notices that by itself if the harness
    says so.
- **Waiting for what `ow` didn't start.** `ow wait --pid PID` waits for processes to end, and
  `ow wait --file FILE` for a line in a file (`--until`, `--fail-on`), or for the file to have content.
- **Memory and CPU time.** Job reports have a new `usage` field with the peak memory of all the job's processes
  together, and the CPU time. `exit.json` and the `exited` event have it too.
- `ow mcp --wait-timeout DURATION` sets how long a wait lasts when the call doesn't say.
- `ow run --quiet` leaves out the hint on stderr.

### Changed

- **Repeated limits:** `--timeout`, `--stall`, `--head`, `--tail` and `--max-bytes` may be given twice, and the
  last one counts. `--json`, `--wait` and `--quiet` may be repeated too.
- `ow run` with `--timeout`, `--tail` or `--max-bytes`, but without waiting, now says to add `--wait`. With
  `--json` it says so as a JSON error.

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
