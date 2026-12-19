# 0007. Renovate for dependency updates

- **Status:** Accepted
- **Date:** 2026-12-19

## Context

Dependabot updated GitHub Actions and cargo dependencies, but it can't update the pinned Rust
toolchain in `rust-toolchain.toml` or tool versions pinned inside workflows, and its grouping and
lock file handling are limited. Those pins would silently go stale.

## Decision

Use [Renovate](https://docs.renovatebot.com/) (the GitHub app) for all dependency updates,
configured in `.github/renovate.json5`, and remove Dependabot version updates:

- Grouped weekly PRs for non-major crate updates and for GitHub Actions; separate PRs for major
  updates and toolchain releases.
- Weekly `Cargo.lock` maintenance for transitive crates.
- Custom managers for the toolchain and for versions pinned in workflows and the `justfile`.
- A 7-day minimum release age, except for security fixes.
- Conventional Commit types matching [git conventions](../../reference/conventions/git-and-prs.md).
- No automerge; Renovate PRs go through the same checks and review as any PR.
- CI validates the configuration.

Dependabot *alerts* stay on as a second source of vulnerability information; Dependabot security
update PRs are turned off to avoid duplicates.

Details: [CI conventions](../../reference/conventions/ci.md#dependency-updates).

## Alternatives considered

- **Dependabot only:** no toolchain or custom pin updates, no lock file maintenance.
- **Both tools for version updates:** duplicate PRs for the same dependency.

## Consequences

The Renovate app must be installed on the repository. Every version pinned outside a standard
manifest needs a `customManagers` entry, or it goes stale. Automerge for low-risk updates can be
enabled later through a superseding ADR.
