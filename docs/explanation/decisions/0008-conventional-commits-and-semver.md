# 0008. Conventional Commits and Semantic Versioning

- **Status:** Accepted
- **Date:** 2026-12-19

## Context

Releases should get version numbers and changelogs from history automatically, which needs
machine-readable commit messages. Many contributors, including agents with different habits, write
those messages. The repository allows only squash merges, so each PR becomes one commit whose
subject is the PR title.

## Decision

- Commits on `main` follow [Conventional Commits](https://www.conventionalcommits.org/) with this
  repository's fixed lists of types and scopes.
- Because of squash merging, the **PR title** is what's enforced: a required check
  (`Conventional PR title`) runs `scripts/check-commit-title.sh` on every title change. Breaking
  changes must carry `!` in the title.
- The squash commit message is the PR title only (repository setting), so `main`'s history is
  exactly the checked titles.
- Branch commits are guided, not enforced: an optional `commit-msg` hook (`just hooks`) runs the
  same check.
- Versions follow [Semantic Versioning](https://semver.org/), derived from commit types
  (breaking: major, or minor while `0.y.z`; `feat`: minor; `fix`/`perf`: patch). Release tooling
  and the tag format get their own ADR.

Details: [git and PR conventions](../../reference/conventions/git-and-prs.md).

## Alternatives considered

- **`commitlint` (Node) or a marketplace action:** more dependencies and supply-chain surface for
  a check a short shell script with tests covers.
- **Enforcing every branch commit:** pointless under squash merging, and noisy for work in
  progress.
- **Requiring `BREAKING CHANGE:` footers:** footers live in PR descriptions, which don't reach
  `main` with title-only squash messages; `!` in the title does.

## Consequences

Contributors must title PRs carefully, and maintainers fix titles before merging. Adding a scope
means editing the script and the conventions table together. Release tooling can rely on `main`'s
commit subjects.
