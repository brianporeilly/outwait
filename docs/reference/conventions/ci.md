# CI conventions

How continuous integration is set up on GitHub Actions. To add a check, follow
[add a CI check](../../how-to/add-a-ci-check.md).

## Principle: `just` is the source of truth

Every CI check has a `just` recipe that runs the same command, so `just check` locally matches CI.
CI may install tools differently (for speed), but must run the same commands with the same flags.

## Workflow: `.github/workflows/ci.yml`

Triggers: pushes to `main`, pull requests, the merge queue (`merge_group`) and manual runs.
In-progress runs for the same pull request are cancelled when a new commit is pushed.

| Job | Runs | `just` recipe |
| --- | --- | --- |
| `changes` | detects whether a Cargo workspace exists | n/a |
| `meta` | `typos`, `markdownlint-cli2`, `lychee --offline`, docs index, agent-file symlinks, `actionlint`, `zizmor` | `just meta` |
| `fmt` | `cargo fmt --all --check` | `just fmt-check` |
| `clippy` | `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` | `just lint` |
| `test` (Linux, macOS) | `cargo nextest run --profile ci` and doctests | `just test` |
| `msrv` | `cargo check` with the MSRV toolchain | `just msrv` |
| `docs` | `cargo doc` with `RUSTDOCFLAGS=-D warnings` | `just doc` |
| `deny` | `cargo deny check` (advisories, licenses, bans, sources) | `just deny` |
| `ci-ok` | fails if any job above failed or was cancelled | n/a |

Rust jobs are skipped while there's no `Cargo.toml`. The scaffold removes the `changes` job and
the skip conditions ([scaffold checklist](workspace-scaffold.md)).

## Required check

Branch protection requires exactly one check: **`CI OK`** (the `ci-ok` job). New jobs only need to
be added to its `needs` list; the protection settings don't change.

Recommended `main` ruleset (set by the maintainer in repository settings):

- require a pull request before merging; require the `CI OK` check to pass
- require linear history (squash merge)
- block force pushes and deletion
- optional: enable the merge queue (the workflow already listens for `merge_group`)

## Security rules for workflows

- **Pin every third-party action to a full commit SHA** with the version in a comment:
  `uses: owner/action@<40-hex-sha> # v1.2.3`. Dependabot keeps them current.
- **Least privilege:** the workflow sets `permissions: {}`; each job grants only what it needs
  (normally `contents: read`).
- `actions/checkout` always uses `persist-credentials: false`.
- **No `${{ }}` expressions inside `run:` scripts.** Pass values through `env:` and use `"$VAR"`.
- No `pull_request_target` or `workflow_run` triggers without an ADR.
- `zizmor` and `actionlint` check all of the above in the `meta` job.

## Toolchain and caching

- Jobs install the toolchain from `rust-toolchain.toml` with `rustup toolchain install`; no
  third-party toolchain action.
- `Swatinem/rust-cache` caches the cargo registry and `target/`.
- Extra cargo tools (`cargo-nextest`, `cargo-deny`) come from `taiki-e/install-action` as
  prebuilt binaries. `actionlint` runs from the pinned `actionlint-py` PyPI package through `pipx`.
- Environment for all jobs: `CARGO_TERM_COLOR=always`, `CARGO_INCREMENTAL=0`, `RUST_BACKTRACE=1`.
  Don't set `RUSTFLAGS` globally (it invalidates caches); pass `-D warnings` to the command.

## Dependency updates

`.github/dependabot.yml` updates GitHub Actions weekly (grouped, 7-day cooldown). The cargo
ecosystem is added at scaffold time. The Rust toolchain is bumped manually:
[update the toolchain](../../how-to/update-the-toolchain.md).

## Later

Release automation (`release-plz` for versions and changelog, `cargo-dist` for binaries) gets an
ADR when the first release is near.
