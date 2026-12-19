# Git and pull request conventions

## Branches

- `main` is always releasable and protected (see [CI conventions](ci.md#required-check)).
- Work happens on short-lived branches named `<owner>/<topic>`, for example `brian/wait-stall` or
  the prefix an agent harness requires.
- Rebase on `main` rather than merging `main` into your branch. Don't rewrite history on someone
  else's branch.
- Direct pushes to `main` only when the maintainer explicitly allows it (bootstrap).

## Commits: Conventional Commits

```text
<type>(<scope>)!: <summary in imperative mood, lowercase, no period>

<body: what and why, wrapped at 72 columns>

<trailers>
```

| Type | For |
| --- | --- |
| `feat` | user-visible capability |
| `fix` | user-visible bug fix |
| `perf` | performance with no behavior change |
| `refactor` | code change with no behavior change |
| `test` | tests only |
| `docs` | documentation only |
| `build` | Cargo manifests, dependencies, toolchain |
| `ci` | workflows, `justfile`, lint and tool config |
| `chore` | anything else (repo housekeeping) |

Scopes are crate short names or areas: `core`, `cli`, `mcp`, `testbin`, `docs`, `ci`, `deps`.
A `!` after the scope, or a `BREAKING CHANGE:` trailer, marks a change to a
[public contract](rust.md#public-contracts).

Rules:

- One logical change per commit; each commit passes `just check`.
- The summary says what changes for a user or maintainer, not which files moved.
- Trailers (`Co-Authored-By:` and the like) are welcome. Don't name models or vendors in the
  subject or body.

## Pull requests

- Use the template in `.github/PULL_REQUEST_TEMPLATE.md`. Fill in every section; write "n/a" when
  a section doesn't apply.
- The PR title follows the commit format; it becomes the squash commit subject.
- Keep PRs reviewable (roughly under 400 changed lines excluding snapshots and lockfiles). Split
  larger work into stacked PRs.
- List follow-up work and open questions in the PR rather than expanding scope.
- Squash-merge once `CI OK` passes and a maintainer approves.

## Changelog

`CHANGELOG.md` follows [Keep a Changelog](https://keepachangelog.com/). Every user-visible change
adds a line under `## [Unreleased]` in the same PR. Release tooling will take over generation later
(see [CI conventions](ci.md#later)).
