# Agent instructions

A block of instructions that teaches a coding agent to use outwait for long commands. Paste it
into the agent's instructions file (`AGENTS.md`, `CLAUDE.md`) or system prompt. The
[how-to guides](../how-to/README.md#using-outwait) say where, per harness, and what to adjust.

It assumes the `ow` binary is on the agent's `PATH`. If the harness stops a command after some time, set
`OUTWAIT_SHELL_TIMEOUT` to that limit in the agent's environment, for example `2m`: waits then end before it.

Agents use `ow` more reliably if the project's own build and test commands call it:
[use outwait in a project's recipes](../how-to/use-in-project-recipes.md).

````markdown
## Long-running commands

Run commands that can take more than a minute (builds, test suites, container builds, servers,
installs, scans) with `ow` instead of directly, `nohup`, or `&`. The output is kept in full and
nothing is lost if a tool call times out.

1. Start: `ow run -- COMMAND ARGS...`. It prints a job id such as `cargo-test-1` at once. The
   name is made from the command, and `NAME` alone (`cargo-test`) means its newest job. Choose a name with
   `--name NAME` if you run several commands like it. Don't put `timeout` before the command: the job is meant to go on
   when a wait ends.
2. For a server or watcher, start and wait until it is ready in one step:
   `ow run --name server --until 'Listening on' --fail-on '^(error|panic)' -- COMMAND`.
3. Wait: `ow wait NAME --json`. It returns when the command exits and prints JSON
   with `exit_code`, `elapsed_s`, the last lines of output (`tail`) and `warnings`; if the command
   failed, also the lines that look like errors (`errors`). Read these before anything else. Its exit
   code is the command's own. Add `--until REGEX` or `--fail-on REGEX` to stop at a line, and
   `--stall 2m` to stop if the output goes quiet (`likely_prompt: true` means it is waiting for
   input; it will not get any, so stop it and rerun it non-interactively).
4. If `fired` is `timeout` or `stall`, the job is still running: call `ow wait NAME` again, or
   `ow kill NAME` to stop it.
5. Read output in bounded slices, never all at once: `ow read NAME --tail 50`,
   `ow read NAME --stream err --tail 50`, or page with `ow read NAME --json --max-bytes 64K` and
   then `--since CURSOR` from the reply. To find something, search instead of reading:
   `ow read NAME --grep 'error|FAILED' -C 3 --head 20`.
6. `ow status NAME --json` shows state, exit code, sizes and idle time without any output.
7. Stop a job and everything it started: `ow kill NAME`. If a reply has `lingering` or a warning
   about processes left running, stop them with `ow kill NAME` once they are not needed.
8. `ow ls --here` lists the jobs started in this project, newest first, to find an earlier one.
````

## Why each rule is there

- **`ow run` instead of `&` or `nohup`:** the job survives the tool call, its output is recorded
  with timestamps, and `kill` reaches everything it started.
- **`--json`:** the reply is one object, so the agent reads fields instead of parsing prose.
- **No `--timeout`:** a `wait` that returns before the harness kills the tool call hands back a
  report; a killed tool call hands back nothing. The default is 9 minutes, or what fits
  `OUTWAIT_SHELL_TIMEOUT`; see [Timeout](cli.md#timeout).
- **Bounded reads:** a full log can be megabytes; `--tail` and `--max-bytes` keep the context
  small, and the [normalized view](cli.md#normalized-view) already removes progress-bar redraws
  and escape codes.
- **`likely_prompt`:** an agent can't answer an interactive prompt through outwait, so the useful
  move is to rerun with a non-interactive flag (`-y`, `--yes`, `CI=1`).
