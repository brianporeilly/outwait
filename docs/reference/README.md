# Reference

Exact, complete descriptions to look up while working.

- [Agent instructions](agent-instructions.md): a block to paste into an agent's instructions so
  it runs long commands through outwait.
- [Conventions](conventions/README.md): rules for code, tests, CI, git and docs.
- [CLI](cli.md): commands, flags, JSON replies and exit codes.
- [MCP server](mcp.md): `ow mcp`, its tools and the protocol versions it speaks.
- [Job directory](job-directory.md): where jobs live, ids, `meta.json`, `events.jsonl`,
  `exit.json`, the lock and how state is derived (version 1).
- [Output log format](log-format.md): byte layout of a job's output log (version 1).

Planned: a JSON Schema for `--json` replies.
