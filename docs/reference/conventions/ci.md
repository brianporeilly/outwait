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
| `meta` | `typos`, `markdownlint-cli2`, `lychee --offline`, docs index, agent-file symlinks, `actionlint`, `zizmor`, Renovate config | `just meta` |
| `fmt` | `cargo fmt --all --check` | `just fmt-check` |
| `clippy` | `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` | `just lint` |
| `test` (Linux; macOS [after the merge](#tests-on-macos)) | `cargo nextest run --profile ci` and doctests | `just test` |
| `msrv` | `cargo check` with the MSRV toolchain | `just msrv` |
| `docs` | `cargo doc` with `RUSTDOCFLAGS=-D warnings` | `just doc` |
| `deny` | `cargo deny check` (advisories, licenses, bans, sources) | `just deny` |
| `ci-ok` | fails if any job above failed or was cancelled | n/a |

`meta` also runs the tests for the commit title checker (`just commit-title-tests`) and for the
release scripts (`just release-script-tests`). The PR title
itself is checked by a separate workflow, `.github/workflows/pr-title.yml` (`just commit-title`).

### Tests on macOS

They run on pushes to `main` and in manual runs, not on pull requests: GitHub's macOS runners can be
unavailable for hours, which blocked merges.

- **To test a branch on macOS before merging**, choose **Run workflow** on it in **Actions → CI**. Do this for changes
  to platform code.
- **If they fail on `main`**, fix that first. If the job got no runner, re-run it.
- A release can't skip them: the `Release` workflow runs them too, before it creates the draft.

## Workflow: `.github/workflows/release.yml`

Started by hand on `main`, it tests and builds the binaries and creates a draft release
([release a new version](../../how-to/release.md)). On PRs that touch the release files, `Cargo.toml`
or the toolchain, it builds without creating a release. It isn't a required check, because it doesn't
run on every PR. It never uses a build cache. It also packs the crates and builds them from those packages (`just package`), so
that a problem shows before the release.

## Workflow: `.github/workflows/publish-crates.yml`

Publishes the crates to crates.io when a maintainer publishes a GitHub release, with
[trusted publishing](https://crates.io/docs/trusted-publishing) instead of a stored token
([ADR 0029](../../explanation/decisions/0029-publish-to-crates-io.md)). crates.io knows the workflow by its file name and
its environment, `crates-io`: renaming either breaks publishing until the settings of both crates follow.

## Required checks

Branch protection requires two checks:

- **`CI OK`** (the `ci-ok` job in `ci.yml`). New CI jobs only need to be added to its `needs` list;
  the protection settings don't change.
- **`Conventional PR title`** (`pr-title.yml`). It lives in its own workflow because it must rerun
  when a title is edited, without rerunning all of CI. See
  [git and PR conventions](git-and-prs.md#pr-titles-conventional-commits-enforced).

Recommended `main` ruleset and settings (set by the maintainer in repository settings):

- require a pull request before merging; require both checks to pass
- allow squash merging only, with the default commit message set to **Pull request title**
- require linear history
- block force pushes and deletion
- optional: enable the merge queue (the workflow already listens for `merge_group`)

## Security rules for workflows

- **Pin every third-party action to a full commit SHA** with the version in a comment:
  `uses: owner/action@<40-hex-sha> # v1.2.3`. Renovate keeps them current.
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
- Extra cargo tools come from `taiki-e/install-action` as prebuilt binaries, always with an exact
  version (`tool: cargo-nextest@0.9.154`) so CI doesn't change under us. `actionlint` runs from the pinned `actionlint-py` PyPI package through `pipx`.
- Environment for all jobs: `CARGO_TERM_COLOR=always`, `CARGO_INCREMENTAL=0`, `RUST_BACKTRACE=1`.
  Don't set `RUSTFLAGS` globally (it invalidates caches); pass `-D warnings` to the command.

## Dependency updates

[Renovate](https://docs.renovatebot.com/) proposes all dependency updates, configured in
`.github/renovate.json5` ([ADR 0007](../../explanation/decisions/0007-renovate-for-dependency-updates.md)).

| What | How it's updated | Commit type |
| --- | --- | --- |
| Rust crates, minor and patch | one grouped PR per week; `Cargo.toml` minimums are bumped too | `build(deps)` |
| Rust crates, major | one PR per crate | `build(deps)` |
| `Cargo.lock` (transitive crates) | weekly lock file maintenance (`cargo update`) | `build(deps)` |
| GitHub Actions | one grouped PR per week; SHA pins with version comments | `ci` |
| Rust toolchain (`rust-toolchain.toml`) | one PR per release; follow [update the toolchain](../../how-to/update-the-toolchain.md) | `build(toolchain)` |
| Tool versions in CI: `install-action` tools (`cargo-nextest@…`, `cargo-deny@…`), `ACTIONLINT_VERSION`, `RENOVATE_VERSION` (also in the `justfile`) | one PR per release | `ci` |

Rules:

- Updates wait 7 days after release (`minimumReleaseAge`) before Renovate proposes them. Security
  fixes skip the wait and the weekly schedule.
- Renovate PRs pass the same checks as any PR; nothing merges automatically.
- The Dependency Dashboard issue lists pending and rate-limited updates.
- To pin a new version string in a workflow, put it in an `env:` variable and add a
  `customManagers` entry so Renovate can find it.
- `just renovate` validates the configuration; CI runs it in the `meta` job.
