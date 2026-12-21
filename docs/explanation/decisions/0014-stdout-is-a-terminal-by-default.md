# 0014. stdout is a terminal by default

- **Status:** Accepted
- **Date:** 2026-12-21

## Context

Most programs hold back output in blocks of 4 KiB or more when stdout isn't a terminal. On a pipe,
a server's `Listening on :8080` can arrive minutes late or only at exit, so `--until`, `--stall`
and `watch` act on stale output. A terminal fixes that, but it also invites programs to start
pagers, ask questions, draw progress bars and use color, and it merges stdout and stderr.

## Decision

`ow run --io MODE` chooses how the command is connected:

| Mode | stdin | stdout | stderr |
| --- | --- | --- | --- |
| `hybrid` (default) | `/dev/null` | terminal | pipe |
| `pty` | terminal | the same terminal | the same terminal |
| `pipes` | `/dev/null` | pipe | pipe |

- **In `hybrid` the terminal isn't the controlling terminal.** Opening `/dev/tty` fails, so a
  program that wants a password fails at once instead of waiting for one. In `pty` it is the
  controlling terminal, in a new session, as in a terminal window.
- **The terminal passes output through unchanged** (`OPOST` off): `\n` isn't turned into `\r\n`,
  so the log holds what the command wrote in every mode. It is 120 columns by 40 rows.
- **Environment:** in `hybrid` and `pty` the command gets `TERM=xterm-256color`, `PAGER=cat` and
  `GIT_PAGER=cat`. Values from `--env` win. `pipes` changes nothing.
- **No terminal available** (some sandboxes forbid them): `hybrid` runs as `pipes`, the `started`
  event records that, and reports carry a warning. `pty` fails to start, since it was asked for.

## Alternatives considered

- **`pipes` by default:** the plainest, but late output breaks the features outwait exists for.
- **`pty` by default:** the most faithful, but it loses the split between stdout and stderr, and
  prompts wait forever.
- **A second terminal for stderr:** stderr is rarely held back, and progress bars and spinners
  mostly go there when it is a terminal. A pipe keeps it quiet.
- **Variables such as `PYTHONUNBUFFERED=1` or `stdbuf`:** each works for some programs only, and
  a terminal makes them unnecessary.
- **`TERM=dumb`:** quieter, but drops color, which is recorded on purpose and stripped when shown.
- **Failing when `hybrid` has no terminal:** would make outwait unusable in those sandboxes over
  something the user didn't ask for.

## Consequences

- Programs behave more as they do in a terminal: color on stdout, and some progress output that
  the normalized view collapses. Programs that check stderr for color won't use it there.
- Tools that redraw several lines on stdout leave the redraws in the log; use `--io pipes`.
- In `pty` nothing answers a prompt yet; `--stall` reports it as `likely_prompt`. When the command
  exits, the system hangs up its terminal, which usually ends background processes it left in its
  process group.
- A pager set in a tool's own configuration (other than git's) can still start.
