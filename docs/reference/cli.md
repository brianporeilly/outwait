# CLI

The `outwait` command, also installed as `ow`. Each subcommand's `--help` is the source of truth
for flags; this page adds output formats, exit codes and behavior. Implemented in the `outwait`
crate (`crates/outwait/src`).

```text
ow run    [--name NAME] [--tag TAG,…]... [--env KEY=VALUE]... [--cwd DIR] [--io hybrid|pty|pipes]
          [--color-env default|off|force] [--reap[=GRACE]] [--max-log SIZE] [--wait] [--until REGEX]
          [--fail-on REGEX] [--stall DURATION] [--timeout DURATION|none] [--tail N|all]
          [--errors N] [--max-bytes SIZE] [--json] [--] COMMAND [ARGS]...
ow wait   ID [--until REGEX] [--fail-on REGEX] [--stall DURATION] [--timeout DURATION|none]
          [--since CURSOR] [--tail N|all] [--errors N] [--max-bytes SIZE] [--json]
ow status ID [--json]
ow read   ID [--grep REGEX [-C N] [-B N] [-A N]] [--head N | --tail N]
          [--stream out|err|both] [--since CURSOR]
          [--max-bytes SIZE] [--raw | [--color auto|always|never] [--max-line N]]
          [--ts none|elapsed|delta|abs] [--json]
ow watch  ID [--grep REGEX] [--stream out|err|both] [--since CURSOR] [--timeout DURATION]
          [--raw | [--color auto|always|never] [--max-line N]] [--ts …] [--json]
ow kill   ID | --tag TAG [--signal TERM|INT|HUP|KILL] [--grace DURATION] [--json]
ow ls     [--here] [--name NAME] [--tag TAG] [--state STATE,…] [--limit N | --all] [--json]
ow gc     [--older-than DURATION] [--keep N] [--dry-run] [--json]
ow suggest LINE [--json] | --hook
ow mcp [--wait-timeout DURATION]
```

Planned and not implemented yet: `rerun`, `send`, `wait --probe` and
`--on-event`. See the [design](../explanation/design.md).

## Common rules

- **`ID`** is one of these, tried in this order:
  - a **job id**: `build-3`;
  - a **job name**: `build` means the newest job of that name that was started in the current project, or else the newest one
    anywhere, with a note on stderr (not with `--json`). The project is the closest directory upwards with a `.git`,
    or the current directory if there is none, and everything below it. A job started with `--cwd` counts for both
    directories;
  - the **start of a short id**, from 3 characters on: `3f9` for `3f9a2c1b`. If it fits several jobs, the command fails with
    `ambiguous_id` and lists them. Every job has a short id, which `ow ls` shows. It isn't used again
    after the job is removed, as `build-3` can be.

  `ow kill` doesn't stop a job of another project by its name or the start of its short id; it fails with
  `job_elsewhere` and names the job id to use. Jobs live in the state directory described in the [job directory reference](job-directory.md)
  (`$OUTWAIT_DIR` overrides it).
- **Durations** are a number with `ms`, `s`, `m`, `h` or `d` (`500ms`, `30s`, `1.5m`, `7d`); a
  bare number is seconds.
- **Sizes** are a number with `K`, `M` or `G` (binary: `K` = 1024 bytes; `KB` and `KiB` mean the
  same); a bare number is bytes.
- **`--json`** prints exactly one JSON object on stdout, ending with a newline (`watch --json`
  prints one per line, then one for the end). Its first field is
  `"v"`, the output schema version, now 1. Fields may be added within a version; removing or
  changing one bumps it.
- **Errors** print `outwait: MESSAGE` on stderr, or with `--json` an object on stdout:
  `{"v":1,"id":"…","error":{"code":"…","message":"…"}}` (`id` only when the job is known).
  Codes are stable, for example `job_not_found`, `ambiguous_id`, `job_elsewhere`, `time_limit`, `invalid_name`, `invalid_tag`, `spawn_failed`,
  `process_list_failed`, `io`, and `invalid_arguments`.
- **Repeated options:** of `--timeout`, `--stall`, `--head`, `--tail` and `--max-bytes` the last one counts, and
  `--json`, `--wait` and `--quiet` may be repeated. Other options that take one value, such as `--until`, are
  an error when repeated.
- **Warnings** (human mode) go to stderr as `warning: …`; with `--json` they are in `"warnings"` where the reply
  has that field.

## Environment

| Variable | Effect |
| --- | --- |
| `OUTWAIT_DIR` | The state directory, where jobs live ([job directory](job-directory.md#location)). |
| `OUTWAIT_TAGS` | Tags for every job started with it, separated by commas, on top of `run --tag`. Commands started by a job inherit it. |
| `OUTWAIT_SHELL_TIMEOUT` | How long the agent harness lets a shell line run: a duration or `none`. [Waits](#timeout) end before that, and so do those that [`ow suggest`](#ow-suggest) suggests. The command of a job doesn't inherit it. |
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
| 1 | A wait: a line matched `--fail-on`. `kill`: processes were still running after `SIGKILL`. `suggest`: there is a suggestion. |
| 2 | `suggest --hook`: refuse the call. |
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
| `--name NAME` | Ids become `NAME-1`, `NAME-2`, … Letters, digits, `.`, `_` and `-`. Default: a [name from the command](#names-from-commands). |
| `--tag TAG,…` | Tag the job, to find it with `ls --tag` and `kill --tag`. Repeat the flag or separate with commas; the same characters as in a name. Tags in `OUTWAIT_TAGS` are added. |
| `--env KEY=VALUE` | Set a variable for the command; repeatable. The rest of the environment is inherited. |
| `--cwd DIR` | Working directory for the command. Default: the current one. |
| `--io hybrid\|pty\|pipes` | How the command is connected; see [I/O modes](#io-modes). Default `hybrid`. |
| `--color-env default\|off\|force` | Whether the command's environment asks for color; see [Color](#color). Default `default`. |
| `--reap[=GRACE]` | `GRACE` (default `5s`) after the command exits, stop the processes it left behind: `SIGTERM`, then `SIGKILL` 5 s later. Needs `=` for the value. |
| `--max-log SIZE` | Cap the output log. The start and the newest output are kept; the middle is dropped and counted in `omitted_bytes`. |
| `--wait` | Wait for the command to exit and report as `ow wait` does, with the same exit code. |
| `--until`, `--fail-on`, `--stall` | As for `ow wait`; each makes `run` wait. |
| `--timeout`, `--tail`, `--errors`, `--max-bytes` | As for `ow wait`; refused unless `run` waits: add `--wait`. |

Human output: the job id on stdout, and a hint on stderr, which `--quiet` leaves out. JSON:

```json
{"v":1,"id":"build-1","short_id":"3f9a2c1b","pid":41207,"state":"running","dir":"/home/me/.local/state/outwait/jobs/build-1"}
```

When it waits, the output is `ow wait`'s instead. A command that can't start is still a job: its
`exit.json` holds the error, and `run` exits with 127.

### `timeout` before the command

`ow run -- timeout 300 cargo test` fails with `time_limit` and starts nothing, also behind other programs, as in
`env A=1 timeout 300 make`. `timeout` would stop the command and lose its work, while a job is there to go on when a wait ends
([ADR 0028](../explanation/decisions/0028-refuse-timeout-as-the-command.md)). Leave it out; to limit how long you
wait, use [`--timeout`](#timeout).

For a command that must be stopped, such as one that may hang, use `ow run -- sh -c 'timeout 300 COMMAND'`. What is inside
`sh -c` or a script isn't checked, nor are a program's own options, such as `pytest --timeout 60`.

### Names from commands

Without `--name`, a job is named after its command: the program, with its subcommand, task or script if it is one that `ow`
knows.

| Command | Name |
| --- | --- |
| `cargo test -p core` | `cargo-test` |
| `npm run build` | `npm-build` |
| `make -j8 release` | `make-release` |
| `python3 tools/train.py --token …` | `train` |
| `npx vitest run`, `python3 -m pytest` | `vitest`, `pytest` |
| `nice cargo test`, `sh -c 'cargo test 2>&1'` | `cargo-test` |
| `sh -c 'cd app && make'` | `sh` |

Other arguments are never used, because they can hold secrets. With an option that `ow` doesn't know before the subcommand,
the name is only the program. A name has at most 40 characters. Which names commands get may change in any release:
use `--name` or the printed id in scripts.

### I/O modes

| `--io` | stdin | stdout | stderr | Use it for |
| --- | --- | --- | --- | --- |
| `hybrid` | `/dev/null` | terminal | pipe | Almost everything. Programs don't hold back output, streams stay separate, and prompts fail instead of waiting. |
| `pty` | terminal | terminal | terminal | Programs that insist on a full terminal (`/dev/tty`, or a terminal on stdin or stderr). |
| `pipes` | `/dev/null` | pipe | pipe | Programs that misbehave on a terminal, for example by redrawing the screen. Output may arrive late, in blocks. |

- With `pty`, stdout and stderr are one stream, `pty` in JSON. It counts as `out`: `--stream out`
  shows it and `--stream err` shows nothing. Nothing answers a prompt, so the command waits; use
  `--stall` to notice.
- With `hybrid` and `pty` the command gets `TERM=xterm-256color`, `PAGER=cat` and `GIT_PAGER=cat`
  unless `--env` sets them. The terminal is 120 columns wide.
- If the system provides no terminal, as in some sandboxes, `hybrid` runs as `pipes` and reports
  have a warning; `pty` exits with 127.

Why: [ADR 0014](../explanation/decisions/0014-stdout-is-a-terminal-by-default.md).

### Color

Color is recorded as written and removed when shown, unless `read --color` keeps it, so most jobs
need no setting. `--color-env` changes what the command itself does, through variables that many
programs follow:

| `--color-env` | Sets | Removes |
| --- | --- | --- |
| `default` | nothing | nothing |
| `off` | `NO_COLOR=1`, `CLICOLOR=0`, `CARGO_TERM_COLOR=never`, `TERM=dumb` | `CLICOLOR_FORCE`, `FORCE_COLOR` |
| `force` | `CLICOLOR=1`, `CLICOLOR_FORCE=1`, `FORCE_COLOR=1`, `CARGO_TERM_COLOR=always`, `TERM=xterm-256color` | `NO_COLOR` |

- `off` also stops many progress bars and redraws, because of `TERM=dumb`.
- `force` colors what programs write to a pipe: stderr with `--io hybrid`, everything with
  `--io pipes`.
- `--env` wins over both. Programs that follow none of these variables need their own flag.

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

**`wait` gives up after 9 minutes by default**, or shortly before the limit in `OUTWAIT_SHELL_TIMEOUT`
([ADR 0026](../explanation/decisions/0026-waits-follow-the-shell-limit.md)): after 100 seconds for `2m`, after 580
for `10m` ([the rule](#how-long-suggested-waits-last)), and never for `none`. It then exits with 124, reports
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
human mode a timeout prints the outcome line on stdout and a hint on stderr, which is `hint` in JSON. A stall has it too:

```text
timed out waiting after 9m00s: build-1 is running after 14m12s
note: build-1 is still running; `ow wait build-1` waits again, `ow read build-1 --tail 50` shows more of its output so far, `ow kill build-1` stops it
```

If `ow run` waits for more than 10 seconds (or half of a shorter `--timeout`), it first says which job it waits on, on
stderr. If the harness kills `ow` anyway, the agent can then still find the job. `--json` and `--quiet` leave that out:

```text
note: running as build-1; if this call is cut off, `ow wait build-1` waits for it
```

### Interrupting a wait

**Ctrl-C stops the wait, not the command**, which runs apart from the terminal. `ow wait` and `ow run` then say how to get
back to it, on stderr, and end by the signal (130 in a shell). `SIGTERM` does the same; `ow run --quiet` leaves the
note out:

```text
note: only the wait was stopped, build-1 is still running; `ow wait build-1` waits again, `ow watch build-1` follows its output, `ow kill build-1` stops it
```

So a command can be left to itself at any time, to use the shell for something else.

### Output in the report

**If the command failed, the report starts with the lines that look like errors**
([ADR 0025](../explanation/decisions/0025-show-likely-errors-first.md)): the first ones before the tail, with one
line before each and three after it from the same stream, at most `--errors` lines (default 30, 0 for none).

- A line looks like an error if it has a word such as `error`, `failed`, `panicked`, `denied` or `TypeError`, or a
  mark such as `✖`. Lines about success don't, such as `test parse_error ... ok` or `0 failed`, nor do warnings.
- Of lines that differ only in their numbers, three are shown.
- If no line of the output looks like an error, the last lines of stderr before the tail are shown instead, at most 10.
- With `--tail 0` there are none, unless `--errors` is given.

It is a guess: there may be none in a failure that uses other words. `errors_truncated` is `true` if more lines look
like errors.

A wait's report ends with the last `--tail` lines of output (default 10, `all` for every line),
[normalized](#normalized-view). `--max-bytes` (default `16K`, `0` for no limit) caps their total size as
printed, in JSON form with `--json`, by leaving out the oldest lines. At least one line is always kept.
If it left any out, `tail_truncated` is `true` in JSON, and a note says so in human mode. Lines that look like
errors count too, and get half of the limit if they need it.

With `--tail all`, `"tail_truncated": false` means `tail` has all the output, except what is cut from
lines over 2000 characters and what `omitted_bytes` counts. So this returns a quick command's
output in full, and hands back a job id for a slow one, which keeps running:

```sh
ow run --wait --tail all --timeout 100s --json -- make test
```

The rest of the report isn't limited; it includes the whole command in `argv`.

Human output: those lines (with colors as `--color auto` decides) on stdout, then one line such as
`build-1 exited with code 2 after 41.3s`. Warnings about [lingering
processes](../explanation/decisions/0011-a-job-ends-twice.md) go to stderr:

```text
warning: the command exited but left 1 process running (pid 41301); stop it with `ow kill build-1`
```

With lines that look like errors, both parts have a heading:

```text
--- lines that look like errors ---
running 61 tests
test tests::adds_tax ... FAILED
--
thread 'tests::adds_tax' panicked at src/lib.rs:65:24:
assertion `left == right` failed
  left: 100
 right: 107
--- last 10 lines ---
```

If the command failed and some of its output isn't in the last lines, a hint says how much there is and how to read it,
on stderr or as `hint` in JSON:

```text
note: all output is kept, 165 lines (157 stdout, 8 stderr); no need to run it again to see more: `ow read test-1 --grep REGEX -C 5` searches it, `ow read test-1 --stream err --tail 50` shows the end of stderr
```

JSON is the [job report](#job-report) with `fired`, `errors` and `tail`.

### Waiting for something that isn't a job

`--pid` and `--file`, in place of the job id, wait for something that `ow run` didn't start
([ADR 0020](../explanation/decisions/0020-wait-for-what-ow-did-not-start.md)). Prefer `ow run`: it keeps the
exit code and all of the output.

```sh
ow wait --pid $(pgrep -f 'make test') --timeout 100s
ow wait --file server.log --until 'listening on' --fail-on 'error' --timeout 100s
ow wait --file build.log --until '^EXIT' --pid 4711 --timeout 100s
```

| `fired` | When | Exit code |
| --- | --- | --- |
| `fail_match`, `match` | A line of the file matches `--fail-on` or `--until`. | 1, 0 |
| `ended` | None of the processes runs. | 0, or 1 if a line for `--until` never came |
| `content` | The file has content. Only without `--pid`, `--until`, `--fail-on` and `--stall`. | 0 |
| `stall` | `--stall` passed and the file didn't grow. | 124 |
| `timeout` | `--timeout` passed (9 minutes by default). | 124 |

- **The exit code of a process can't be known**, so `ended` doesn't mean that it succeeded.
- `--pid` takes any number of pids. Without any, as when `pgrep` finds nothing, or if none runs, the wait ends
  at once. A pid that is used again by a new process counts as ended.
- `pgrep -f` also finds the shell that runs the line. `ow` doesn't wait for processes that run it, and
  says so in a note (`own` in JSON).
- The file needn't exist yet, and may start over (`> file`). Only a regular file works. Its lines are matched
  as described under [Matching](#matching); `--since` and `match.cursor` are byte offsets.
- `--tail` and `--max-bytes` apply to the lines of the file from `--since` on.

JSON, with `running` only for `--pid`, and `file` and `tail` only for `--file`:

```json
{"v":1,"fired":"match","file":"server.log","size":912,"match":{"text":"listening on :8080","partial":false,
  "cursor":912},"timeout_s":100.0,"tail":["starting","listening on :8080"]}
```

## `ow status`

Reports a job without its output text. Human output is a few labelled lines (state, exit, elapsed
and idle time, output sizes); JSON is the [job report](#job-report) without `fired` and `tail`.

## `ow read`

Prints a job's output, by default in the [normalized view](#normalized-view): as a terminal
would show it.

| Flag | Meaning |
| --- | --- |
| `--grep REGEX` | Only matching lines; see [Searching](#searching). |
| `--context N`, `--before N`, `--after N` (`-C`, `-B`, `-A`) | With `--grep`: also show `N` lines around, before or after each match. `-B` and `-A` override `-C`. |
| `--head N`, `--tail N` | Only the first or last `N` lines (of the selected streams), or with `--grep` that many matches. |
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
read them in, which can differ from the order they were written (they are read separately). With `--io pty` there is one stream, in order.

### Searching

`--grep` takes a [regular expression](https://docs.rs/regex/latest/regex/#syntax) and matches each
line as the [normalized view](#normalized-view) shows it, without color and before long lines are
cut, whatever `--raw` and `--color` say. Start the pattern with `(?i)` to ignore case. A last line
without a newline is searched too.

- Context lines come from the streams `--stream` selects. In human output, `--` separates groups of
  lines that aren't next to each other, as with `grep`.
- JSON adds `matches`, the number of matching lines returned, and `match` on each line: `false` for
  context.
- No match is not an error: it exits with 0, prints `no lines match` on stderr, and `matches` is 0.
- `--max-bytes` limits the output, not how much is searched. When it cuts the search short,
  `truncated` is true; search on with `--since` and the returned `cursor`. The next page can start
  with the end of a line that was already shown, and context isn't carried over the cut. A line
  that one stream leaves unfinished while the other fills a whole page is searched in two parts.
  With `--tail`, the oldest matches are left out instead.

```json
{"v":1,"id":"build-1","lines":[
  {"stream":"err","text":"error[E0308]: mismatched types","ts_s":4.1,"partial":false,"match":true},
  {"stream":"err","text":"  --> src/main.rs:4:9","ts_s":4.1,"partial":false,"match":false}],
 "matches":1,"cursor":48211,"truncated":false,"omitted_bytes":0}
```

To see matches as they are written, use [`ow watch --grep`](#ow-watch).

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

`ow kill --tag TAG` stops every job with that tag, side by side, including what finished ones left
behind. Human output is a line per job that had something to stop, or `nothing to stop with tag TAG`.
JSON:

```json
{"v":1,"tag":"session-42","jobs":[{"id":"build-1","signal":"TERM","signalled":[41207],"escalated":[],
  "remaining":[]}],"failed":[],"lost":[]}
```

- **`jobs`**: the jobs that had something to stop, as above.
- **`failed`**: jobs it couldn't stop, as `{"id":…,"error":{"code":…,"message":…}}`; it exits with 125.
- **`lost`**: lost jobs whose remaining processes can't be confirmed to be theirs
  ([`unknown`](job-directory.md#lost-jobs)), so they are left alone. `ow kill ID` stops them. Other lost jobs
  are stopped like the rest.

It exits with 0 if there was nothing to stop, and with 1 if any `remaining` is not empty. A job that
starts while it runs may be missed, so first stop whatever starts jobs.

## `ow ls`

Lists jobs, newest first.

| Flag | Meaning |
| --- | --- |
| `--here` | Only jobs started in the current directory or below it. |
| `--name NAME` | Only jobs with this name. |
| `--tag TAG` | Only jobs with this tag. |
| `--state STATE,…` | Only jobs in these states: `starting`, `running`, `draining` (the command exited; leftover processes or output are still open), `exited` (and drained), `lost`. Repeat the flag or separate with commas. |
| `--limit N` | Show at most N jobs. Default 20; a note on stderr says how many more there are. |
| `--all` | Show every job. |

Human output is a table: id, short id, state, exit code (or `signal N`, or `error` if the command couldn't
start), how long ago it started, how long it ran, its size on disk and its command, cut at 60
characters. With no jobs, `no jobs` goes to stderr. JSON:

```json
{"v":1,"jobs":[{"id":"build-2","short_id":"3f9a2c1b","name":"build","tags":[],"argv":["cargo","build"],"cwd":"/src/app",
  "state":"exited","draining":false,"exit_code":0,"signal":null,"killed":false,"error":null,
  "created_unix_ms":1797892353757,"elapsed_s":41.2,"disk_bytes":182733}],"more":0}
```

`state` and `draining` are as in the [job report](#job-report); `error` is the message of a
command that failed to start; `elapsed_s` is null for a job that hasn't started; `more` counts
jobs left out by `--limit`. Exits with 0.

## `ow gc`

Removes old jobs and their logs. A job is removed if it is over (exited and drained, or lost),
it ended at least `--older-than` ago, and it isn't among the `--keep` newest finished jobs of its
name. A job that never started (still `starting`) counts as over once nothing in it has changed
for an hour. Running and draining jobs are never removed.

| Flag | Meaning |
| --- | --- |
| `--older-than DURATION` | Default `7d`. `0` removes every finished job not kept by `--keep`. |
| `--keep N` | Keep the N newest finished jobs of each name, however old; jobs [named after their command](#names-from-commands) count as one name together. Default 1, so a name keeps meaning its latest job and numbering goes on (`build-4` after `build-3`). |
| `--dry-run`, `-n` | Show what would be removed; remove nothing. |

When it ended is the latest of its exit record and the last change to its files. A job is
renamed out of the way before it is deleted, so other commands see it whole or not at all.

Human output: `removed ID (SIZE)` for each job, oldest first, then
`removed N jobs, SIZE; kept M jobs`. JSON:

```json
{"v":1,"dry_run":false,"removed":[{"id":"build-1","bytes":182733}],"freed_bytes":182733,
  "kept":4,"warnings":[]}
```

A job it couldn't read or remove is kept, named in `warnings`, and makes `gc` exit with 125
after it has done the rest.

## `ow suggest`

Reads a shell line, without running it, and says whether it should use `ow` instead, why, and how. It
flags patterns that lose time or an exit code, not commands that might be slow
([ADR 0017](../explanation/decisions/0017-suggest-flags-patterns-not-durations.md)):

| `code` | Flagged | For example |
| --- | --- | --- |
| `wait_loop` | a loop with `sleep` that checks a local process, file or job | `until ! pgrep -f "make test"; do sleep 5; done` |
| `sleep_then_check` | `sleep` for 5 seconds or more, and then such a check | `sleep 60; tail build.log` |
| `filtered_command` | a known build or test command, or a script named like one (`tools/build.sh`), piped into filters such as `tail`, `grep`, `sort` or `cut`, which hides its exit code; also `(cd app && make) \| tail` | `cargo test 2>&1 \| tail -20` |
| `filtered_wait` | `ow wait`, or an `ow run` that waits, piped into one of these | `ow wait build \| tail` |

Not flagged, because `ow` can't help or isn't needed:

- loops whose condition depends on something else, such as `curl`. In a `for` or `while true` loop, only a
  check that decides on `break` or `exit` counts;
- a pipe with `pipefail` on, or followed by a command that reads `PIPESTATUS`;
- loops that do more than look and wait, such as retrying a command or stopping a process, and waits for a
  process that the line stopped;
- waits for locks, sockets, devices and documents (`PLAN.md`), which aren't the output of a command;
- a pipe that does more than show output or write what it shows to a file at its end (`| sort > errors.txt`): one
  that writes a file elsewhere (`tee build.log`, `sed` with `w`), has another program in it (`jq`), or is only after the exit code of `grep -q`;
- what runs in the background with `&`;
- a build that reads its input from a file or pipe, or writes to a file, which `ow run` wouldn't do;
- `--help`, `--version` and the like;
- `cargo run` and other commands that run a program, whose output may be what the line is after;
- lines it can't read.

It looks into `sh -c '...'`, `$(...)` and the command of `ow run`.

Every filtered build or test in the line gets its own suggestion, except when the same command runs twice in a
row with different filters. Each has another job name (`bench`, `bench-b`), so that `ow read` finds the output of
each. The filters of the line are suggested for `ow read`, with `--io pipes` for the job:
some programs, such as `dotnet`, format their output differently for a terminal.

Human output is two lines per suggestion, `why` and `Instead: ...`. JSON:

```json
{"v":1,"suggestions":[{"code":"filtered_wait","why":"The pipe into `tail` hides the exit code of `ow`: ...",
  "use":"the same command without the pipe: ...","refuse":true}],"line":"ow wait build"}
```

**`line`** is for harnesses
([ADR 0022](../explanation/decisions/0022-suggest-writes-the-line-to-run.md)): the whole line with everything replaced that has `refuse`, to run in place of the
line. The rest of it stays as it was written.

| `code` | In `line` |
| --- | --- |
| `filtered_command` | `{ ...; }` that starts the job, waits for it ([how long](#how-long-suggested-waits-last)), puts its output through the same filters, and has the job's exit code. What went past the filters, such as stderr without `2>&1`, still does. |
| `filtered_wait` | the same command without the filters |
| `wait_loop` | the `ow wait` in `use` |

If the job still runs after that, the exit code is 124, the filters get what there is so far, and a note
on stderr names the `ow wait` that waits again. If the command failed, the [hint](#output-in-the-report) on how to
read the rest of its output is on stderr too.

There is no `line` if nothing has `refuse`, or if not all of it can be replaced so that the line still does the
same: in `bash -c '...'` or backquotes, where the exit code of the filter decides on something
(`if make | grep error`, `make | grep error || echo none`), and for a loop that polls an `ow` job.

### How long suggested waits last

A harness stops a shell line after some time. A wait has to end before that, or the agent never sees its report;
one that ends much earlier costs the agent a call each time. So say how long yours lets a line run, with
`--shell-timeout DURATION|none` or `OUTWAIT_SHELL_TIMEOUT`:

| Shell timeout | Suggested |
| --- | --- |
| not given: taken as `2m` | `--timeout 100s` |
| `10m` | `--timeout 580s` |
| `30m` | `--timeout 1780s` |
| `none`, or a line in the background | `--timeout none` |

It is 20 seconds less, or a sixth less for short ones.

### What to refuse

Exits with 0 if there is nothing to suggest, and 1 if there is. `why` and `use` are for people and models to
read, and may change; `code` is stable. `refuse` says whether a hook should refuse the line: true for
`filtered_command`, `filtered_wait`, waits for an `ow` job, and loops for which `use` has an `ow wait` that ends
when the loop would, and loops that never end. It is false for other waits, because the command may already run without `ow`, and then
there may be nothing else to run
([ADR 0019](../explanation/decisions/0019-the-hook-refuses-only-what-can-be-followed.md),
[ADR 0021](../explanation/decisions/0021-refuse-loops-that-ow-wait-replaces.md),
[ADR 0024](../explanation/decisions/0024-refuse-loops-that-never-end.md)).

| Loop | Suggested | `refuse` |
| --- | --- | --- |
| `until grep -q 'ready' x.log; do sleep 5; done` | `ow wait --timeout 100s --file x.log --until 'ready'` | true |
| `while kill -0 $PID; do sleep 5; done` | `ow wait --timeout 100s --pid $PID` | true |
| `until ! pgrep -f 'make test'; do sleep 5; done` | `ow wait --timeout 100s --pid $(pgrep -f 'make test')` | true |
| `until [ -s out.json ]; do sleep 5; done` | `ow wait --timeout 100s --file out.json` | true |
| `until [ -f done ]; do sleep 5; done` | the same, but the file may stay empty | false |
| `while pgrep -f 'make a' \|\| ! ls out/*.o; do sleep 5; done` | `ow wait --timeout 100s --pid $(pgrep -f 'make a')`, and then to look at the files once; the loop never ends, because `pgrep -f` finds the shell running it | true |
| `while pgrep rustc; do sleep 5; done` | the same, but new processes may start | false |

The same goes for `while !`, a check before `break` in a `for` or `while true` loop, and a line in a file `||` the end
of a process. A `grep` pattern is rewritten for `--until`.

One difference remains: `pgrep` looks once, before the wait, so a matching process that starts later isn't waited
for. With `pgrep -f`, which usually names one command that already runs, the loop is refused all the same: it may
match its own shell and never end.

**`--background`** says that the line will run in the background, where the agent goes on and is told when it
ends ([ADR 0023](../explanation/decisions/0023-waiting-in-the-background-is-fine.md)). Waiting costs nothing then, so `refuse` is false for loops and sleeps that wait, except for a loop with
`pgrep -f`, which may never end. Filtered commands still have it: the exit code is lost all the same.
Suggested waits have no time limit (`--timeout none`), because the agent would take the end of the wait for that
of the command.

**`--hook`** acts as an agent's pre-tool-use hook. It reads the hook's JSON from stdin and checks
`tool_input.command`, as with `--background` if `tool_input.run_in_background` is true. If there is a suggestion with `refuse`, it prints it on stderr and exits with 2, which refuses the
call in agents that follow this convention. Any other problem exits with 125, which doesn't.

## `ow mcp`

Serves the commands to an agent as MCP tools, on stdin and stdout, until stdin closes. An MCP client
starts it; see the [MCP server reference](mcp.md).

`--wait-timeout` is how long a wait lasts when the call doesn't set `timeout_s`: 50 seconds unless set, and at
most a year. Keep it below the client's limit for a tool call.

## Job report

The JSON reply of `status`, `wait` and `run --wait`:

```json
{
  "v": 1,
  "id": "build-1",
  "short_id": "3f9a2c1b",
  "name": "build",
  "tags": ["session-42"],
  "argv": ["make", "-j8"],
  "cwd": "/src/project",
  "io": "hybrid",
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
  "usage": {"peak_rss_bytes": 831512576, "user_s": 240.1, "system_s": 21.0},
  "elapsed_s": 41.3,
  "idle_s": 0.8,
  "bytes": {"out": 48211, "err": 912},
  "lines": {"out": 1204, "err": 17},
  "omitted_bytes": 0,
  "cursor": 49123,
  "errors": [],
  "errors_truncated": false,
  "tail": [{"stream": "out", "text": "done", "ts_s": 41.2, "partial": false}],
  "tail_truncated": false,
  "warnings": ["the command exited but left 1 process running (pid 41301); stop it with `ow kill build-1`"]
}
```

| Field | Meaning |
| --- | --- |
| `short_id` | The job's [short id](#common-rules); `null` for a named job from before v0.6.1. |
| `fired` | `wait` only: `fail_match`, `match`, `exit`, `lost`, `stall` or `timeout`. |
| `match` | `wait` only, for `match` and `fail_match`: the line and the cursor after it ([matching](#matching)). |
| `likely_prompt` | `wait` only, for `stall`: the last line looks like a prompt ([stall](#stall)). |
| `timeout_s` | `wait` only: the timeout used, in seconds; `null` for `--timeout none`. |
| `io` | How the command is connected ([I/O modes](#io-modes)): `pipes` if `hybrid` got no terminal. |
| `state` | `starting`, `running`, `exited` or `lost` ([job directory](job-directory.md#job-state)). |
| `draining` | The command exited but output is still open or processes are left. |
| `pid` | The command's process id. |
| `exit_code`, `signal` | How the command ended; one of them is set once `state` is `exited`, unless `error` is. |
| `killed` | Stopped by `ow kill`. |
| `error` | `{"code","message"}` when the job failed in outwait, for example `spawn_failed`. |
| `lingering` | Processes or open output the command left behind when it exited, else `null`. |
| `lost` | Lost jobs only: `{"command","pids"}`. `command` is `running` (its output is no longer recorded), `gone` or `unknown` (`pids` may not be the job's); see [lost jobs](job-directory.md#lost-jobs). |
| `usage` | Once the command has exited: the most resident memory the job's processes had at one time, and the CPU time of the command and the processes it waited for. The memory is sampled, so it is an estimate ([exit.json](job-directory.md#exitjson)). `null` while running, for lost jobs and for jobs from before v0.3.0. |
| `elapsed_s` | Run time: until the exit once exited, until now before. |
| `idle_s` | Seconds since the last output, while running or draining; else `null`. |
| `bytes`, `lines` | Output recorded per stream. A last line without a newline counts. |
| `omitted_bytes` | Bytes dropped by `--max-log`. |
| `cursor` | End of the log: pass to `read --since` to read only what comes after. |
| `errors` | `wait` only: if the command failed, lines before `tail` that look like errors, with those around them, in the same form; else `[]` ([output in the report](#output-in-the-report)). |
| `errors_truncated` | `wait` only: more lines look like errors. |
| `tail` | `wait` only: the last lines, normalized without color, as in `read --json` ([output in the report](#output-in-the-report)). |
| `tail_truncated` | `wait` only: `--max-bytes` left out lines that `--tail` asked for. |
| `hint` | `wait` only, for people and models; the text may change. If the command failed and `tail` leaves out lines: how much output there is and how to read it. After a timeout or stall: how to wait again, read more output or stop the job. |
| `warnings` | Human-readable warnings, also printed on stderr in human mode. |
