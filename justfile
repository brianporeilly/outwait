# Single entry point for every check. `just check` runs what CI runs.
# See docs/reference/conventions/ci.md.

set shell := ["bash", "-euo", "pipefail", "-c"]

# List recipes
default:
    @just --list

# Run everything CI runs
check: meta fmt-check lint test doc deny

# Non-Rust checks: spelling, markdown, links, docs index, agent files, workflows
meta: typos md links docs-index agent-files actions renovate commit-title-tests release-script-tests

# Spell check
typos:
    typos

# Markdown lint
md:
    markdownlint-cli2

# Check links between local files (no network)
links:
    lychee --offline --no-progress --include-fragments './**/*.md'

# Every docs folder README links every page in it
docs-index:
    scripts/check-docs-index.sh

# CLAUDE.md and GEMINI.md are symlinks to AGENTS.md
agent-files:
    scripts/check-agent-files.sh

# Lint GitHub Actions workflows
actions:
    actionlint
    zizmor --offline .github/workflows

# Validate the Renovate configuration (version kept in step with CI by Renovate)
renovate_version := "45.44.0"
renovate:
    npx --yes --before "$(node -p 'new Date(Date.now() - 2 * 86400000).toISOString()')" \
        --package renovate@{{ renovate_version }} -- renovate-config-validator --strict .github/renovate.json5
# Check a PR title or commit subject, e.g. just commit-title "feat(cli): add wait"
[positional-arguments]
commit-title TITLE:
    scripts/check-commit-title.sh "$1"

# Tests for the commit title checker
commit-title-tests:
    scripts/test-check-commit-title.sh

# Tests for the release scripts
release-script-tests:
    scripts/test-release-scripts.sh

# Pack the crates as for crates.io, and build them from those packages
package:
    cargo package --locked -p outwait-core -p outwait

# Set the version and date the changelog for a release PR, e.g. just prepare-release 0.2.0
prepare-release VERSION:
    scripts/prepare-release.sh {{ quote(VERSION) }}

# Install the optional commit-msg hook that checks commit subjects
hooks:
    git config core.hooksPath scripts/git-hooks
    @echo "commit-msg hook installed (undo: git config --unset core.hooksPath)"

# Format Rust code
fmt:
    cargo fmt --all

# Check Rust formatting
fmt-check:
    cargo fmt --all --check

# Clippy, warnings are errors
lint:
    cargo clippy --workspace --all-targets --all-features --locked -- -D warnings

# Tests (nextest) and doctests
test:
    cargo nextest run --workspace --all-features --locked
    cargo test --doc --workspace --all-features --locked

# API docs, warnings are errors
doc:
    RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features --locked

# Dependency licenses, advisories, bans, sources
deny:
    cargo deny --all-features check

# Build with the minimum supported Rust version
msrv:
    msrv="$(sed -n 's/^rust-version *= *"\(.*\)"/\1/p' Cargo.toml | head -n1)"; \
        rustup toolchain install "$msrv" --profile minimal; \
        cargo +"$msrv" check --workspace --all-targets --all-features --locked

# Coverage report in target/llvm-cov/html (informational)
coverage:
    cargo llvm-cov nextest --workspace --all-features --html

# Print the commands that install the tools these recipes need
setup:
    @echo 'cargo install --locked cargo-binstall'
    @echo 'cargo binstall --no-confirm just typos-cli lychee cargo-nextest cargo-deny cargo-llvm-cov zizmor'
    @echo 'npm install --global markdownlint-cli2'
    @echo 'actionlint: brew install actionlint, or go install github.com/rhysd/actionlint/cmd/actionlint@latest'
