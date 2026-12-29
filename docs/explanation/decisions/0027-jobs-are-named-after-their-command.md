# 0027. Jobs are named after their command

- **Status:** Accepted
- **Date:** 2026-12-29

## Context

A job started without `--name` gets 8 random characters as its id, such as `yjybtmhf`. That is exact, but says nothing in
`ow ls`, is hard to type, and can't be known before it is printed. If a call is cut off before that, the job has to be looked
up. `--name` solves all of it, but people and agents often leave it out.

Names have two problems of their own, which matter more once every job has one:

- They are shared by all projects of a user. `ow wait test` finds the newest `test`, even if another project started it.
- Numbers can come back. `ow gc` removes `build-3`, and if no higher one is left, a later job becomes `build-3`.

## Decision

### Names

Without `--name`, a job is named after its command: the program, and its subcommand or task if it is a known one.

| Command | Name | Id |
| --- | --- | --- |
| `cargo test -p core` | `cargo-test` | `cargo-test-1` |
| `npm run build` | `npm-build` | `npm-build-1` |
| `make release` | `make-release` | `make-release-1` |
| `npx vitest run` | `vitest` | `vitest-1` |
| `python3 -m pytest -q` | `pytest` | `pytest-1` |
| `python3 tools/train.py --token …` | `train` | `train-1` |
| `sh -c 'cd app && make'`, or anything unclear | the program: `sh` | `sh-1` |

- **No other argument is ever used**, because arguments can hold secrets, and names show up in more places than commands do.
- Wrappers such as `env`, `nice` and `timeout` are skipped. `sh -c` with a single plain command is named after that command.
- The program stays in the name, so that `cargo test` doesn't continue the numbers of someone's `--name test`.
- `--name` works as before and always wins.

### A short id for every job

Every job, named or not, also gets a **short id**: 8 random characters, as unnamed jobs have today. It isn't used again when the job is removed, so it is
the exact reference for scripts.

- It is `short_id` in JSON and `meta.json`, and a column in `ow ls`.
- **The start of it is enough**, from 3 characters on, if only one job matches. If several do, the command fails and lists them.
- Jobs from earlier versions keep their ids, and the start of a random one works too.
- `id` stays what it is, `cargo-test-1`, and stays the name of the directory.

### Looking up a job

In this order: an exact id, a name, the start of a short id. For a name, **the current project comes first**:

1. The newest job of that name that was started in the project: the closest directory upwards with a `.git`, or the
   current directory if there is none, and everything below it.
2. Otherwise the newest one anywhere, with a note that says where it was started.

**`ow kill` leaves out step 2.** It fails and names the exact id to use, because stopping another project's job can't be taken
back. It treats the start of a short id the same way. A job started with `--cwd` belongs to the project it was started from,
too. In `ow mcp`, which can't know the project, names work as today.

### Cleaning up

For `ow gc --keep`, jobs named after their command count as one name together, as unnamed jobs do today. Otherwise the
last log of every command ever run would stay forever. `meta.json` records where the name came from.

### Suggestions

`ow suggest` leaves out `--name`, because the job gets a name anyway, so the line to run is shorter.

## Alternatives considered

- **Random words** (`happy_turing`): easy to say, and each means one job, but they say nothing about the job and can't be
  guessed. They would be better for many copies of one command at a time; the short id covers that.
- **A hash of the command as the short id:** the same for every run of it, so not exact.
- **The project in the name** (`outwait-cargo-test-1`): long, and the directory is recorded anyway.
- **Only the task** (`test`), as `ow suggest` names jobs: shorter, but mixes with names that people choose.
- **Numbers per project:** two jobs would both be `cargo-test-1`, and an id has to be unique.
- **Requiring `--name`:** the best names, at the price of a failed call whenever it is forgotten.

## Consequences

- An agent that was cut off can use `ow wait cargo-test` without having seen an id.
- **Changes for scripts:** the id of an unnamed job is no longer 8 characters, and its `name` is no longer `null`.
  `id=$(ow run -- …)` works as before. `ow wait NAME` may find another job than before if several projects use that name,
  and `ow kill NAME` may fail outside the project.
- With two runs of one command in a project, the plain name means the newer one. The id and the short id are exact.
- The list of known tools has to be kept up. A tool that is missing only gets a plainer name.
- Finding a job by its short id reads every job's `meta.json`, as `ow ls` does.
