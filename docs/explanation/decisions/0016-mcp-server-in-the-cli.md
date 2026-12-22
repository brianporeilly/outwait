# 0016. The MCP server is part of the CLI, without an SDK

- **Status:** Accepted
- **Date:** 2026-12-22

## Context

Some agents reach the outside only through MCP tools, and permission rules can read a tool's fields but
not what follows `--` in a shell command. The design planned a thin server over the same operations as
the CLI, and the workspace had an empty `outwait-mcp` crate for it.

The protocol changed in version 2026-07-28: the opening `initialize` exchange is gone, and every request
carries its version. Clients of both generations will exist for a long time.

## Decision

- **`ow mcp`**, a subcommand, serves on stdin and stdout. There is nothing extra to install, and the
  server always matches the CLI. The `outwait-mcp` crate is removed.
- **Six tools:** `run`, `wait`, `read`, `status`, `list` and `kill`. Their replies are the CLI's `--json`
  objects, built by the same code, so there is one contract. `watch` streams, which a tool can't, and
  `gc` deletes, which an agent has no reason to do.
- **The command is a list**, not a shell line, so a permission rule sees the program and its arguments.
- **A wait lasts 50 seconds by default**, not the CLI's 9 minutes: common MCP clients give up on a call
  after 60 seconds. `read` returns up to 16 KiB by default, not 256 KiB, because every reply goes into
  the model's context.
- **A job that fails is a normal result.** Only outwait's own failures and unusable arguments are errors.
- **Both generations of the protocol**, chosen for each request by its metadata, as the specification
  describes for servers that support both.
- **No SDK.** A local server with only tools needs five methods, one notification and one line of JSON
  per message.

## Alternatives considered

- **The official Rust SDK (`rmcp`):** follows the protocol for us, but brings an asynchronous runtime and
  many more crates into a program that has neither, to run blocking waits that fit a thread each. We use
  its client to check our server instead. Worth another look if we need HTTP or a larger part of the
  protocol.
- **A separate `outwait-mcp` binary:** one more file to install, find and keep at the same version.
- **One tool that takes a CLI command line:** hides the command from permission rules again, and gives
  the model no schema.
- **The tasks extension for long waits:** made for this, but optional and new, so `wait` with a cursor
  would be needed anyway.

## Consequences

We follow protocol changes ourselves; a new version means editing one module. Adding a CLI option doesn't
add it to the tools: each is a separate choice, because every parameter costs context. Clients with a
limit under 50 seconds need `timeout_s` set on each wait.
