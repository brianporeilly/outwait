# CLI

The `outwait` command, also installed as `ow`. Each subcommand's `--help` is the source of truth
for flags; this page adds output formats, exit codes and behavior. Implemented in the `outwait`
crate (`crates/outwait/src`).

```text
ow run    [--name NAME] [--env KEY=VALUE]... [--cwd DIR] [--reap[=GRACE]] [--max-log SIZE]
          [--wait] [--until REGEX] [--fail-on REGEX] [--stall DURATION]
          [--timeout DURATION|none] [--tail N] [--json] [--] COMMAND [ARGS]...
ow wait   ID [--until REGEX] [--fail-on REGEX] [--stall DURATION] [--timeout DURATION|none]
          [--since CURSOR] [--tail N] [--json]
ow status ID [--json]
ow read   ID [--head N | --tail N] [--stream out|err|both] [--since CURSOR]
          [--max-bytes SIZE] [--raw | [--color auto|always|never] [--max-line N]]
          [--ts none|elapsed|delta|abs] [--json]
ow watch  ID [--grep REGEX] [--stream out|err|both] [--since CURSOR] [--timeout DURATION]
          [--raw | [--color auto|always|never] [--max-line N]] [--ts …] [--json]
ow kill   ID [--signal TERM|INT|HUP|KILL] [--grace DURATION] [--json]
```

Planned and not implemented yet: `ls`, `gc`, `rerun`, `send`, `wait --probe`, `--io`
modes and `--on-event`. See the [design](../explanation/design.md).

## Common rules

- **`ID`** is a job id (`build-3`, `k7m2q9`) or a job name, which means that name's newest job.
  Jobs live in the state directory described in the [job directory reference](job-directory.md)
  (`$OUTWAIT_DIR` overrides it).
- **Durations** are a number with `ms`, `s`, `m` or `h` (`500ms`, `30s`, `1.5m`); a bare number
  is seconds.
- **Sizes** are a number with `K`, `M` or `G` (binary: `K` = 1024 bytes; `KB` and `KiB` mean the
  same); a bare number is bytes.
- **`--json`** prints exactly one JSON object on stdout, ending with a newline (`watch --json`
  prints one per line, then one for the end). Its first field is
  `"v"`, the output schema version, now 1. Fields may be added within a version; removing or
  changing one bumps it.
- **Errors** print `outwait: MESSAGE` on stderr, or with `--json` an object on stdout:
  `{"v":1,"id":"…","error":{"code":"…","message":"…"}}` (`id` only when the job is known).
  Codes are stable, for example `job_not_found`, `invalid_name`, `spawn_failed`,
  `process_list_failed`, `io`.
- **Warnings** (human mode) go to stderr as `warning: …`; with `--json` they are in `"warnings"` where the reply
  has that field.

## Environment

| Variable | Effect |
| --- | --- |
| `OUTWAIT_DIR` | The state directory, where jobs live ([job directory](job-directory.md#location)). |
| `OUTWAIT_POLL` | `1`: notice new output by polling instead of inotify (Linux) or kqueue (macOS). For network file systems, where file events may not arrive. |
| `OUTWAIT_LOG` | Diagnostic logging on stderr, in `RUST_LOG` syntax (for example `debug`). |
| `NO_COLOR`, `CLICOLOR_FORCE` | Turn colors off or on for `--color auto`. |

## Exit codes

From [ADR 0012](../explanation/decisions/0012-cli-exit-codes.md) and
[ADR 0013](../explanation/decisions/0013-exit-codes-for-wait-conditions.md). "A wait" is `wait`,
or `run` with `--wait` or a condition:

| Code | Meaning |
| --- | --- |
| 0 | Success. For a wait: the command exited with 0, or a line matched `--until`. |
| N | A wait: the command's own exit code N. |
| 1 | A wait: a line matched `--fail-on`. `kill`: processes were still running after `SIGKILL`. |
| 124 | A wait: `--timeout` passed, or `--stall` found no output. The job keeps running. |
| 125 | outwait failed: usage error, unknown job, I/O error, or the job is `lost`. |
| 127 | The command could not start. |
| 128+N | The command was ended by signal N (137 for `SIGKILL`, 143 for `SIGTERM`). |

`run` without a wait, `status` and `read` exit with 0 whenever they work, whatever the job's
state.

## `ow run`

Starts `COMMAND` in the background under its own supervisor and returns once it has started (or
failed to). Put `--` before a command whose arguments look like outwait flags.

| Flag | Meaning |
| --- | --- |
| `--name NAME` | Ids become `NAME-1`, `NAME-2`, … Letters, digits, `.`, `_` and `-`. |
| `--env KEY=VALUE` | Set a variable for the command; repeatable. The rest of the environment is inherited. |
| `--cwd DIR` | Working directory for the command. Default: the current one. |
| `--reap[=GRACE]` | `GRACE` (default `5s`) after the command exits, stop the processes it left behind: `SIGTERM`, then `SIGKILL` 5 s later. Needs `=` for the value. |
| `--max-log SIZE` | Cap the output log. The start and the newest output are kept; the middle is dropped and counted in `omitted_bytes`. |
| `--wait` | Wait for the command to exit and report as `ow wait` does, with the same exit code. |
| `--until`, `--fail-on`, `--stall` | As for `ow wait`; each makes `run` wait. |
| `--timeout`, `--tail` | As for `ow wait`; refused unless `run` waits. |

Human output: the job id on stdout, and a hint on stderr. JSON:

```json
{"v":1,"id":"build-1","pid":41207,"state":"running","dir":"/home/me/.local/state/outwait/jobs/build-1"}
```

When it waits, the output is `ow wait`'s instead. A command that can't start is still a job: its
`exit.json` holds the error, and `run` exits with 127.

## `ow wait`

Waits until one of these holds, then reports. `fired` says which; when several hold at the same
check, the first in this list wins:

| `fired` | When | Exit code |
| --- | --- | --- |
| `fail_match` | A line matches `--fail-on REGEX`. | 1 |
| `match` | A line matches `--until REGEX`. | 0 |
| `exit` | The command exited, or couldn't start. | its code, 128+N, or 127 |
| `lost` | The supervisor died without recording an exit. | 125 |
| `stall` | `--stall DURATION` passed without new output. | 124 |
| `timeout` | `--timeout` passed (9 minutes by default). | 124 |

It returns at once for a job that has already exited, or whose output already matches. A job that
exits while waiting is given up to a second to finish draining, so the report usually doesn't say
"still draining" for output that was about to close.

### Matching

- Patterns are [Rust regular expressions](https://docs.rs/regex/latest/regex/#syntax), matched
  anywhere in a line unless anchored with `^` or `$`. `(?i)` makes one case-insensitive.
- Lines are matched as `read` shows them: [normalized](#normalized-view), without color, and not
  cut. So `--until '^Listening'` matches a line printed in color.
- Both streams are matched. A line still being written (no newline yet) can match, so a prompt
  like `Proceed?` (with no newline after it) is found; the match has `"partial": true`.
- Matching starts at `--since CURSOR` (default 0, the start of the log), so a line printed before
  `wait` started is found. The report's `match.cursor` is just after the matching line: pass it as
  `--since` to wait for the next match.

The JSON report has `match` for `match` and `fail_match`:

```json
"match": {"stream": "out", "text": "Listening on :8080", "ts_s": 2.31, "partial": false, "cursor": 912}
```

Human output names the line in the outcome and the next cursor on stderr:

```text
matched `Listening on :8080`: server-1 is running after 2.3s
note: `ow wait server-1 --since 912` waits on what comes after this line
```

### Stall

`--stall DURATION` ends the wait when the job has written nothing for that long since the wait
began (or since its last output during the wait). The report then has `likely_prompt`: true when
the last line, still without a newline, looks like a question waiting for input (it ends with `?`,
`:` or `>`, or asks for a password, a passphrase or yes/no). Human output adds "it looks like it
is waiting for input".

### Timeout

**`wait` gives up after 9 minutes by default.** It then exits with 124, reports
`fired: "timeout"`, and the job keeps running. Call `wait` again to keep waiting.

- `--timeout DURATION` sets another limit, for example `--timeout 30s` or `--timeout 2h`.
- `--timeout 0` looks once and returns at once.
- `--timeout none` removes the limit: `wait` returns only when the command exits or the job is
  lost.

Why a default: agent harnesses commonly end a tool call after about 10 minutes, and some kill the
whole command when they do. 9 minutes hands control back first, with a report, so the agent can
decide whether to wait again. A person or a harness that runs `wait` as a background task, where
nothing cuts it off, can pass `--timeout none`.

The JSON report has `timeout_s`: the limit used, in seconds, or `null` with `--timeout none`. In
human mode a timeout prints the outcome line on stdout and a note on stderr:

```text
timed out waiting after 9m00s: build-1 is running after 14m12s
note: build-1 is still running; `ow wait build-1` waits again (the default; `--timeout none` waits until it exits)
```

Human output: the last `--tail` lines of output (default 10, [normalized](#normalized-view), with
colors as `--color auto` decides) on stdout, then one line such as
`build-1 exited with code 2 after 41.3s`. Warnings about [lingering
processes](../explanation/decisions/0011-a-job-ends-twice.md) go to stderr:

```text
warning: the command exited but left 1 process running (pid 41301); stop it with `ow kill build-1`
```

JSON is the [job report](#job-report) with `fired` and `tail`.

## `ow status`

Reports a job without its output text. Human output is a few labelled lines (state, exit, elapsed
and idle time, output sizes); JSON is the [job report](#job-report) without `fired` and `tail`.

## `ow read`

Prints a job's output, by default in the [normalized view](#normalized-view): as a terminal
would show it.

| Flag | Meaning |
| --- | --- |
| `--head N`, `--tail N` | Only the first or last `N` lines (of the selected streams). |
| `--stream out\|err\|both` | Which output. Default `both`. |
| `--since CURSOR` | Start at a cursor from an earlier `read`, `wait` or `status`. Default 0, the start. |
| `--max-bytes SIZE` | Stop after about this much output; at least one record is always returned. 0 means no limit. Default `256K`. |
| `--raw` | The output as recorded: no normalization. Human output writes the exact bytes; JSON replaces invalid UTF-8 with U+FFFD. |
| `--color auto\|always\|never` | Keep colors and styles. `auto` (default): only when stdout is a terminal; `NO_COLOR` turns it off and `CLICOLOR_FORCE` on. JSON never has color. |
| `--max-line N` | Cut lines longer than `N` characters. 0 means no limit. Default 2000. |
| `--ts none\|elapsed\|delta\|abs` | Human output: a timestamp before each line. Default `none`. |

Human output: the lines on stdout; when output was cut short, a note on stderr with the cursor to
continue from. JSON:

```json
{"v":1,"id":"build-1","lines":[{"stream":"out","text":"compiling…","ts_s":0.412,"partial":false}],
 "cursor":48211,"truncated":false,"omitted_bytes":0}
```

- `text` is the normalized line, without color, or the recorded one with `--raw`.
- `ts_s` is seconds since the job started, when the line was completed (see
  [timestamps](#timestamps)).
- `partial` is true for the last line of a stream that didn't end with a newline (yet).
- `cursor` is where the next `read --since` continues. With `truncated` true, more output follows
  it.

Lines of one stream are in order; between stdout and stderr, order is the order the supervisor
read them in, which can differ from the order they were written (they are separate pipes).

### Normalized view

Output is recorded raw and normalized when shown, by `read` and in the `tail` of `wait`. Each line
is replayed on a one-line terminal:

- `\r` returns to the start of the line, and later text overwrites what was there, so a progress
  bar redrawn many times shows its final state: `10%\r50%\r100%` shows as `100%`.
- Backspace and cursor movement within the line (`CSI C`, `D`, `G`), erasing (`CSI K`, `X`) and
  deleting (`CSI P`) are applied.
- Colors and styles (SGR, `CSI … m`) are kept or removed as `--color` says; a colored line ends
  with a reset.
- Every other escape sequence and control character is removed: cursor movement between lines,
  screen clears, window titles, hyperlinks (their text stays), mode changes. Tabs are kept.
- Invalid UTF-8 becomes U+FFFD.
- A line longer than `--max-line` characters (default 2000) is cut, ending with
  `[…N more chars]`.

Limits: each character counts as one column (wide characters aren't measured), and output that
redraws several lines by moving the cursor up (some multi-line progress displays) is shown as the
separate lines it wrote. A line split across two `read` pages by `--max-bytes` is normalized in two
parts.

### Timestamps

`--ts` puts the time a line was recorded before it, in human output:

| `--ts` | Example | Meaning |
| --- | --- | --- |
| `none` | | No timestamp (default). |
| `elapsed` | `[02:13.4]` | Since the job started; `[1:02:13.4]` from an hour on. |
| `delta` | `[+0.840s]` | Since the previous line shown. |
| `abs` | `[2026-12-21T14:03:22.120Z]` | Wall-clock time, in UTC. |

The time is when the line was completed: when the supervisor read its newline (or, for a line
without one yet, its latest bytes). Lines read together share a time, and a progress line is
stamped when it finished, not when it started.

## `ow watch`

Follows a job's output as it is written, like `tail -f`, and stops when the job is over: when the
command has exited and its output is closed with no process left (the job is drained, see
[ADR 0011](../explanation/decisions/0011-a-job-ends-twice.md)), or when the job is lost. So it
also shows what processes the command left behind write after it exits.

| Flag | Meaning |
| --- | --- |
| `--grep REGEX` | Only lines that match, as `read` shows them without color. |
| `--stream out\|err\|both` | Which output. Default `both`. |
| `--since CURSOR` | Start here. Default 0: earlier output is shown first, then new output. |
| `--timeout DURATION` | Stop after this long and exit with 124. Default: no limit. |
| `--raw`, `--color`, `--max-line`, `--ts` | As for [`read`](#ow-read). |

Each line is printed once it is complete. Lines still without a newline when the job ends are
printed then. New output is noticed through inotify or kqueue, and at least every 250 ms.

Human output: the lines on stdout, and when the job ends one outcome line (as `wait` prints it)
and any warnings on stderr. JSON: one object per line, then one for the end, which is the
[job report](#job-report) with `"event": "end"` and `fired`:

```json
{"v":1,"event":"line","stream":"err","text":"error: boom","ts_s":0.91,"partial":false,"cursor":94}
{"v":1,"event":"end","id":"build-1","fired":"exit","state":"exited","exit_code":1,…}
```

It exits like `wait`: with the command's exit code (128+N, 127 as there), 124 after `--timeout`,
and 125 for a lost job. Stopping early because the reader went away (`ow watch ID | head`) exits
with 0.

## `ow kill`

Sends `--signal` (default `TERM`) to every process of the job — running, or left behind after
the command exited — waits up to `--grace` (default `10s`), then sends `SIGKILL` to any left. It
then waits up to 2 s for the supervisor to record the exit, so a following `status` shows the
result. A job stopped this way is marked `killed`.

Human output: `build-1: sent TERM to 3 processes; 1 needed SIGKILL`, or
`build-1: nothing to stop`. JSON:

```json
{"v":1,"id":"build-1","signal":"TERM","signalled":[41207,41301],"escalated":[41301],"remaining":[]}
```

Exits with 1 if `remaining` is not empty.

## Job report

The JSON reply of `status`, `wait` and `run --wait`:

```json
{
  "v": 1,
  "id": "build-1",
  "name": "build",
  "argv": ["make", "-j8"],
  "cwd": "/src/project",
  "fired": "exit",
  "timeout_s": 540,
  "state": "exited",
  "draining": true,
  "pid": 41207,
  "exit_code": 0,
  "signal": null,
  "killed": false,
  "error": null,
  "lingering": {"pids": [41301], "output_open": false},
  "elapsed_s": 41.3,
  "idle_s": 0.8,
  "bytes": {"out": 48211, "err": 912},
  "lines": {"out": 1204, "err": 17},
  "omitted_bytes": 0,
  "cursor": 49123,
  "tail": [{"stream": "out", "text": "done", "ts_s": 41.2, "partial": false}],
  "warnings": ["the command exited but left 1 process running (pid 41301); stop it with `ow kill build-1`"]
}
```

| Field | Meaning |
| --- | --- |
| `fired` | `wait` only: `fail_match`, `match`, `exit`, `lost`, `stall` or `timeout`. |
| `match` | `wait` only, for `match` and `fail_match`: the line and the cursor after it ([matching](#matching)). |
| `likely_prompt` | `wait` only, for `stall`: the last line looks like a prompt ([stall](#stall)). |
| `timeout_s` | `wait` only: the timeout used, in seconds; `null` for `--timeout none`. |
| `state` | `starting`, `running`, `exited` or `lost` ([job directory](job-directory.md#job-state)). |
| `draining` | The command exited but output is still open or processes are left. |
| `pid` | The command's process id. |
| `exit_code`, `signal` | How the command ended; one of them is set once `state` is `exited`, unless `error` is. |
| `killed` | Stopped by `ow kill`. |
| `error` | `{"code","message"}` when the job failed in outwait, for example `spawn_failed`. |
| `lingering` | Processes or open output the command left behind when it exited, else `null`. |
| `elapsed_s` | Run time: until the exit once exited, until now before. |
| `idle_s` | Seconds since the last output, while running or draining; else `null`. |
| `bytes`, `lines` | Output recorded per stream. A last line without a newline counts. |
| `omitted_bytes` | Bytes dropped by `--max-log`. |
| `cursor` | End of the log: pass to `read --since` to read only what comes after. |
| `tail` | `wait` only: the last lines, normalized without color, as in `read --json`. |
| `warnings` | Human-readable warnings, also printed on stderr in human mode. |
