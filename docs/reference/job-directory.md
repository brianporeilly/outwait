# Job directory

Everything outwait knows about a job is in one directory. This page is the exact layout, schema
version 1. It is a versioned contract
([Rust conventions](conventions/rust.md#public-contracts)): readers must check `"v"` in each file and
refuse versions they don't know.

Implemented in `outwait_core::job` (layout, ids, state) and `outwait_core::supervisor` (the
process that fills it in). The output log has [its own page](log-format.md).

## Location

```text
<state>/jobs/<id>/
```

`<state>` is the first of:

1. `$OUTWAIT_DIR`, if set and not empty;
2. `$XDG_STATE_HOME/outwait`, if `XDG_STATE_HOME` is an absolute path (relative values are ignored,
   as the XDG spec says);
3. `$HOME/.local/state/outwait`.

If none applies, commands fail with `no_state_dir`.

## Job ids

| Started with | Id | Example |
| --- | --- | --- |
| a name | `<name>-<n>`, `n` one more than the highest existing `n` for that name, from 1 | `build-1`, `build-2` |
| no name | the same, with a [name from the command](cli.md#names-from-commands) | `cargo-test-1` |
| no name, before v0.6.1 | 8 random characters from `0123456789abcdefghjkmnpqrstvwxyz` | `k3x9q2mf` |

A name is 1 to 64 ASCII letters, digits, `_`, `.` or `-`, starting with a letter or digit;
anything else fails with `invalid_name`. The id is also the directory name. Creating the
directory is what claims an id, so two jobs started at once never share one.

Every job also has a **short id**, 8 random characters as in the last row. It is only in `meta.json`.

Entries of `<state>/jobs/` whose name starts with `.` are not jobs: `ow gc` renames a job to
`.removing-<id>` before deleting it, and deletes such leftovers on its next run. Readers skip
them.

## Files

| Path | Written by | When | Contents |
| --- | --- | --- | --- |
| `meta.json` | launcher | before the supervisor starts; never changed | what to run |
| `supervisor.log` | supervisor (its stderr) | as needed | the supervisor's own diagnostics, plain text; empty normally |
| `lock` | supervisor | at start; locked until the job is drained | nothing (only the lock matters) |
| `events.jsonl` | supervisor | as things happen | one JSON event per line |
| `log/` | supervisor | until the job is drained | the output log ([format](log-format.md)) |
| `exit.json` | supervisor (launcher if the supervisor never started) | once, when the command exits | how the command ended |
| `kill.json` | `outwait kill` | before it signals a running command | the kill request |

Directories are created with mode `0700` and files with `0600`: output and environment
variables can contain secrets. Files other than the log are replaced atomically (written to
`<name>.tmp`, then renamed), so a reader never sees half of one; ignore `*.tmp` files.

Every JSON file is a single line of UTF-8 JSON followed by a newline. Unknown fields must be
ignored: adding a field doesn't change `"v"`.

### `meta.json`

```json
{"v":1,"id":"build-1","short_id":"3f9a2c1b","name":"build","name_from_command":false,"tags":["session-42"],"argv":["cargo","build"],"cwd":"/home/me/project","started_from":null,"env":{"CARGO_TERM_COLOR":"never"},"io":"hybrid","segment_size":67108864,"max_log":1073741824,"created_unix_ms":1766340000000,"reap_after_ms":null,"color_env":"default"}
```

| Field | Type | Meaning |
| --- | --- | --- |
| `v` | integer | schema version, `1` |
| `id` | string | the job id |
| `short_id` | string | the [short id](#job-ids); absent in jobs from before v0.6.1: then it is the id if the job has no name, and otherwise there is none |
| `name` | string or null | the job's name; null only for jobs without one from before v0.6.1 |
| `name_from_command` | boolean | whether the name was made from the command, because none was given; absent means false |
| `tags` | array of strings | the tags the job was started with, sorted; absent in jobs from before tags, meaning none |
| `argv` | array of strings | the command and its arguments, run without a shell |
| `cwd` | string | absolute working directory of the command |
| `started_from` | string or null | the directory `ow run` was called in, if it was given another one with `--cwd`; null or absent otherwise |
| `env` | object of strings | variables set on top of the environment the supervisor inherited |
| `io` | string | how the command's streams should be connected: `hybrid` (stdin `/dev/null`, stdout on a terminal, stderr on a pipe), `pty` (all three on one controlling terminal) or `pipes` (stdin `/dev/null`, stdout and stderr on separate pipes) |
| `segment_size` | integer | log segment size in bytes |
| `max_log` | integer | log size cap in bytes |
| `created_unix_ms` | integer | creation time, milliseconds since the Unix epoch |
| `reap_after_ms` | integer or null | with `--reap`: stop leftover processes this long after the command exits; null (or absent) reports them without stopping them |
| `color_env` | string | whether the command's environment asks for color: `default` (or absent), `off` or `force`; see [`--color-env`](cli.md#color) |

Arguments, the working directory and variables must be valid UTF-8 for now; anything else fails
with `not_utf8`.

### `events.jsonl`

One object per line, appended with a single write each. A reader that finds a last line without
a newline is reading while it is written and should read it again later.

```json
{"v":1,"event":"started","unix_ms":1766340000012,"pid":41235,"supervisor_pid":41230,"io":"hybrid","identity":"5a1f0c3e-…/pid:[4026531836]/8123377"}
{"v":1,"event":"exited","unix_ms":1766340312400,"exit_code":0,"signal":null,"error":null,"lingering":{"pids":[41301],"output_open":false},"killed":false}
{"v":1,"event":"reaped","unix_ms":1766340317400,"signal":15,"pids":[41301]}
{"v":1,"event":"drained","unix_ms":1766340317420}
```

| `event` | Fields | Meaning |
| --- | --- | --- |
| `started` | `unix_ms`, `pid`, `supervisor_pid`, `io`, `identity` | the command started as `pid`, which is also its process group id. Log timestamps (`ts_ns`) count from this moment. `io` is how the streams really are connected: as in `meta.json`, or `pipes` if `hybrid` got no terminal. `identity` tells the command from a later process with the same id ([lost jobs](#lost-jobs)); null or absent if it isn't known |
| `log_error` | `unix_ms`, `error` | writing the output log failed; output after this is lost. Written once |
| `exited` | `unix_ms`, `exit_code`, `signal`, `error`, `lingering`, `killed`, `usage` | the command ended; same values as `exit.json` |
| `reaped` | `unix_ms`, `signal`, `pids` | with `--reap`, the supervisor sent `signal` to the processes the command left behind |
| `drained` | `unix_ms` | the output is closed and no process of the job is left. Always the last line |

More event types will be added (for example `matched`, `stalled`); readers skip types they don't
know.

### `exit.json`

Written as soon as the command exits, and never changed after; see
[Two moments](#two-moments-exited-and-drained).

```json
{"v":1,"exit_code":null,"signal":15,"core_dumped":false,"elapsed_ms":312388,"ended_unix_ms":1766340312400,"error":null,"lingering":null,"killed":true,"usage":{"peak_rss_bytes":831512576,"user_ms":240100,"system_ms":21000}}
```

| Field | Type | Meaning |
| --- | --- | --- |
| `v` | integer | schema version, `1` |
| `exit_code` | integer or null | the exit code, if the command exited normally |
| `signal` | integer or null | the signal number, if a signal ended the command |
| `core_dumped` | boolean | whether the command dumped core |
| `elapsed_ms` | integer | from starting the command to recording its exit |
| `ended_unix_ms` | integer | when the exit was recorded |
| `error` | object or null | `{"code": "...", "message": "..."}` if the job ended without the command running to completion |
| `lingering` | object or null | what the command left behind when it exited: `{"pids": [...], "output_open": bool}`, or null if nothing. `pids` are the job's processes still running, sorted; `output_open` is whether something still held the command's stdout or stderr open |
| `killed` | boolean | whether `outwait kill` stopped the command (`kill.json` existed when it exited) |
| `usage` | object or null | what the job used, or null if the command never ran; absent in jobs from before v0.3.0 |
| `usage.peak_rss_bytes` | integer | the most resident memory the job's processes had at one time, added up |
| `usage.user_ms`, `usage.system_ms` | integer | CPU time of the command and the processes it waited for |

`peak_rss_bytes` is the highest of the supervisor's samples (at 100 ms, then at growing intervals up to 1 s on
Linux and 5 s on macOS), but at least the peak of the largest single process, which the system reports. A
shorter peak of several processes can be missed, and memory they share counts once for each
([ADR 0018](../explanation/decisions/0018-peak-memory-is-sampled.md)).

Exactly one of `exit_code`, `signal` and `error` is not null.

| `error.code` | Meaning |
| --- | --- |
| `spawn_failed` | the command couldn't be started (for example, no such program) |
| `supervisor_failed` | the supervisor couldn't start, or exited before starting the command; see `supervisor.log` |
| any other code | the supervisor hit that error (for example `log_io`) and couldn't go on |

## Two moments: exited and drained

A job ends twice ([ADR 0011](../explanation/decisions/0011-a-job-ends-twice.md)):

1. **Exited.** When the command exits, the supervisor waits for its pipes to close: at most
   50 ms if processes of the job are still running, at most 1 s if none are. It then writes the
   `exited` event and `exit.json`. If processes are left, or the output is still open, both
   carry `lingering`.
2. **Drained.** The supervisor keeps recording output until the pipes are closed and no process
   of the job is left. With `reap_after_ms`, it sends `SIGTERM` to the remaining processes that
   long after the exit, and `SIGKILL` 5 s after that, writing a `reaped` event each time. Then it
   writes `drained`, releases the lock and exits.

The **processes of a job** are the command's process group, every descendant of the command
and, on Linux, every process the supervisor inherits as a child subreaper
(`PR_SET_CHILD_SUBREAPER`). On Linux they are read from `/proc`, elsewhere from `ps`. On macOS,
a descendant that leaves the process group and is re-parented to `launchd` isn't tracked; if it
holds the output open, the job stays draining until it closes it.

## Job state

Readers work out the state from `exit.json` and the lock:

| State | `exit.json` | `lock` |
| --- | --- | --- |
| `starting` | absent | absent |
| `running` | absent | locked |
| `exited`, draining | present | locked |
| `exited` | present | unlocked |
| `lost` | absent | unlocked: the supervisor died without recording an exit |

Read `exit.json`, then test the lock; if the lock is free and `exit.json` was absent, read
`exit.json` again before deciding `lost`, because the supervisor writes it before it unlocks.

The lock is a whole-file `flock` (exclusive for the supervisor). Readers test it with a
non-blocking shared lock and release it at once. The supervisor locks a `lock.tmp` file and then
renames it to `lock`, so `lock` never exists unlocked while the supervisor is alive.

### Lost jobs

A lost job's supervisor can't say whether the command still runs, and its process id may belong to
another process by now. `identity` in the `started` event settles that. It is an opaque string to compare
with the current process's: on Linux the boot id, the process id namespace and the start time in clock
ticks; on macOS the start time as `ps` prints it.

| Command | When |
| --- | --- |
| `running` | the process with its id has the same `identity` |
| `gone` | no process has its id or its process group, or the one that has its id is another; or, on Linux, the machine or container has restarted |
| `unknown` | processes are in its process group, but the command itself is gone or its `identity` wasn't recorded |

Processes that left the command's process group can't be found once the supervisor is gone, unless the
command is still running and they descend from it.

## Stopping a job

`outwait kill` (`outwait_core::job::kill`) stops every process of the job, whether the command is
running or the job is draining:

1. If the command is still running (or the job is `lost`), write `kill.json`:
   `{"v":1,"signal":15,"unix_ms":...}`.
2. Send the signal (default `SIGTERM`) to the command's process group and to each process of
   the job.
3. Wait up to the grace period (default 10 s) for them to go, then send `SIGKILL` to the
   process group and to any that are left.
4. If the supervisor is alive, wait up to 2 s for it to record the exit (and, once nothing is
   left, `drained`), so the next reader sees the result.

A job that is `exited` and not draining has nothing left to stop. For a `lost` job only the
process group and its descendants can be found, and nothing is signalled if its command is
[`gone`](#lost-jobs).

## Starting a job

1. The launcher creates the directory and writes `meta.json`.
2. It starts `outwait __supervise <job-dir>` with stdin from `/dev/null`, stdout on a pipe and
   stderr on `supervisor.log`, so the supervisor never holds the caller's terminal or pipes.
3. The supervisor calls `setsid` (a new session, no controlling terminal), takes the lock, starts
   the command in its own process group and writes one **handshake** line to its stdout:

   ```json
   {"status":"running","pid":41235}
   ```

   or, if the job ended before the command ran (the same error is in `exit.json`):

   ```json
   {"status":"failed","error":{"code":"spawn_failed","message":"cannot run `nope`: No such file or directory (os error 2)"}}
   ```

4. The launcher returns once it has read that line, so the state is never `starting` or `lost`
   after a successful start. On Linux the supervisor also becomes a child subreaper before it
   starts the command. If the supervisor exits without a handshake, the launcher records
   `supervisor_failed` in `exit.json`.

`__supervise` is internal; its interface can change in any release.
