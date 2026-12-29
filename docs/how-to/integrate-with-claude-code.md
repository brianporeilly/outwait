# Use outwait from Claude Code

Teach Claude Code to run long commands through outwait, so builds, test suites and servers keep
their output, don't block the conversation, and can be stopped cleanly.

To give it tools instead of shell commands, [connect it over MCP](connect-over-mcp.md).

## 1. Install `ow`

[Install outwait](install.md), then check that Claude Code's shell finds it: `ow --version`.

## 2. Add the instructions

Copy the block from [agent instructions](../reference/agent-instructions.md) into `CLAUDE.md`, in
the project (for one repository) or in `~/.claude/CLAUDE.md` (for all of them).

Claude Code's Bash tool stops a command after 2 minutes unless the call asks for more (up to 10
minutes). Either:

- keep the default wait of 9 minutes and add: "When running `ow wait` or `ow run --wait`, set the Bash tool's
  timeout to 10 minutes", or
- set `OUTWAIT_SHELL_TIMEOUT` to `2m` under `env` in `.claude/settings.json`. Waits then end after 100 seconds, and Claude
  calls `ow wait` again.

## 3. Wait in the background (optional)

Claude Code can run a Bash command in the background and tells Claude when it exits. That turns
`ow wait` into a notification, with no time limit to work around. Add to the instructions:

```markdown
For a job that will take longer than a few minutes, run `ow wait NAME --json --timeout none` as
a background Bash command and keep working; you are told when it finishes. Use
`--until`/`--fail-on` the same way to be told when a server is ready or a failure appears.
```

## 4. Stream events with Monitor (optional)

Claude Code's Monitor tool runs a command and delivers each line it prints as an event.
`ow watch` prints one JSON line per output line, so filtered output becomes a stream of events:

```sh
ow watch build --json --grep '(error|warning|FAILED)'
```

The last line has `"event": "end"` with the exit code, and `watch` exits when the job is over.

## 5. Allow the read-only commands (optional)

To stop permission prompts for commands that only look at jobs, allow them in
`.claude/settings.json`:

```json
{
  "permissions": {
    "allow": [
      "Bash(ow wait:*)",
      "Bash(ow status:*)",
      "Bash(ow read:*)",
      "Bash(ow watch:*)"
    ]
  }
}
```

Leave `ow run` and `ow kill` to ask. A rule like `Bash(ow run:*)` would allow **any** command,
since the command to run comes after `--`, and a rule that matches on the command string can't see
it as a separate command.

## 6. Refuse patterns that lose time or exit codes (optional)

Instructions get forgotten in a long session. A hook can refuse builds or tests piped into
`tail` or `grep`, and loops that `ow wait` can replace, and tell Claude what to run instead. In `.claude/settings.json`:

```json
{
  "hooks": {
    "PreToolUse": [
      { "matcher": "Bash", "hooks": [{ "type": "command", "command": "ow suggest --hook" }] }
    ]
  }
}
```

The waits it suggests end before Claude Code's default limit of 2 minutes for a command. If you raised that
limit, for example to 30 minutes with `BASH_DEFAULT_TIMEOUT_MS`, set `OUTWAIT_SHELL_TIMEOUT` to `30m`, so that
a long build takes one call instead of many.

[`ow suggest`](../reference/cli.md#ow-suggest) lists what it refuses. Try it on a command first:

```sh
ow suggest 'cargo test 2>&1 | tail -20'
```

## Check it works

Ask Claude to "run the test suite with outwait and tell me how it went". It should call
`ow run --name test -- …`, then `ow wait test --json`, and answer from `exit_code` and `tail`.
`ow status test` in your own terminal shows the same job.
