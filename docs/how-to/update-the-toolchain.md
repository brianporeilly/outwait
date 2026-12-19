# Update the Rust toolchain

Use this to move the pinned toolchain to a newer stable release. Renovate opens a
`build(toolchain)` PR for each release (7 days after it ships); you can also do it by hand.

1. Check out the Renovate branch, or set `channel` in `rust-toolchain.toml` to the new exact version
   (find it with `rustup check` or the [Rust releases](https://releases.rs/)).
2. Run `just check`. New compiler or clippy warnings are fixed in the same PR; don't suppress them
   wholesale.
3. Decide whether to raise MSRV (`rust-version` in the root `Cargo.toml`). Raise it only when the
   code needs a newer feature; note it in `CHANGELOG.md`.
4. Push the fixes to the Renovate PR, or open a PR titled
   `build(toolchain): update to <version>`.
