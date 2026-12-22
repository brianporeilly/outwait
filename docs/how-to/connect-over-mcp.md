# Connect an agent over MCP

Give an agent outwait's operations as tools instead of shell commands. Prefer this when the agent has no
shell, or when you want permission rules that see the program being run. The tools are described in the
[MCP server reference](../reference/mcp.md).

## 1. Add the server

[Install outwait](install.md), then register `ow mcp` as a local (stdio) server.

Claude Code:

```sh
claude mcp add --scope user outwait -- ow mcp
```

Codex, in `~/.codex/config.toml`:

```toml
[mcp_servers.outwait]
command = "ow"
args = ["mcp"]
```

Most other clients take JSON like this:

```json
{
  "mcpServers": {
    "outwait": { "command": "ow", "args": ["mcp"] }
  }
}
```

If the client can't find `ow`, give its full path (`command -v ow`).

## 2. Tell the agent when to use it

The server tells clients how to use its tools, but not every client passes that on. Add to the agent's
instructions:

```markdown
Run commands that can take more than a minute (builds, test suites, servers, installs) with the outwait
`run` tool, with an absolute `cwd`, not in a shell. If `wait` returns `fired: "timeout"`, the job is
still running: call `wait` again. Search output with `read` and `grep` instead of reading all of it.
```

Don't combine this with the shell [agent instructions](../reference/agent-instructions.md): pick one way
per agent. Both see the same jobs, so you can follow them with `ow ls` and `ow watch` in a terminal.

## 3. Match the client's time limit

A `wait` returns after 50 seconds, because common clients give up on a call after 60. If yours allows longer
calls, a longer wait saves calls; if it allows less, a shorter one is needed. Set it in the command that
starts the server, a little below the client's limit:

```sh
ow mcp --wait-timeout 9m
```

A call's own `timeout_s` wins over this.

## 4. Allow the read-only tools (optional)

`wait`, `read`, `status` and `list` change nothing, and say so in their annotations. In Claude Code's
`.claude/settings.json`:

```json
{
  "permissions": {
    "allow": [
      "mcp__outwait__wait",
      "mcp__outwait__read",
      "mcp__outwait__status",
      "mcp__outwait__list"
    ]
  }
}
```

Leave `run` and `kill` to ask: `run` can start any program.

## Check it works

Ask the agent to "run `sleep 5 && echo done` with outwait and wait for it". It should call `run`, then
`wait`, and report `done`. `ow ls` in your terminal shows the job.
