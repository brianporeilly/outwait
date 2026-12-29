# outwait — design

Status: **draft**, open for markup. Nothing here is implemented yet. Settled decisions are
recorded as [ADRs](decisions/README.md); where this page and an accepted ADR disagree, the ADR
wins and this page gets fixed.

`outwait` (alias `ow`) runs long commands — container builds, compiles, test
suites, `badblocks`, servers — in a way that both humans and coding agents can
start, watch, search, wait on, and kill, without losing output or writing an
ad-hoc watcher loop every time.

## 1. Why

Agents (and people) running long commands repeatedly get these wrong:

- Run the command in the foreground with no persisted output; nothing can be
  read while it's in progress, and a tool timeout loses everything.
- Pipe straight into `grep`, so errors that don't match the pattern vanish.
- Hand-roll `while sleep 5; do grep ...; done` loops with races and timeouts.
- Wait for a line that never appears because stdout is block-buffered on a pipe.
- Hang forever on an interactive prompt (`sudo`, `[y/N]`, credential helpers).
- Dump megabytes of output into a context window.
- Leave orphaned process trees behind.

### Goals (acceptance tests)

1. **Never lose output.** Every byte is persisted and readable while running.
2. **Never filter at write time.** Search is a view over the log, not a pipe.
3. **Never stall on buffering.** Default I/O mode makes programs line-buffer.
4. **Never require a hand-written wait loop.** Waiting on a match, exit, stall
   or timeout is one call with a structured result.
5. **Bounded replies.** No default code path dumps an entire log; every reply
   says what it omitted.
6. **Killable.** A job's whole process tree can be stopped from the tool.
7. **Survives the caller.** Jobs outlive the CLI invocation, the agent session
   and context compaction, and can be found again later.

### Non-goals (for now)

- Job queues / dependencies between jobs (use `pueue`).
- Service supervision / restart policies (use systemd, process-compose).
- Remote / multi-host execution.
- A general plugin system for state probes (one `--probe` escape hatch only).

## 2. Architecture: daemonless, one supervisor per job

```text
caller ──> ow run ... ──re-exec + setsid──────────> supervisor ──spawn──> command
   │          │                                        │  (subreaper, holds flock,
   │          │ (returns id, or becomes a reader        │   owns pty/pipes)
   │          │  if --until/--wait given)               ▼
   │          ▼                                  $STATE/jobs/<id>/
   └──> ow wait/read/watch/status ── read-only ──>  meta.json  log/*.owlog  log/*.owidx
                                                    events.jsonl  exit.json  lock  supervisor.log
```

- **No daemon.** `ow run` starts a detached **supervisor** and returns. The
  supervisor is our own binary re-executed (`outwait __supervise <job-dir>`,
  which calls `setsid` as its first step), never a bare `fork()` of the CLI process
  ([ADR 0002](decisions/0002-daemonless-per-job-supervisor.md)). The supervisor owns the child's stdio, writes the log, and
  records the exit. `ow run` returns once the supervisor reports the command
  running; the files and the startup handshake are in the
  [job directory reference](../reference/job-directory.md). All state is files; readers are independent stateless
  processes, so any number of `wait`/`watch`/`read` calls can run concurrently.
- **Process tree control.** The child is started in its own process group.
  On Linux the supervisor sets `PR_SET_CHILD_SUBREAPER`, so descendants that
  daemonize are re-parented to the supervisor instead of escaping. Optional
  `--cgroup` runs the job under `systemd-run --user --scope` when available.
- **Liveness.** The supervisor holds an `flock` on `<id>/lock` for its whole
  life. Lock free + no `exit.json` ⇒ state `lost` (supervisor died), never
  "running forever".
- **A job ends twice.** `exit.json` is written when the command exits, with any
  processes or open output it left behind (`lingering`), so `wait` never hangs
  on leaked processes. The supervisor keeps recording until the output closes and
  no process of the job is left (`drained`). Leftovers are reported, not killed;
  `--reap` and `ow kill` stop them
  ([ADR 0011](decisions/0011-a-job-ends-twice.md)).
- **Following the log.** Readers use inotify (Linux) / kqueue (macOS) with a
  polling fallback; events are only hints, and readers never sleep more than
  250 ms ([ADR 0009](decisions/0009-follow-logs-with-inotify-kqueue-and-polling.md)).
- A daemon is only reconsidered if a later feature (cross-host, central event
  bus) genuinely needs one.

### State location

`$OUTWAIT_DIR`, else `$XDG_STATE_HOME/outwait`, else `~/.local/state/outwait`.
Global (not per-project) so jobs survive across sessions and worktrees; `meta.json`
records `cwd`, so `ow ls --here` can filter. Directories `0700`, files `0600`
(logs can contain secrets).

### Job IDs

`--name build` ⇒ `build-1`, `build-2`, …; without a name, `cargo test` ⇒ `cargo-test-1`.
Commands that take an id also accept a bare name, meaning its latest job in the current project first, and the start of a
short id ([ADR 0027](decisions/0027-jobs-are-named-after-their-command.md)).

## 3. Output capture

### Log format

Segmented, append-only binary log of framed chunk records
([ADR 0010](decisions/0010-output-log-format-v1.md); byte layout in the
[log format reference](../reference/log-format.md)):

```text
log/<start>.owlog  = header(32) record*
record             = ts:u64 (monotonic ns since start)  len:u32  stream:u8 (out|err|pty|meta)  flags:u8  reserved:u16  bytes
```

- stdout and stderr are **combined in true arrival order** and filterable by
  stream at read time.
- **Timestamps are always recorded**; showing them is a display option.
- **Cursors are global byte offsets** of record boundaries, stable for the life
  of the job.
- A sparse per-segment index (offset, timestamp, newline counts per stream about
  every 1 MiB) makes line and time lookups cheap on huge logs; `--tail` reads
  backwards from the end.
- Size cap per job (`--max-log`, default 1 GiB, 64 MiB segments) keeps the first
  segment and the newest ones; omissions are recorded and always reported.
  `ow gc` removes old jobs.

### I/O modes (`--io`)

Decided in [ADR 0014](decisions/0014-stdout-is-a-terminal-by-default.md):

| Mode | stdin | stdout | stderr | Notes |
| --- | --- | --- | --- | --- |
| `hybrid` (**default**) | `/dev/null` | PTY | pipe | stdout line-buffers (`isatty(1)`), streams stay separate, prompts fail fast |
| `pty` | PTY | PTY | PTY (merged) | most faithful; records tagged `pty` |
| `pipes` | `/dev/null` | pipe | pipe | plainest; may block-buffer |

- `--stdin pipe` opts into interactivity; `ow send <id> 'y\n'` writes to it.
- No buffering-hint variables (`PYTHONUNBUFFERED=1`, etc.): a terminal makes them unnecessary.

### Colors

**Record everything raw; decide at display time.**

At run time (`--color-env`):

- `default` (**default**): leave color on; PTY side gets `TERM=xterm-256color`.
- `off`: `NO_COLOR=1`, `TERM=dumb`, `CLICOLOR=0`, `CARGO_TERM_COLOR=never`, …
- `force`: `CLICOLOR_FORCE=1`, `FORCE_COLOR=1`, … (useful in `hybrid`, where
  stderr is a pipe and tools would otherwise drop color there).

At display time (`--color=auto|always|never`, git/ls semantics):

- `auto`: keep SGR colors only if stdout is a TTY **and** not `--json`. Agents
  capture output, so they get plain text with no flags.
- `--json`: always stripped.
- Two classes of escapes: **SGR (color/style)** is kept in color mode; **cursor
  movement, screen clears, OSC titles, etc.** are always stripped/normalized,
  because they corrupt scrollback even in color mode.
- **Search runs on stripped text**, so patterns never miss because of embedded
  escapes; colored views print the original line with match offsets mapped back.

### Normalized view

`read`/`watch`/`wait` show a normalized view by default:

- `\r`-redrawn lines (progress bars) collapse to their final state.
- Non-SGR escapes removed (see above); invalid UTF-8 replaced lossily.
- Overlong lines truncated with a marker (`--max-line`, default 2000 characters).
`--raw` returns exact bytes.

Each line is replayed on a one-line terminal (overwrites, in-line cursor moves and erases
applied), so the result is what a person would have seen. The exact rules are in the
[CLI reference](../reference/cli.md#normalized-view).

### Timestamps on display (`--ts`)

- `elapsed` — `[02:13.4]` since job start (JSON lines always carry `ts_s`).
- `delta` — `[+0.840s]`, time since previous line (finds the slow step).
- `abs` — `[2026-12-21T14:03:22.120Z]`, wall clock in UTC, for correlating with other logs.
- `none` — default for human `read`/`watch` (configurable).

## 4. Waiting and notification

### Conditions

A wait ends on the first of these (reported as `fired`), in priority order:

1. `fail_match` — `--fail-on RE` matched
2. `match` — `--until RE` matched
3. `exit` — process exited (always armed unless `--no-exit`)
4. `lost` — the supervisor died without recording an exit
5. `stall` — no new output for `--stall DUR` during the wait
6. `timeout` — `--timeout DUR` elapsed (**means "stopped waiting", not failure**)

Plus `--probe 'cmd' --probe-every DUR` (ends with `fired: probe` when the
command exits 0) as the single escape hatch for state conditions (port open,
file exists, health check).

Waits take a **cursor** (`--since`), defaulting to the start of the log, so a
match emitted before the wait began is never missed. `--since-last` uses a
per-caller read cursor stored in the job dir (`--reader NAME`).

The default `--timeout` is 9m, under typical harness tool limits, so an agent
always gets control back and can call `wait` again with the returned cursor;
`--timeout none` waits without a limit.

### Notification = a waiter exiting

A CLI cannot push into a model's turn. But every harness understands "a
process I started finished". So:

- **Claude Code:** run `ow wait <id> ...` as a background Bash task; the
  harness wakes the agent when it exits. For streams of events,
  `ow watch <id> --grep RE` emits one JSON line per match — usable with
  Claude Code's Monitor tool.
- **Strands / custom harnesses:** an adapter runs `wait`/`watch` in a thread
  and injects events into the loop.
- **Anything:** every job writes `events.jsonl` (`started`, `matched`,
  `stalled`, `exited`, `reaped`, `drained`); `--on-event 'cmd'` runs a hook (ntfy,
  notify-send, webhook) with the event JSON on stdin.

### Stall and prompt detection

`idle_s` is in every status reply. With `--stall`, a stall whose last line
looks like a prompt (`?`, `:`, `[y/N]`, `password`) is flagged
`"likely_prompt": true`.

## 5. CLI surface (draft)

The implemented part is described exactly in the [CLI reference](../reference/cli.md); this
section is the target.

```text
ow run   [--name N] [--io hybrid|pty|pipes] [--stdin null|pipe]
         [--color-env default|off|force] [--env K=V]... [--cwd DIR] [--cgroup]
         [--until RE] [--fail-on RE] [--stall DUR] [--timeout DUR]  # => run + wait
         [--wait]                                                   # => run + wait for exit
         [--reap[=GRACE]] [--on-event CMD] [--max-log SIZE] [--json] -- CMD ARGS...

ow wait   <id> [--until RE] [--fail-on RE] [--stall DUR] [--timeout DUR]
               [--probe CMD --probe-every DUR] [--since CURSOR|--since-last] [--tail N]
ow watch  <id> [--grep RE] [--stream out|err|both] [--ts ...] [--json]   # follow, live
ow read   <id> [--head N|--tail N] [--since CURSOR] [--grep RE [-C N]]
               [--stream ...] [--ts ...] [--max-bytes N] [--color ...] [--raw]
ow status <id>            # sizes, lines, elapsed, idle, state, exit code — no output text
ow ls     [--here] [--all] [--state running|exited|...]
ow kill   <id> [--signal TERM] [--grace 10s]
ow send   <id> TEXT       # requires --stdin pipe
ow rerun  <id>            # same command, cwd, env overrides, options
ow gc     [--older-than 7d] [--keep N]
```

When a command exits but leaves processes or open output behind, `lingering`
is in every reply that reports the exit, and human output prints a warning
naming the processes and `ow kill <id>` to stop them.

Without `--until`/`--wait`, `run` returns immediately with the id.
All commands accept `--json`; human output is the default on a TTY.

### Exit codes

`wait` and `run --wait` exit with the command's own code, or 128+N for signal N; 124 means the
wait timed out, 125 that outwait failed (or the job is `lost`) and 127 that the command couldn't
start, as with `timeout(1)`
([ADR 0012](decisions/0012-cli-exit-codes.md)).

### JSON envelope (wait / run-with-wait / status)

Every JSON object carries `"v"`, the output schema version. Adding fields is
compatible; removing or changing a field bumps `v`.

```json
{
  "v": 1,
  "id": "build-1",
  "fired": "exit|match|fail_match|stall|timeout|probe|lost",
  "state": "running|exited|lost", "draining": false,
  "exit_code": 0, "signal": null, "killed": false,
  "lingering": {"pids": [41301], "output_open": false},
  "elapsed_s": 312.4, "idle_s": 0.8,
  "bytes": {"out": 48211, "err": 912},
  "lines": {"out": 1204, "err": 17},
  "match": {"stream": "out", "text": "...", "ts_s": 301.2, "partial": false, "cursor": 48200},
  "cursor": 49123,
  "tail": ["...last N normalized lines..."],
  "omitted_lines": 1180,
  "usage": {"peak_rss_bytes": 831512576, "user_s": 840.1, "system_s": 61.0}
}
```

## 6. Harness integration

- **CLI + `--json` first.** Models are trained on shell; a CLI works everywhere.
- **`ow mcp`**: thin MCP server whose tools return the CLI's JSON, with the
  inner command as a **separate structured field** so permission layers can
  inspect it ([ADR 0016](decisions/0016-mcp-server-in-the-cli.md)).
- **Per-harness guides** (`docs/how-to/integrate-with-<harness>.md`): a short
  skill/prompt for Claude Code, Codex, Strands-based harnesses, explaining run → wait (background) →
  read, so agents stop improvising `nohup … &`.
- **Permissions caveat:** allowlists/hooks that match on command strings see
  `ow run -- rm -rf …` as `ow`. Document hook rules per harness that parse
  through `--`.

## 7. Known caveats

- `docker build` / `podman build`: killing the client may not stop the build in
  the daemon. Documented; possible per-runtime kill hooks later.
- Some tools check `isatty(2)` or open `/dev/tty` directly; use `--io pty`.
- PTY mode merges streams at the kernel level; stream filtering is unavailable.
- macOS: no subreaper/cgroups. Leftover processes are tracked through the
  process group and the command's descendants only, so one that leaves the group
  and is re-parented to `launchd` is missed. Windows (ConPTY): later.

## 8. Implementation plan

1. Workspace (done), following the
   [scaffold checklist](../reference/conventions/workspace-scaffold.md): `outwait-core` (log format, job dir, supervisor, reader),
   `outwait` (CLI, binaries `outwait` + `ow`), and at first an `outwait-mcp` stub (now `ow mcp`).
2. Supervisor: spawn with `hybrid`/`pipes`/`pty`, framed log, `exit.json`,
   flock, subreaper, process-group kill. (Done.)
3. Reader: normalization (CR collapse, escape classes), index, `read`/`status`.
   (Done, except the index.)
4. `wait`/`watch` with conditions, cursors, inotify follow. (Done, except
   `--probe` and `--since-last`.)
5. `run --until/--wait`, events.jsonl, `--on-event`. (`run --wait`,
   `run --until` and events.jsonl done.)
6. `ls`, `gc`, `rerun`, `send`. (`ls` and `gc` done.)
7. MCP wrapper + harness snippets. (Done.)

## 9. Prior art

pueue, nq, task-spooler, `systemd-run` + `journalctl --grep`, tmux/dtach,
process-compose/overmind/pm2 (log readiness probes), testcontainers wait
strategies, expect/pexpect, Desktop Commander MCP, and harness-native
background execution (Claude Code background Bash + Monitor; Codex exec
sessions). outwait's differentiators: daemonless persistence across sessions,
a harness-neutral wait/notify contract, and replies sized for context windows.
