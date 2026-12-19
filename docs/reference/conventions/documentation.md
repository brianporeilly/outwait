# Documentation conventions

Rules for writing and placing docs. Agents and humans follow the same rules.

## Diátaxis placement

Every page is exactly one of these types. If a draft mixes two, split it and link between them.

| Type | Folder | Purpose | Tone | Must not contain |
| --- | --- | --- | --- | --- |
| Tutorial | `docs/tutorials/` | Teach a newcomer by doing; guaranteed to work end to end | "We will..." | Options, alternatives, deep explanation |
| How-to | `docs/how-to/` | Get a competent reader through one task | Imperative steps | Teaching basics, background essays |
| Reference | `docs/reference/` | Describe facts exactly: flags, schemas, rules | Terse, complete, neutral | Steps, opinions, rationale |
| Explanation | `docs/explanation/` | Explain why: design, trade-offs, history | Discursive | Step-by-step instructions |

Quick test:

- Does the reader want to **learn** (tutorial) or **do** (how-to)? Are they **at work** (how-to,
  reference) or **studying** (tutorial, explanation)?
- Is it something you'd **look up** mid-task? Reference.
- Does it answer **"why"**? Explanation.

Decision records (ADRs) are explanation and live in `docs/explanation/decisions/`.

Files outside `docs/` are limited to GitHub and tool conventions: `README.md` (pitch and quick
start), `AGENTS.md`, `CONTRIBUTING.md`, `SECURITY.md`, `CHANGELOG.md`. They link into `docs/` rather
than duplicate it.

## Rules

1. **One page, one type, one subject.** File names are lowercase kebab-case; how-to pages start with
   a verb (`run-checks-locally.md`).
2. **Index every page.** Each folder's `README.md` links every page and subfolder in it.
   `just docs-index` fails otherwise.
3. **Docs change with the code.** A PR that changes behavior, flags, output, exit codes or a
   convention updates the docs in the same PR.
4. **Reference is generated or tested where possible.** Once the CLI exists, CLI reference comes
   from `--help` output kept in sync by a snapshot test, not hand-copied.
5. **Link, don't repeat.** State a fact once, in reference, and link to it.
6. **Relative links** between docs, so they work on GitHub and offline. `just links` checks them.
7. **Markdown style** is enforced by `markdownlint-cli2` (`.markdownlint-cli2.yaml`). Lines aren't
   wrapped at a fixed width by rule; wrap prose at about 100 columns for readable diffs.
8. **Code blocks** carry a language (`sh`, `rust`, `toml`, `json`, `text`).
9. **No placeholder pages.** A folder may be empty except for its `README.md`; don't add stubs.

## Templates

### Tutorial

```markdown
# <Outcome the learner will reach>

In this tutorial we will <outcome>. You need <prerequisites>.

## 1. <First step>
...
## What you learned
- ...
Next: <link to a how-to or another tutorial>
```

### How-to

```markdown
# <Verb> <object>

Use this when <situation>. Assumes <prerequisites>.

1. <Step>
2. <Step>

## Troubleshooting (optional)
```

### Reference

```markdown
# <Thing>

<One-sentence definition.>

## <Item>
<Exact facts: types, defaults, constraints. Tables welcome.>
```

### Explanation

```markdown
# <Topic>

<Context and the question this page answers.>

## <Aspect>
<Discussion: trade-offs, alternatives, history. Link to the ADRs and reference.>
```

ADRs use their own template: [decisions](../../explanation/decisions/README.md).
