# 0029. Both crates are published to crates.io, from the published release

- **Status:** Accepted
- **Date:** 2026-12-31

## Context

[ADR 0015](0015-releases-are-drafted-by-our-own-workflow.md) left crates.io for later: `outwait` needs `outwait-core`, so
publishing makes the core a public library, while its API still changes in most PRs. But Rust users look for tools there, and
`cargo install` from git needs a tag to be typed for each update.

A version on crates.io can be yanked, but never deleted or reused.

## Decision

This replaces "crates.io isn't used yet" in ADR 0015. The rest of it stands.

- **Both crates are published**, with the same version.
- **`outwait-core` is internal.** Its README and docs say that its API may change in any release, and that programs should run
  `ow --json` instead. `outwait` requires exactly its own version of it (`=0.7.1`), so that `cargo install` without `--locked` can't
  combine two that don't fit.
- **Publishing the GitHub release publishes the crates**, in `publish-crates.yml`. That is the one point where a maintainer
  decides, and the tests and builds of `release.yml` have passed by then.
- **No stored secret.** The workflow uses crates.io's
  [trusted publishing](https://crates.io/docs/trusted-publishing): a token for this workflow only, for 30 minutes.
- **The first version of each crate is published by hand**, because trusted publishing needs a crate that exists. Until then the
  workflow leaves it out.
- **`cargo binstall`** gets the archives of the release, not third-party builds.

## Alternatives considered

- **One crate:** nothing internal would be public, but the compiler would no longer keep the CLI and the core apart.
- **Copying the core into `outwait` for the release:** what is published would no longer be what is in the repository.
- **Publishing in `release.yml`, with the draft:** the crates would be public before a person has looked at the draft.
- **A token as a repository secret:** works for the first version too, but it can leak and has to be renewed.

## Consequences

Someone may still depend on the core and be surprised by a change. A mistake in a release now takes a new patch version, where a
GitHub release could still be deleted. If publishing fails, the GitHub release is out without the crates; running the
workflow again publishes what is missing.
