# 0012. CLI exit codes follow `timeout(1)`

- **Status:** Accepted
- **Date:** 2026-12-21

## Context

Callers branch on an outwait command's exit status before they read any output: shell scripts
with `&&` and `$?`, CI steps, and agent harnesses that show "exit code N" next to a tool result.
`ow wait` and `ow run --wait` stand in for the command itself, so their status should mean what
the command's status would have meant. They must also say, without clashing with the command's
own codes, when the wait timed out, when outwait itself failed, and when the command never
started.

## Decision

Use the codes of GNU `timeout(1)` and `env(1)`, which shells and CI tools already treat this way:

| Code | Meaning |
| --- | --- |
| 0 | Success. For `wait` and `run --wait`: the command exited with 0. |
| 1–123 | `wait` and `run --wait`: the command's own exit code, passed through. |
| 1 | `kill`: processes of the job were still running after `SIGKILL`. |
| 124 | `wait` and `run --wait`: `--timeout` passed before the command exited. The job keeps running. |
| 125 | outwait failed: a usage error, an unknown job, an I/O error, or a job whose supervisor died without recording an exit (`lost`). |
| 127 | The command could not start (not found, not executable, bad working directory). |
| 128+N | The command was ended by signal N (as a shell reports it): 137 for `SIGKILL`, 143 for `SIGTERM`. |

`run` without `--wait`, `status` and `read` exit with 0 whenever they could do their job,
whatever state the job is in: the job's state is in their output, not in their status.

In `--json` mode a failure also prints `{"v":1,"error":{"code":"…","message":"…"}}` on stdout
(with `"id"` when the job is known), so a caller that only parses stdout still sees it. Human
mode prints `outwait: <message>` on stderr.

## Alternatives considered

- **Always 0 when outwait worked, the command's result only in the output.** Simple and never
  ambiguous, but every caller would have to parse output to learn whether the build failed, and
  `ow run --wait -- make && deploy` would deploy after a failed build.
- **Codes of our own (for example 2 for timeout, 3 for lost).** These collide with the command's
  own codes in 1–125: a test runner that exits with 2 would read as a timeout.
- **`sysexits.h` codes (64–78).** Also collide with command codes, and few tools or harnesses
  know them.

## Consequences

- A command that itself exits with 124, 125, 126 or 127 is indistinguishable by status alone
  from outwait's own meanings, as with `timeout(1)`; `--json` replies (`fired`, `exit_code`,
  `error`) tell them apart.
- 126 ("found but not executable" in shells) is not used: every spawn failure is 127, with the
  reason in `error`.
- `status` exiting 0 for a failed or lost job is deliberate; scripts that need the job's result
  use `wait`, which returns at once for a job that has already exited.
