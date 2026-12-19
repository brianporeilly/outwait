# 0006. Dual license under MIT or Apache-2.0

- **Status:** Accepted
- **Date:** 2026-12-19

## Context

The project needs a license before any crate is scaffolded, because every `Cargo.toml` declares one
and `cargo deny` checks dependency licenses against it.

## Decision

outwait is licensed under **MIT OR Apache-2.0**, at the user's option, the norm for Rust crates.
The texts are in `LICENSE-MIT` and `LICENSE-APACHE`; every crate sets
`license = "MIT OR Apache-2.0"` through `[workspace.package]`. Contributions are accepted under the
same dual license, as stated in the README.

## Alternatives considered

- **MIT only:** simpler, but no explicit patent grant.
- **Apache-2.0 only:** incompatible with GPLv2 projects that might want to reuse code.
- **A copyleft license:** limits adoption by agent harnesses and companies.

## Consequences

Dependencies must be compatible with both licenses; the `deny.toml` allow-list already is.
