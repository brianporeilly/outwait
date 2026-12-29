# 0025. A failed wait shows likely errors first

- **Status:** Accepted
- **Date:** 2026-12-29

## Context

A wait's report has the last 10 lines of output. The cause of a failure is often further up: compilers go on with
other files, test runners list the remaining tests, scripts clean up. An agent then has to read the log in another
call, or runs the command again.

We made commands of more than 20 tools fail (compilers, test runners, linters, package managers, scripts), mostly with
other output after the cause, and checked whether the report shows the cause. In 42 failures:

| Shown | Cause visible |
| --- | --- |
| the last 10 lines | 14 to 16, as stdout and stderr mix differently |
| and the first 30 lines of stderr | 30 |
| and up to 30 lines that look like errors | 41 |

The pattern was chosen on about half of them. On the others, which it had not been tried on before, it found 20 of 21.

## Decision

- If the command failed, the report has the **first lines that look like errors**, before the tail, in `errors`.
- **One pattern for all tools**, of words and marks, and one for lines about success, which don't count. It isn't
  configurable; `--until`, `--fail-on` and `ow read --grep` take patterns.
- The first ones, because later errors often follow from them; the end is in the tail anyway.
- Context comes from the same stream, since the other one may be mixed in at any line.
- If nothing looks like an error, the end of stderr is shown.
- **A hint says how much output there is and how to search it**, only after a failure and only if lines were left out. An
  agent needs it then, and instructions given earlier may be forgotten or never have been there.

## Alternatives considered

- **A longer tail:** the last 40 lines are about twice as much text, and had the cause in only about 3 of 4 failures.
- **All of stderr:** many tools write progress to it, and most test runners write failures to stdout.
- **A parser per tool:** more exact, but endless work, and wrong whenever a tool changes its output.

## Consequences

A failed command's report is longer, by up to 30 lines. Some of them will be beside the point, and some failures use no
such word. The log is read a second time, which took 3 seconds for 200 MB. The pattern may change in any release; what the fields mean doesn't.
