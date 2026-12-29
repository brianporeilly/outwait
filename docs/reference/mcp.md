# MCP server

`ow mcp` offers outwait to an agent as [Model Context Protocol](https://modelcontextprotocol.io/) tools.
The client starts it and talks to it on stdin and stdout. To set it up:
[connect an agent over MCP](../how-to/connect-over-mcp.md). Why it works this way:
[ADR 0016](../explanation/decisions/0016-mcp-server-in-the-cli.md).

## Tools

The descriptions and parameters that the model sees come from `tools/list`, which is the source of truth.

| Tool | Like | Required | Optional |
| --- | --- | --- | --- |
| `run` | [`ow run`](cli.md#ow-run) | `command` | `name`, `tags`, `cwd`, `env`, `io`, `reap_s`, `wait`, and `until`, `fail_on`, `stall_s`, `timeout_s`, `tail`, `errors`, `max_bytes` as for `wait` |
| `wait` | [`ow wait`](cli.md#ow-wait) | `id` | `until`, `fail_on`, `stall_s`, `timeout_s`, `since`, `tail`, `errors`, `max_bytes` |
| `read` | [`ow read`](cli.md#ow-read) | `id` | `grep`, `context`, `head`, `tail`, `stream`, `since`, `max_bytes` |
| `status` | [`ow status`](cli.md#ow-status) | `id` | |
| `list` | [`ow ls`](cli.md#ow-ls) | | `below`, `name`, `tag`, `states`, `limit` |
| `kill` | [`ow kill`](cli.md#ow-kill) | `id` | `signal`, `grace_s` |

Differences from the CLI:

- **`command` is a list**: the program, then its arguments. For pipes or `&&`, use
  `["sh", "-c", "..."]`.
- **`cwd`** must be absolute. Without it, a job runs where the client started the server.
- **Durations** are numbers of seconds.
- **`timeout_s` defaults to 50**, under the 60 seconds after which common clients give up on a call.
  [`ow mcp --wait-timeout`](cli.md#ow-mcp) changes the default.
- **`max_bytes` defaults to 16384.** For `read` it counts output, before it is wrapped in JSON; for
  `wait` and `run` it counts the lines in their JSON form, as
  [`ow wait`](cli.md#output-in-the-report) does.
- **`tail`** is a number; for all output that fits `max_bytes`, use a large one.

## Replies

A reply is the object that the command prints with `--json`, as `structuredContent` and as text. The
[CLI reference](cli.md) describes each one; `wait`, `status` and a `run` that waits return the
[job report](cli.md#job-report).

- **A command that fails is a normal result:** see `exit_code` and `fired`.
- **`isError`** is set when outwait itself fails or can't use the arguments. The reply is then the CLI's
  error object, with the code `invalid_arguments` for the arguments. Nothing was started, unless the
  object has an `id`.
- **An unknown tool or a malformed request** is a JSON-RPC error.

## Behavior

- **Jobs are independent of the server.** They go on when a call is cancelled, when the server stops and
  when the client restarts it. All servers and the CLI share one state directory, so `list` also shows
  jobs started elsewhere, and any job can be stopped with `kill`.
- **Calls run side by side**, so a `wait` holds up nothing else.
- **Cancelling** a `wait`, or a `run` that waits, ends the waiting and not the job.
- **Tags:** jobs get the tags in the server's `OUTWAIT_TAGS`, besides those in `tags`, so a harness can
  [stop a session's jobs](../how-to/clean-up-after-a-session.md).
- **The server exits** when its stdin closes.
- **The environment** of the server is that of its jobs, and `OUTWAIT_DIR` and the
  [other variables](cli.md#environment) work as for the CLI.

## Protocol versions

- **2026-07-28**, where every request carries its version and `server/discover` lists them.
- **2025-11-25, 2025-06-18, 2025-03-26 and 2024-11-05**, for clients that open with `initialize`.

Only tools are offered: no resources, prompts, logging, progress notifications or tasks. Only stdin and
stdout are supported, not HTTP.
