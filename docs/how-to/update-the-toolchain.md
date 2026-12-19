# Update the Rust toolchain

Use this to move the pinned toolchain to a newer stable release. Do it roughly once a quarter, or
when a needed feature or fix lands.

1. Find the current stable version (`rustup check`, or the
   [Rust releases](https://releases.rs/)).
2. Set `channel` in `rust-toolchain.toml` to the new exact version.
3. Run `just check`. New compiler or clippy warnings are fixed in the same PR; don't suppress them
   wholesale.
4. Decide whether to raise MSRV (`rust-version` in the root `Cargo.toml`). Raise it only when the
   code needs a newer feature; note it in `CHANGELOG.md`.
5. Open a PR titled `build: update toolchain to <version>`.
