# Use outwait from Codex

Teach the Codex CLI to run long commands through outwait, so its shell calls return quickly and
the output of builds, test suites and servers is kept.

## 1. Install `ow`

There is no release yet; build it from the repository with a Rust toolchain:

```sh
cargo install --locked --git https://github.com/brianporeilly/outwait outwait
```

This installs `outwait` and `ow` into `~/.cargo/bin`. Make sure that directory is on the `PATH`
Codex's shell sees.

## 2. Add the instructions

Codex reads `AGENTS.md` files: one in the repository for a project, and one in `~/.codex/` for
all of them. Copy the block from [agent instructions](../reference/agent-instructions.md) into
either.

Codex gives each shell command a time limit. Set step 3's `--timeout` comfortably below it, so
`ow wait` returns a report before the command is cut off, and Codex calls it again for a longer
job.

## 3. Keep the state directory inside the sandbox

outwait keeps jobs in `~/.local/state/outwait` by default. When Codex runs commands in a sandbox
that only allows writes to the workspace, `ow run` fails to create the job there. Point
`OUTWAIT_DIR` inside the workspace instead, and keep it out of git:

```sh
export OUTWAIT_DIR="$PWD/.outwait"
echo '.outwait/' >> .gitignore
```

Set the variable where Codex's shell picks it up (your shell profile, or Codex's environment
settings), or add to the instructions: "Prefix `ow` commands with `OUTWAIT_DIR=.outwait`."

If the sandbox also forbids pseudo-terminals, jobs still run, with a warning that their output may
arrive late. Add `--io pipes` to the instruction's `ow run` to accept that without the warning.

## Check it works

1. Ask Codex to "start `sleep 30 && echo done` with outwait, then check on it".
2. It should call `ow run --name … -- sh -c 'sleep 30 && echo done'`, then `ow wait … --json`.
3. While it waits, `OUTWAIT_DIR=… ow status NAME` in your own terminal shows the job running.
4. Once Codex's command has returned, the job must still be there, and `ow read NAME` shows
   `done`. If the job is gone or `lost`, the harness stopped the supervisor when the command
   ended; outwait starts its supervisor in a new session to survive that, so please
   [report it](https://github.com/brianporeilly/outwait/issues) with your Codex version and
   sandbox settings.
