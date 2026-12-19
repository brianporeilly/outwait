# 0001. Record architecture decisions

- **Status:** Accepted
- **Date:** 2026-12-19

## Context

Several people and several AI agents, using different models and harnesses, will work on outwait,
often without shared conversation history. Decisions made in chat are lost, and agents tend to
re-decide settled questions.

## Decision

Decisions that others must follow are recorded as short, numbered ADRs in
`docs/explanation/decisions/`. Accepted ADRs are immutable except for their status; changes are
made by superseding ADRs.

## Alternatives considered

- **Design doc only:** it mixes current state with history, and it's unclear what is settled.
- **GitHub issues or discussions:** not versioned with the code, and invisible to agents that
  only see the checkout.

## Consequences

Contributors read the decisions index before changing architecture. Writing an ADR is a small,
required step for real choices.
