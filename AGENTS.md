# AGENTS.md

Instructions for anyone, human or AI agent, changing this repository. `CLAUDE.md` and `GEMINI.md`
are symlinks to this file: **edit only `AGENTS.md`**. Keep this file short; details live in
[`docs/`](docs/README.md) and this file links to them.

## What outwait is

A daemonless Rust CLI (`outwait`, alias `ow`) that runs long commands in the background, records
all their output with timestamps, and lets callers read, search, wait on, watch and kill them, with
replies sized for an agent's context window. Read [the design](docs/explanation/design.md) before
changing behavior.

**Status:** early implementation. The Cargo workspace is scaffolded and CI runs on it, but no
commands work yet. New crates follow the
[workspace scaffold checklist](docs/reference/conventions/workspace-scaffold.md).

## Read before you change something

| If you are about to... | Read first |
| --- | --- |
| change behavior, flags, output or on-disk layout | [design](docs/explanation/design.md), [decisions](docs/explanation/decisions/README.md) |
| write or change Rust code | [Rust conventions](docs/reference/conventions/rust.md) |
| write or change tests | [testing conventions](docs/reference/conventions/testing.md) |
| touch CI, `justfile` or tool config | [CI conventions](docs/reference/conventions/ci.md), [add a CI check](docs/how-to/add-a-ci-check.md) |
| commit, branch or open a PR | [git and PR conventions](docs/reference/conventions/git-and-prs.md) |
| write or move documentation | [documentation conventions](docs/reference/conventions/documentation.md) |
| make a decision others must follow | [record a decision](docs/how-to/record-a-decision.md) |

## Commands

All checks go through [`just`](justfile). `just check` runs what CI runs; run it before every
commit.

```sh
just            # list recipes
just check      # everything CI runs: meta + fmt-check + lint + test + doc + deny
just meta       # spelling, markdown, links, docs index, agent-file symlinks, workflows
just fmt        # format Rust code
just lint       # clippy, warnings are errors
just test       # nextest + doctests
just setup      # print the commands that install the required tools
```

Tool setup: [run checks locally](docs/how-to/run-checks-locally.md).

## Ground rules

1. **Never weaken a gate to get green.** Don't add `#[allow(...)]` (use
   `#[expect(lint, reason = "...")]`), don't skip, ignore or loosen tests, don't lower lint levels,
   and don't edit `deny.toml`, `_typos.toml` or CI to admit a failure without explaining why in the
   PR. A flaky test is a bug: fix it or report it, don't retry it.
2. **Docs ship with the change.** Any change to behavior, flags, output, exit codes or conventions
   updates the matching doc in the same commit, in the right
   [Diátaxis quadrant](docs/reference/conventions/documentation.md).
3. **Decisions become ADRs.** If you choose between real alternatives that others must follow,
   [record a decision](docs/how-to/record-a-decision.md). Don't silently contradict an accepted ADR:
   supersede it.
4. **Contracts are stable.** CLI flags, JSON output (versioned with `"v"`), exit codes and the
   on-disk job layout are public contracts. Changing one needs the reference doc, snapshot tests and
   `CHANGELOG.md` updated together.
5. **Stay in scope.** Do what the task asks. Put follow-ups in the PR description under
   "Follow-ups", not into the diff.
6. **No model or vendor names** in code, comments, docs or test data. Commit trailers your own tool
   requires are fine.
7. **No secrets, no generated files** in commits, except `Cargo.lock` and test snapshots.
8. **Long-running commands:** never pipe a long command straight into `grep` or `head`; write full
   output to a file (for example under `target/`) and read or search that. Once `ow` works, use it
   for this: we eat our own cooking.

## Repository layout

```text
Cargo.toml           workspace: shared metadata, dependencies, lints, profiles
crates/
  outwait-core/      library: job dir, log, supervisor, readers (no printing)
  outwait/           CLI; binaries `outwait` and `ow`
  outwait-mcp/       MCP server (stub)
  outwait-testbin/   scriptable fixture process for tests
AGENTS.md            this file (CLAUDE.md, GEMINI.md -> AGENTS.md)
docs/                Diátaxis: tutorials/ how-to/ reference/ explanation/
  explanation/design.md        the design; start here
  explanation/decisions/       ADRs (numbered, immutable once accepted)
  reference/conventions/       rules for code, tests, CI, git, docs
justfile             single entry point for every check
scripts/             small repo-maintenance scripts used by just and CI
.github/             CI workflow, Renovate config, issue and PR templates
.config/nextest.toml test runner profiles
rust-toolchain.toml  pinned toolchain; rustfmt.toml, clippy.toml, deny.toml: tool config
LICENSE-MIT, LICENSE-APACHE   dual license (ADR 0006)
```

## Git workflow (summary)

- Branch from `main` as `<owner>/<topic>` (agents use whatever prefix their harness requires).
- Only squash merges, so **the PR title becomes the commit on `main`**. It must be a
  [Conventional Commit](docs/reference/conventions/git-and-prs.md) with a known type and scope,
  for example `feat(cli): add --stall to wait`; breaking changes need `!`. CI checks the title;
  check it yourself with `just commit-title "..."`.
- Open the PR using the template; `CI OK` and `Conventional PR title` must pass.
- Versions follow SemVer. Only a maintainer publishes a release ([how](docs/how-to/release.md)).
- During bootstrap the maintainer may authorize direct pushes to `main`. Only do that when told to.

## Rust in one screen

Full rules: [Rust conventions](docs/reference/conventions/rust.md).

- Edition 2024, toolchain pinned in `rust-toolchain.toml`, MSRV in `[workspace.package]`.
- Lints come from `[workspace.lints]`; CI denies warnings. Suppress only with
  `#[expect(..., reason = "...")]`.
- `unsafe` is denied except in `sys` modules, and every `unsafe` block has a `// SAFETY:` comment.
  Prefer `rustix` over `libc`. **Never `fork()` without `exec`**: the supervisor is started by
  re-executing our own binary.
- Library errors use `thiserror` with stable error codes; stdout carries results only, diagnostics
  go to stderr through `tracing`.
- Dependencies are declared once in `[workspace.dependencies]`; a new dependency needs a one-line
  justification in the PR.

## Testing in one screen

Full rules: [testing conventions](docs/reference/conventions/testing.md).

- Runner is `cargo nextest`; every test has a timeout through `.config/nextest.toml`.
- Process tests drive `outwait-testbin` (scripted output, timing, colors, prompts, daemonizing
  children), never real tools, and never fixed `sleep`s: wait on a condition with a deadline.
- Each test uses its own temporary `OUTWAIT_DIR`.
- CLI output (human and JSON) is snapshot-tested with `insta`, with timestamps and ids redacted.
- Parsers and normalizers get `proptest` property tests.

## When unsure

Stop and ask the maintainer rather than guess, especially about contracts, ADRs or anything
destructive. If you can't ask, choose the reversible option and list the question in the PR under
"Open questions".
