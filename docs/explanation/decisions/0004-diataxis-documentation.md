# 0004. Documentation follows Diátaxis

- **Status:** Accepted
- **Date:** 2026-12-19

## Context

Docs written by many contributors drift into pages that mix tutorials, instructions, facts and
rationale, which serve no reader well. Agents also need to know exactly where a new page goes.

## Decision

All documentation in `docs/` follows [Diátaxis](https://diataxis.fr/): tutorials, how-to guides,
reference and explanation, each in its own folder. Every folder's `README.md` indexes its pages,
which `just docs-index` enforces. Rules and templates:
[documentation conventions](../../reference/conventions/documentation.md).

## Alternatives considered

- **Free-form `docs/`:** easy at first, unnavigable later.
- **Generated site (mdBook) now:** adds tooling before there's content; can be layered on later
  because the folder structure maps directly to a book.

## Consequences

Some content must be split across pages and linked. Placement is a review item.
