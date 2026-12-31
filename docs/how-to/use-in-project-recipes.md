# Use outwait in a project's recipes

Make `just test` and `just build` run through `ow` when an agent calls them. The agent then doesn't have to remember
`ow` for the commands that matter most. People and CI still run the plain commands, and don't need `ow`.

## 1. Tell recipes that an agent is calling

Set `OUTWAIT_SHELL_TIMEOUT` in the environment of the agent's shell, to the time after which the harness stops a command, for
example `2m`. Waits end before that, and the recipes below use `ow` only where it is set.

Set it only where `ow` is [installed](install.md), or the recipes fail. The guides for [Claude Code](integrate-with-claude-code.md) and
[Codex](integrate-with-codex.md) say where; in a harness of your own, set it for every call of the shell tool.

## 2. Put `ow` in the slow recipes

With [`just`](https://just.systems/):

```just
# In an agent's shell, slow commands run through ow. People and CI run them directly.
ow := if env("OUTWAIT_SHELL_TIMEOUT", "") == "" { "" } else { "ow run --wait --" }

test *ARGS:
    {{ow}} cargo test {{ARGS}}
```

- Do this for commands that end by themselves and can take more than a minute. Quick ones gain nothing.
- Let recipes take arguments. Without them, an agent goes around the recipe to run a single test.
- For several steps, use `{{ow}} sh -c '...'` or a script. With `{{ow}}` on each line, the later steps don't run if the wait for
  an earlier one ends first.

`make` works too, but its exit code is 2 for every failure, also when only the wait ended (124 with `just`):

```make
ow := $(if $(OUTWAIT_SHELL_TIMEOUT),ow run --wait --)

test: ; $(ow) cargo test $(ARGS)
```

## 3. Explain it to the agent

If a wait ends first, `just` prints an error after the message from `ow`, which can look like a failed test. Add this to the project's
`AGENTS.md` or `CLAUDE.md`:

```markdown
Use `just build` and `just test` to build and test; both take arguments, as in `just test --test NAME`.
They can run through `ow`, which keeps a command going if your call ends first. `NAME is still
running` is not a failure, even with exit code 124: run `ow wait NAME`, and don't start the command
again. For other long commands, use `ow run --wait -- COMMAND`. Don't put `timeout` before any of them.
```

To teach the agent more of `ow`, such as how to search output, add the [agent instructions](../reference/agent-instructions.md)
as well.

## Check it works

1. `just test` in your own terminal runs the command directly, and `ow ls --here` shows no new job.
2. `OUTWAIT_SHELL_TIMEOUT=2m just test` ends with a line such as `cargo-test-1 exited with code 0 after 41.2s`.
3. `OUTWAIT_SHELL_TIMEOUT=10s just test`, for tests that take longer, says that the job is still running, and `ow wait cargo-test`
   waits for the rest.
