# CLI

The `outwait` command, also installed as `ow`. Each subcommand's `--help` is the source of truth
for flags; this page adds output formats, exit codes and behavior. Implemented in the `outwait`
crate (`crates/outwait/src`).

```text
ow run    [--name NAME] [--env KEY=VALUE]... [--cwd DIR] [--reap[=GRACE]] [--max-log SIZE]
          [--wait [--timeout DURATION|none] [--tail N]] [--json] [--] COMMAND [ARGS]...
ow wait   ID [--timeout DURATION|none] [--tail N] [--json]
ow status ID [--json]
ow read   ID [--head N | --tail N] [--stream out|err|both] [--since CURSOR]
          [--max-bytes SIZE] [--raw | [--color auto|always|never] [--max-line N]]
          [--ts none|elapsed|delta|abs] [--json]
ow kill   ID [--signal TERM|INT|HUP|KILL] [--grace DURATION] [--json]
```

Planned and not implemented yet: `watch`, `ls`, `gc`, `rerun`, `send`, wait conditions
(`--until`, `--fail-on`, `--stall`, `--probe`), `--io` modes and `--on-event`. See the [design](../explanation/design.md).

## Common rules

- **`ID`** is a job id (`build-3`, `k7m2q9`) or a job name, which means that name's newest job.
  Jobs live in the state directory described in the [job directory reference](job-directory.md)
  (`$OUTWAIT_DIR` overrides it).
- **Durations** are a number with `ms`, `s`, `m` or `h` (`500ms`, `30s`, `1.5m`); a bare number
  is seconds.
- **Sizes** are a number with `K`, `M` or `G` (binary: `K` = 1024 bytes; `KB` and `KiB` mean the
  same); a bare number is bytes.
- **`--json`** prints exactly one JSON object on stdout, ending with a newline. Its first field is
  `"v"`, the output schema version, now 1. Fields may be added within a version; removing or
  changing one bumps it.
- **Errors** print `outwait: MESSAGE` on stderr, or with `--json` an object on stdout:
  `{"v":1,"id":"…","error":{"code":"…","message":"…"}}` (`id` only when the job is known).
  Codes are stable, for example `job_not_found`, `invalid_name`, `spawn_failed`,
  `process_list_failed`, `io`.
- **Warnings** (human mode) go to stderr as `warning: …`; with `--json` they are in `"warnings"` where the reply
  has that field.

## Exit codes

From [ADR 0012](../explanation/decisions/0012-cli-exit-codes.md):

| Code | Meaning |
| --- | --- |
| 0 | Success. For `wait` and `run --wait`: the command exited with 0. |
| N | `wait` and `run --wait`: the command's own exit code N. |
| 1 | `kill`: processes of the job were still running after `SIGKILL`. |
| 124 | `wait` and `run --wait`: `--timeout` passed. The job keeps running. |
| 125 | outwait failed: usage error, unknown job, I/O error, or the job is `lost`. |
| 127 | The command could not start. |
| 128+N | The command was ended by signal N (137 for `SIGKILL`, 143 for `SIGTERM`). |

`run` without `--wait`, `status` and `read` exit with 0 whenever they work, whatever the job's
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
| `--timeout`, `--tail` | As for `ow wait`; refused without `--wait`. |

Human output: the job id on stdout, and a hint on stderr. JSON:

```json
{"v":1,"id":"build-1","pid":41207,"state":"running","dir":"/home/me/.local/state/outwait/jobs/build-1"}
```

With `--wait`, the output is `ow wait`'s instead. A command that can't start is still a job: its
`exit.json` holds the error, and `run` exits with 127.

## `ow wait`

Waits until the job's command exits (`fired: "exit"`), the timeout passes (`fired: "timeout"`)
or the job is found `lost` (`fired: "lost"`), then reports. It returns at once for a job that has
already exited. A job that exits while waiting is given up to a second to finish draining, so the
report usually doesn't say "still draining" for output that was about to close.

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
| `fired` | `wait` only: `exit`, `timeout` or `lost`. |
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
