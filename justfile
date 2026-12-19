# Single entry point for every check. `just check` runs what CI runs.
# See docs/reference/conventions/ci.md.

set shell := ["bash", "-euo", "pipefail", "-c"]

has_rust := path_exists(justfile_directory() / "Cargo.toml")

# Rust recipes skip until the Cargo workspace exists (removed at scaffold time).
rust_guard := if has_rust == "true" { "true" } else { "echo 'skip (no Cargo workspace yet)'; exit 0" }

# List recipes
default:
    @just --list

# Run everything CI runs
check: meta fmt-check lint test doc deny

# Non-Rust checks: spelling, markdown, links, docs index, agent files, workflows
meta: typos md links docs-index agent-files actions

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

# Format Rust code
fmt:
    {{ rust_guard }}; cargo fmt --all

# Check Rust formatting
fmt-check:
    {{ rust_guard }}; cargo fmt --all --check

# Clippy, warnings are errors
lint:
    {{ rust_guard }}; cargo clippy --workspace --all-targets --all-features --locked -- -D warnings

# Tests (nextest) and doctests
test:
    {{ rust_guard }}; cargo nextest run --workspace --all-features --locked
    {{ rust_guard }}; cargo test --doc --workspace --all-features --locked

# API docs, warnings are errors
doc:
    {{ rust_guard }}; RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features --locked

# Dependency licenses, advisories, bans, sources
deny:
    {{ rust_guard }}; cargo deny --all-features check

# Build with the minimum supported Rust version
msrv:
    {{ rust_guard }}; msrv="$(sed -n 's/^rust-version *= *"\(.*\)"/\1/p' Cargo.toml | head -n1)"; \
        rustup toolchain install "$msrv" --profile minimal; \
        cargo +"$msrv" check --workspace --all-targets --all-features --locked

# Coverage report in target/llvm-cov/html (informational)
coverage:
    {{ rust_guard }}; cargo llvm-cov nextest --workspace --all-features --html

# Print the commands that install the tools these recipes need
setup:
    @echo 'cargo install --locked cargo-binstall'
    @echo 'cargo binstall --no-confirm just typos-cli lychee cargo-nextest cargo-deny cargo-llvm-cov zizmor'
    @echo 'npm install --global markdownlint-cli2'
    @echo 'actionlint: brew install actionlint, or go install github.com/rhysd/actionlint/cmd/actionlint@latest'
