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
| no name | 8 random characters from `0123456789abcdefghjkmnpqrstvwxyz` | `k3x9q2mf` |

A name is 1 to 64 ASCII letters, digits, `_`, `.` or `-`, starting with a letter or digit;
anything else fails with `invalid_name`. The id is also the directory name. Creating the
directory is what claims an id, so two jobs started at once never share one.

## Files

| Path | Written by | When | Contents |
| --- | --- | --- | --- |
| `meta.json` | launcher | before the supervisor starts; never changed | what to run |
| `supervisor.log` | supervisor (its stderr) | as needed | the supervisor's own diagnostics, plain text; empty normally |
| `lock` | supervisor | at start; locked until it exits | nothing (only the lock matters) |
| `events.jsonl` | supervisor | as things happen | one JSON event per line |
| `log/` | supervisor | while the command runs | the output log ([format](log-format.md)) |
| `exit.json` | supervisor (launcher if the supervisor never started) | once, at the end | how the job ended |

Directories are created with mode `0700` and files with `0600`: output and environment
variables can contain secrets. Files other than the log are replaced atomically (written to
`<name>.tmp`, then renamed), so a reader never sees half of one; ignore `*.tmp` files.

Every JSON file is a single line of UTF-8 JSON followed by a newline. Unknown fields must be
ignored: adding a field doesn't change `"v"`.

### `meta.json`

```json
{"v":1,"id":"build-1","name":"build","argv":["cargo","build"],"cwd":"/home/me/project","env":{"CARGO_TERM_COLOR":"never"},"io":"pipes","segment_size":67108864,"max_log":1073741824,"created_unix_ms":1766340000000}
```

| Field | Type | Meaning |
| --- | --- | --- |
| `v` | integer | schema version, `1` |
| `id` | string | the job id |
| `name` | string or null | the name the job was started with |
| `argv` | array of strings | the command and its arguments, run without a shell |
| `cwd` | string | absolute working directory of the command |
| `env` | object of strings | variables set on top of the environment the supervisor inherited |
| `io` | string | how the command's streams are connected: `pipes` (stdin `/dev/null`, stdout and stderr on separate pipes) |
| `segment_size` | integer | log segment size in bytes |
| `max_log` | integer | log size cap in bytes |
| `created_unix_ms` | integer | creation time, milliseconds since the Unix epoch |

Arguments, the working directory and variables must be valid UTF-8 for now; anything else fails
with `not_utf8`.

### `events.jsonl`

One object per line, appended with a single write each. A reader that finds a last line without
a newline is reading while it is written and should read it again later.

```json
{"v":1,"event":"started","unix_ms":1766340000012,"pid":41235}
{"v":1,"event":"exited","unix_ms":1766340312400,"exit_code":0,"signal":null,"error":null}
```

| `event` | Fields | Meaning |
| --- | --- | --- |
| `started` | `unix_ms`, `pid` | the command started as `pid`, which is also its process group id. Log timestamps (`ts_ns`) count from this moment |
| `log_error` | `unix_ms`, `error` | writing the output log failed; output after this is lost. Written once |
| `exited` | `unix_ms`, `exit_code`, `signal`, `error` | the job ended; same values as `exit.json`. Always the last line |

More event types will be added (for example `matched`, `stalled`); readers skip types they don't
know.

### `exit.json`

```json
{"v":1,"exit_code":null,"signal":15,"core_dumped":false,"elapsed_ms":312388,"ended_unix_ms":1766340312400,"error":null}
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

Exactly one of `exit_code`, `signal` and `error` is not null.

| `error.code` | Meaning |
| --- | --- |
| `spawn_failed` | the command couldn't be started (for example, no such program) |
| `supervisor_failed` | the supervisor couldn't start, or exited before starting the command; see `supervisor.log` |
| any other code | the supervisor hit that error (for example `log_io`) and couldn't go on |

## Job state

Readers work out the state from the files and the lock, in this order:

| State | Condition |
| --- | --- |
| `exited` | `exit.json` exists |
| `starting` | no `lock` file yet |
| `running` | `lock` exists and is locked |
| `exited` | `lock` is unlocked and `exit.json` exists now (check again: the supervisor writes `exit.json` before it unlocks) |
| `lost` | `lock` is unlocked and there is still no `exit.json`: the supervisor died without recording an exit |

The lock is a whole-file `flock` (exclusive for the supervisor). Readers test it with a
non-blocking shared lock and release it at once. The supervisor locks a `lock.tmp` file and then
renames it to `lock`, so `lock` never exists unlocked while the supervisor is alive.

`running` lasts until both of the command's pipes close and its exit is recorded. A background
process that inherited the command's stdout or stderr therefore keeps the job running after the
command itself exits, the same as a shell pipeline waits for it.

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
   after a successful start. If the supervisor exits without a handshake, the launcher records
   `supervisor_failed` in `exit.json`.

`__supervise` is internal; its interface can change in any release.
