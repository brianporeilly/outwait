# 0015. Releases are drafted by our own workflow and published by hand

- **Status:** Accepted
- **Date:** 2026-12-22

## Context

People and agents need outwait without a Rust toolchain. ADR 0008 fixed how versions are chosen and
left the tooling and tag format open; the conventions named `release-plz` and `cargo-dist` as likely
choices. The changelog is already written by hand, one line per PR.

A published release is hard to take back: people download it, and a version on crates.io can be
yanked but never deleted or reused.

## Decision

- **Tags are `v0.1.0`**; the version is the same for every crate in the workspace.
- **A release PR** sets the version and dates the changelog section. `just prepare-release 0.1.0`
  makes both changes. The maintainer picks the version, following the
  [versioning rules](../../reference/conventions/git-and-prs.md#versioning-and-releases).
- **A maintainer starts `release.yml` by hand** on `main`. It tests and builds each target, then
  creates a **draft** release with the archives, `SHA256SUMS`, build provenance attestations and the
  changelog section. Publishing the draft creates the tag. Nothing is public before that.
- **Targets:** Linux on x86-64 and ARM64 as static (musl) binaries, which run on any distribution, and
  macOS on Apple silicon and Intel.
- **Release builds use no cache**, so nothing another workflow stored can end up in a release.
- **PRs that touch the release files** run the same builds without creating a release.
- **crates.io isn't used yet.** Publishing would make `outwait-core` a public library whose Rust API
  people depend on, while it still changes in most PRs.

## Alternatives considered

- **`release-plz`:** opens the release PR by itself, but PRs opened with the default workflow token
  don't trigger CI, which our required checks need, so it would need a personal access token or a
  GitHub App. Its changelog comes from commit titles, which say less than the lines we write.
- **`cargo-dist`:** also makes installers and Homebrew formulas, but it generates and owns the
  workflow file. Our four archives take one short job matrix, under our own workflow rules. Worth
  another look if we want installers.
- **Releasing when a tag is pushed:** a mistaken tag starts a release, and the tag exists before the
  builds are known to work.
- **Linux binaries linked to glibc:** faster (searching 50 MB took 0.56 s, against 0.9 s with musl)
  but they fail on distributions older than the build machine, and on Alpine.

## Consequences

Releasing takes a PR and two clicks, and needs no stored secrets. The version is a person's choice, so
it can be wrong; the release PR is where to catch that. The Intel macOS build is only compiled, not
tested. The macOS binaries aren't signed with an Apple certificate, so macOS blocks them when they
are downloaded with a browser; downloads with `curl` aren't affected.
