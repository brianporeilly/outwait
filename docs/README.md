# outwait documentation

The docs follow [Diátaxis](https://diataxis.fr/): every page is exactly one of four types, and lives
in that type's folder. Placement rules and page templates:
[documentation conventions](reference/conventions/documentation.md).

| Folder | Type | Answers | Example |
| --- | --- | --- | --- |
| [tutorials/](tutorials/README.md) | Learning | "Teach me, step by step" | Your first background build |
| [how-to/](how-to/README.md) | Task | "How do I achieve X?" | Run the checks locally |
| [reference/](reference/README.md) | Information | "What exactly is X?" | Rust conventions, CLI flags |
| [explanation/](explanation/README.md) | Understanding | "Why is it like this?" | Design, decisions |

Start with the [design](explanation/design.md).

Every folder has a `README.md` that links every page in it; `just docs-index` enforces this.
