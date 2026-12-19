# 0003. Toolchain pinning and quality gates

- **Status:** Accepted
- **Date:** 2026-12-19

## Context

Contributors include agents that will make whatever change turns CI green. Gates must be strict,
reproducible and hard to weaken quietly. Unpinned toolchains and actions make CI fail or change
for reasons unrelated to the change under review.

## Decision

- Pin an exact stable toolchain in `rust-toolchain.toml`; check a separate MSRV in CI.
- Declare lints once in `[workspace.lints]` at `warn` level (clippy `all` and `pedantic` plus
  selected restriction lints); CI and `just lint` deny warnings.
- Suppress lints only with `#[expect(..., reason = "...")]`; `allow` is itself linted.
- Test with `cargo nextest` under enforced timeouts and no retries.
- Gate dependencies with `cargo deny` (licenses, advisories, bans, sources).
- Make `just` the single entry point so `just check` equals CI.
- Pin GitHub Actions to commit SHAs, give jobs least privilege, and check workflows with
  `actionlint` and `zizmor`.
- Require a single aggregate check (`CI OK`) in branch protection.

Details: [Rust](../../reference/conventions/rust.md), [testing](../../reference/conventions/testing.md),
[CI](../../reference/conventions/ci.md) conventions.

## Alternatives considered

- **Floating `stable`:** new lints break unrelated PRs without warning.
- **`-D warnings` in `RUSTFLAGS`:** invalidates build caches and blocks local iteration.
- **`cargo test` only:** no per-test timeouts or process isolation, which matter for a tool that
  spawns processes.
- **Version tags for actions:** tags are mutable; a compromised tag runs in our CI.

## Consequences

Toolchain bumps are deliberate PRs. Pedantic lints occasionally need a justified `expect`. Adding a
check means touching both the `justfile` and the workflow.
