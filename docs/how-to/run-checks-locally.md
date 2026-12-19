# Run the checks locally

Use this before every commit to run what CI runs.

1. Install the Rust toolchain manager, [rustup](https://rustup.rs/). The pinned toolchain in
   `rust-toolchain.toml` installs itself on first use.
2. Install the tools. `just setup` prints these commands; the quickest route is
   [`cargo-binstall`](https://github.com/cargo-bins/cargo-binstall):

   ```sh
   cargo install --locked cargo-binstall
   cargo binstall --no-confirm just typos-cli lychee cargo-nextest cargo-deny cargo-llvm-cov zizmor
   npm install --global markdownlint-cli2
   ```

   Then install `actionlint` (`brew install actionlint`, `go install
   github.com/rhysd/actionlint/cmd/actionlint@latest`, or a release binary).

3. Run everything:

   ```sh
   just check
   ```

4. Fix failures with the narrower recipes: `just fmt`, `just lint`, `just test`, `just md`,
   `just typos`. `just --list` shows them all.

## Troubleshooting

- **`skip (no Cargo workspace yet)`** from Rust recipes is expected until the workspace is
  scaffolded.
- **`CLAUDE.md` or `GEMINI.md` is not a symlink** on Windows: enable symlinks
  (`git config core.symlinks true` with Developer Mode on) and check out again.
- **`zizmor` reports a finding:** fix the workflow; see
  [workflow security rules](../reference/conventions/ci.md#security-rules-for-workflows).
