# Rust conventions

Rules for all Rust code in this repository. Rationale:
[ADR 0003](../../explanation/decisions/0003-toolchain-and-quality-gates.md).

## Toolchain and editions

| Item | Rule |
| --- | --- |
| Toolchain | Pinned exact version in `rust-toolchain.toml` (with `rustfmt`, `clippy`). Bump with [update the toolchain](../../how-to/update-the-toolchain.md). |
| Edition | 2024 for every crate. |
| Resolver | `resolver = "3"` in the workspace root. |
| MSRV | `rust-version` in `[workspace.package]`, checked by the CI `msrv` job. Set at scaffold time to two minor versions below the pinned toolchain. Raising it is allowed; note it in `CHANGELOG.md`. |
| Lockfile | `Cargo.lock` is committed. CI builds with `--locked`. |

## Lints

Lints are declared once in the root `Cargo.toml` and every crate opts in with `[lints] workspace = true`.
Levels are `warn` so local iteration isn't blocked; CI and `just lint` turn warnings into errors.

```toml
[workspace.lints.rust]
unsafe_code = "deny"
missing_debug_implementations = "warn"
unreachable_pub = "warn"
unused_qualifications = "warn"
rust_2018_idioms = { level = "warn", priority = -1 }

[workspace.lints.clippy]
all = { level = "warn", priority = -1 }
pedantic = { level = "warn", priority = -1 }
# restriction lints we opt into
allow_attributes = "warn"
allow_attributes_without_reason = "warn"
dbg_macro = "warn"
todo = "warn"
unimplemented = "warn"
unwrap_used = "warn"
undocumented_unsafe_blocks = "warn"
# pedantic lints we turn off
module_name_repetitions = "allow"
```

Per-crate additions: `outwait-core` also sets `missing_docs = "warn"` and clippy
`print_stdout = "warn"`, `print_stderr = "warn"` (the library never prints; it writes to a writer it
is given).

Suppressing a lint:

- Use `#[expect(clippy::lint_name, reason = "why this is fine here")]` on the smallest item. `expect`
  warns when it stops being needed; `allow` is itself linted.
- Never suppress at crate level without an ADR.
- `clippy.toml` permits `unwrap`/`expect` in tests.

## Formatting

`cargo fmt` with `rustfmt.toml`. Only stable rustfmt options are allowed, so formatting doesn't
depend on nightly.

## Workspace and dependencies

- Crates live in `crates/<name>/`; names are `outwait-<part>` except the main binary crate
  `outwait`.
- Shared metadata (`version`, `edition`, `rust-version`, `license`, `repository`) is inherited
  from `[workspace.package]`.
- Every dependency is declared once in `[workspace.dependencies]` with a version, and crates use
  `dep = { workspace = true }`.
- Adding a dependency needs a one-line justification in the PR. Prefer small, maintained crates
  with compatible licenses; `cargo deny` enforces licenses, advisories, bans and sources.
- Keep default features minimal and spell out needed features.

## Errors, output and logging

- **Library (`outwait-core`):** `thiserror` enums. Every error variant maps to a stable
  `snake_case` code (for example `job_not_found`) used in JSON output.
- **Binaries:** may use `anyhow` internally, but errors reaching the user go through one function
  that renders the human message or the JSON `{"v":1,"error":{"code":...,"message":...}}`.
- **stdout carries results only.** Diagnostics, progress and logs go to stderr.
- **Logging** uses `tracing`; the binaries install `tracing-subscriber` writing to stderr, filtered
  by `OUTWAIT_LOG` (same syntax as `RUST_LOG`). Off by default.
- **Exit codes** are part of the contract and are listed in the CLI reference once it exists.
- **Panics** are bugs. Don't use `panic!`, `unwrap` or indexing that can fail on input from users,
  files or child processes.

## Unsafe and system calls

- `unsafe_code` is denied workspace-wide. A `sys` module (per crate, as needed) is the only place
  allowed to `#[expect(unsafe_code, reason = "...")]`.
- Every `unsafe` block has a `// SAFETY:` comment saying why each requirement holds.
- Prefer `rustix` for system calls, then `nix`, then `libc`.
- **Never `fork()` without `exec()`.** Forking a multithreaded process and running Rust code in the
  child is undefined behavior territory. The supervisor is started by spawning our own binary
  (`outwait __supervise <job-dir>`) with `std::process::Command`; `pre_exec` hooks may only call
  async-signal-safe functions (`setsid`, `prctl`, `dup2`).
- Platform code is behind `#[cfg(target_os = ...)]` inside `sys` modules. Linux and macOS must both
  compile; CI tests both, macOS [only after the merge](ci.md#tests-on-macos).

## Public contracts

These are versioned contracts. Changing them needs reference docs, snapshot tests and
`CHANGELOG.md` updated in the same PR:

- CLI flags and subcommands (derived with `clap`).
- JSON output. Every top-level object has `"v": 1`. Adding fields is compatible; removing,
  renaming or changing a field's meaning bumps `v`.
- Exit codes.
- On-disk job directory layout and the log record format (versioned header).

## API and code style

- Public items in library crates have doc comments; examples in docs are doctests.
- Prefer plain functions and data structs over trait hierarchies; add a trait when there are two
  implementations or a test seam needs it.
- No `async`. The tool is process- and file-bound; use threads and blocking I/O plus
  inotify/kqueue. Revisit only through an ADR.
- Use `std::time::Instant` for durations and timeouts, never wall-clock time.
