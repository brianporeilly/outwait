# Workspace scaffold checklist

What the first Cargo scaffold PR must contain. It turns the conventions in this folder into
files. Tick everything, or record in the PR why an item is deferred.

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

- [ ] `[workspace]` with `members = ["crates/*"]` and `resolver = "3"`.
- [ ] `[workspace.package]`: `version = "0.0.0"`, `edition = "2024"`, `rust-version` (pinned
      toolchain minus two minor versions), `license` (maintainer decision), `repository`,
      `homepage`, `description`.
- [ ] `[workspace.lints]` exactly as in [Rust conventions](rust.md#lints).
- [ ] `[workspace.dependencies]` with every dependency used.
- [ ] `[profile.release]`: `lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`.
- [ ] `[profile.dev.package."*"]`: `opt-level = 1` if tests drive heavy processing.

## Each crate

- [ ] Inherits `version`, `edition`, `rust-version`, `license`, `repository` with
      `.workspace = true`.
- [ ] `[lints] workspace = true`, plus the per-crate additions for `outwait-core`.
- [ ] `description`, `readme`, `keywords`, `categories` on publishable crates; `publish = false`
      on the others.
- [ ] Crate-level doc comment (`//!`) saying what the crate is for.

## Starting dependencies (justify each in the PR)

- core: `thiserror`, `serde`, `serde_json`, `rustix` (with the features needed), `regex`,
  `tracing`, `notify` or a thin inotify/kqueue layer (decide by ADR).
- cli: `clap` (derive), `anyhow`, `tracing-subscriber`, `anstream` or similar for color handling.
- dev: `assert_cmd`, `predicates`, `insta` (with `json`, `redactions`, `filters`), `proptest`,
  `tempfile`.

## Tests from day one

- [ ] `outwait-testbin` can print scripted lines to stdout and stderr and exit with a given code.
- [ ] A smoke CLI test: `outwait --version` and `--help` snapshots.
- [ ] A test that `ow` and `outwait` behave identically.

## Repository wiring

- [ ] Remove the `changes` job and its `if:` conditions from `.github/workflows/ci.yml`.
- [ ] Remove `rust_guard` from the `justfile` recipes.
- [ ] Add the `cargo` ecosystem to `.github/dependabot.yml` (weekly, grouped minor and patch, 7-day
      cooldown, `build(deps)` prefix).
- [ ] Add `license` allow-list confirmation in `deny.toml` matching the chosen license.
- [ ] Update `AGENTS.md` "Status" and "Repository layout".
- [ ] Add a `CHANGELOG.md` entry.
- [ ] `just check` passes locally and `CI OK` passes on the PR.

## Decisions to record before or with the scaffold

- [ ] License (maintainer).
- [ ] File watching: `notify` crate vs. direct inotify/kqueue.
- [ ] Log record format version 1 (header, framing, index).
