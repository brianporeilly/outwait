# Record a decision

Use this when you choose between real alternatives that other contributors must follow: an
architecture choice, a new dependency with wide reach, a convention, a contract change.

1. Copy [the template](../explanation/decisions/0000-template.md) to
   `docs/explanation/decisions/NNNN-<kebab-title>.md`, using the next free number.
2. Fill it in. Keep it short: context, the decision, the alternatives and why they lost, the
   consequences.
3. Set the status to `Proposed`, add it to the [decisions index](../explanation/decisions/README.md)
   and open a PR. The maintainer moves it to `Accepted` when it merges.
4. Update the docs the decision affects (design, conventions, `AGENTS.md`) in the same PR.

Accepted ADRs aren't edited except to fix typos or change the status. To change a decision, write
a new ADR that supersedes it, and set the old one's status to `Superseded by NNNN`.
