# Workspace scaffold checklist

What the Cargo workspace must contain. The first scaffold PR completed this list; it stays as the
reference for the workspace's shape and for adding a crate (see "Each crate").

## Layout

```text
Cargo.toml                       virtual workspace
Cargo.lock
crates/
  outwait-core/                  library: job dir, log format, supervisor, reader, conditions
    src/lib.rs src/sys/mod.rs
  outwait/                       CLI; binaries `outwait` and `ow`
    src/main.rs src/bin/ow.rs tests/
  outwait-mcp/                   MCP server stub (publish = false until it works)
  outwait-testbin/               test fixture binary (publish = false)
```

## Root `Cargo.toml`

- [x] `[workspace]` with `members = ["crates/*"]` and `resolver = "3"`.
- [x] `[workspace.package]`: `version = "0.0.0"`, `edition = "2024"`, `rust-version` (pinned
      toolchain minus two minor versions), `license = "MIT OR Apache-2.0"`, `repository`. Each
      crate sets its own `description`; cargo warns about an unused workspace `description` and a
      `homepage` that repeats `repository`.
- [x] `[workspace.lints]` exactly as in [Rust conventions](rust.md#lints).
- [x] `[workspace.dependencies]` with every dependency used.
- [x] `[profile.release]`: `lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`.
- [ ] `[profile.dev.package."*"]`: `opt-level = 1` if tests drive heavy processing (not needed
      yet).

## Each crate

- [x] Inherits `version`, `edition`, `rust-version`, `license`, `repository` with
      `.workspace = true`.
- [x] `[lints] workspace = true`, plus the per-crate additions for `outwait-core`.
- [x] `description`, `readme`, `keywords`, `categories` on publishable crates; `publish = false`
      on the others.
- [x] Crate-level doc comment (`//!`) saying what the crate is for.

## Expected dependencies (add each when first used, and justify it in the PR)

- core: `thiserror`, `serde`, `serde_json`, `rustix` (with the features needed), `regex`,
  `tracing`, `notify` or a thin inotify/kqueue layer (decide by ADR).
- cli: `clap` (derive), `anyhow`, `tracing-subscriber`, `anstream` or similar for color handling.
- dev: `assert_cmd`, `predicates`, `insta` (with `json`, `redactions`, `filters`), `proptest`,
  `tempfile`.

## Tests from day one

- [x] `outwait-testbin` can print scripted lines to stdout and stderr and exit with a given code.
- [x] A smoke CLI test: `outwait --version` and `--help` snapshots.
- [x] A test that `ow` and `outwait` behave identically.

## Repository wiring

- [x] CI and the `justfile` run the Rust checks unconditionally.
- [x] Renovate updates the `cargo` dependencies (`.github/renovate.json5`; Dependabot until
      [ADR 0007](../../explanation/decisions/0007-renovate-for-dependency-updates.md)).
- [x] Update `AGENTS.md` "Status" and "Repository layout".
- [x] Add a `CHANGELOG.md` entry.
- [x] `just check` passes locally and `CI OK` passes on the PR.

## Decisions to record before the code that needs them

The license is settled: [ADR 0006](../../explanation/decisions/0006-dual-mit-apache-license.md).

- [ ] File watching: proposed in
      [ADR 0009](../../explanation/decisions/0009-follow-logs-with-inotify-kqueue-and-polling.md).
- [ ] Log record format version 1: proposed in
      [ADR 0010](../../explanation/decisions/0010-output-log-format-v1.md).
