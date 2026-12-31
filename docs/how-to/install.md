# Install outwait

The [releases](https://github.com/brianporeilly/outwait/releases) have binaries for Linux and macOS.
Each archive holds `outwait` and its short name `ow`, which are the same program.

## From a release

```sh
case "$(uname -sm)" in
  "Linux x86_64")  target=x86_64-unknown-linux-musl ;;
  "Linux aarch64") target=aarch64-unknown-linux-musl ;;
  "Darwin arm64")  target=aarch64-apple-darwin ;;
  "Darwin x86_64") target=x86_64-apple-darwin ;;
esac
curl -fsSLO "https://github.com/brianporeilly/outwait/releases/latest/download/outwait-$target.tar.gz"
tar -xzf "outwait-$target.tar.gz"
mkdir -p ~/.local/bin
install -m 755 "outwait-$target/outwait" "outwait-$target/ow" ~/.local/bin/
```

Then check that your shell finds it: `ow --version`. If it doesn't, add `~/.local/bin` to your
`PATH`.

- **Linux:** the binaries are static and run on any distribution.
- **macOS:** the binaries aren't signed with an Apple certificate, so macOS blocks them if you download
  the archive with a browser. Download it with `curl`, as above.

To check where an archive came from, use the [GitHub CLI](https://cli.github.com/):

```sh
gh attestation verify "outwait-$target.tar.gz" --repo brianporeilly/outwait
```

## From source

With [Rust](https://rustup.rs/) 1.98 or newer:

```sh
cargo install --locked --git https://github.com/brianporeilly/outwait --tag v0.7.0 outwait
```

This installs into `~/.cargo/bin`. Leave out `--tag` for the latest changes on `main`.

## Next

Teach your agent to use it: [Claude Code](integrate-with-claude-code.md),
[Codex](integrate-with-codex.md) or a [Strands-based harness](integrate-with-strands.md), or
[use it in a project's recipes](use-in-project-recipes.md).
