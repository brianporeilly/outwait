# Git and pull request conventions

Rationale: [ADR 0008](../../explanation/decisions/0008-conventional-commits-and-semver.md).

## Branches and merging

- `main` is always releasable and protected (see [CI conventions](ci.md#required-checks)).
- Work happens on short-lived branches named `<owner>/<topic>`, for example `brian/wait-stall` or
  the prefix an agent harness requires.
- **Only squash merges.** Each PR becomes exactly one commit on `main`, and **the PR title is that
  commit's subject**. GitHub appends the PR number: `feat(cli): add --stall to wait (#12)`.
- Rebase on `main` rather than merging `main` into your branch. Don't rewrite history on someone
  else's branch.

## PR titles: Conventional Commits (enforced)

```text
<type>(<scope>)!: <summary>
```

The `PR title` workflow checks every title (the `Conventional PR title` check), using
`scripts/check-commit-title.sh`. Check a title locally with `just commit-title "feat(cli): ..."`.

| Type | For | Release effect |
| --- | --- | --- |
| `feat` | user-visible capability | minor |
| `fix` | user-visible bug fix | patch |
| `perf` | performance with no behavior change | patch |
| `refactor` | code change with no behavior change | none |
| `test` | tests only | none |
| `docs` | documentation only | none |
| `build` | Cargo manifests, dependencies, toolchain | none |
| `ci` | workflows, `justfile`, lint and tool config | none |
| `chore` | anything else (repo housekeeping) | none |
| `revert` | reverting an earlier change | as the reverted change |

| Scope | For |
| --- | --- |
| `core`, `cli`, `testbin` | one crate (`outwait-core`, `outwait`, `outwait-testbin`) |
| `mcp` | the MCP server, in the `outwait` crate |
| `docs`, `ci` | an area, when the type alone is ambiguous |
| `deps`, `toolchain` | dependency and toolchain updates (used by Renovate) |
| `release` | release preparation |

The scope is optional; leave it out when a change spans several. To add a scope, add it to
`SCOPES` in `scripts/check-commit-title.sh` and to this table in the same PR.

Rules the check enforces:

- a known type, and a known scope if one is given;
- a colon and one space, then a summary that starts lowercase (acronyms like `JSON` are fine) and doesn't end with a
  period;
- at most 72 characters, so the subject fits once GitHub appends `(#NN)`.

Also accepted: titles made by GitHub's Revert button (`Revert "feat: ..."`).

Rules for humans and agents (not machine-checked):

- **Breaking changes** to a [public contract](rust.md#public-contracts) put `!` after the type or
  scope: `feat(cli)!: rename --until to --match`. The `!` must be in the title, because only the
  title reaches `main`.
- The summary says what changes for a user or maintainer, in imperative mood
  ("add", not "added" or "adds").
- One logical change per PR. If the title needs "and", consider two PRs.

## Commits on your branch

Branch commits disappear into the squash, so their messages are for reviewers. Writing them as
Conventional Commits is encouraged, and `just hooks` installs an optional `commit-msg` hook that
checks them (it ignores `fixup!`, `squash!` and merge commits).

- Each commit should pass `just check`.
- Wrap bodies at 72 columns; explain what and why.
- Trailers (`Co-Authored-By:` and the like) are welcome. Don't name models or vendors in the subject
  or body.

## Pull requests

- Use the template in `.github/PULL_REQUEST_TEMPLATE.md`. Fill in every section; write "n/a" when
  a section doesn't apply.
- Keep PRs reviewable (roughly under 400 changed lines excluding snapshots and lockfiles). Split
  larger work into stacked PRs.
- List follow-up work and open questions in the PR rather than expanding scope.
- Merge (squash) once the required checks pass and a maintainer approves.

## Versioning and releases

outwait follows [Semantic Versioning](https://semver.org/). The version bump comes from the
Conventional Commit types since the last release (table above): `!` (breaking) is major, `feat` is
minor, `fix` and `perf` are patch.

While the version is `0.y.z`, Cargo treats the minor number as the breaking one, so: breaking
changes bump the minor version, everything else that is releasable bumps the patch version.

- Every crate has the same version, and releases are tagged `v0.1.0`.
- `CHANGELOG.md` follows [Keep a Changelog](https://keepachangelog.com/), and every user-visible
  change adds a line under `## [Unreleased]` in the same PR.
- A maintainer picks the version and publishes the release: [release a new version](../../how-to/release.md),
  [ADR 0015](../../explanation/decisions/0015-releases-are-drafted-by-our-own-workflow.md).
- The Rust API of `outwait-core` is internal, so changes to it don't count for the version
  ([ADR 0029](../../explanation/decisions/0029-publish-to-crates-io.md)).
