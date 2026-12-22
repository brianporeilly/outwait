# 0017. `ow suggest` flags patterns, not durations

- **Status:** Accepted
- **Date:** 2026-12-22

## Context

Agents forget instructions to use `ow`, so harnesses want to enforce them where a shell command starts, in a
hook. Each harness would otherwise write its own rules.

The obvious question, "will this command take long?", can't be answered from the command. But some costly
habits of agents can be recognized:

- Loops that wait for a process with `pgrep -f` can run until the tool's own time limit, because the pattern
  also matches the shell running the loop.
- Builds and tests are often piped into `tail`, `grep` or `head`. The shell then reports the filter's exit
  code, so a failure can look like success.

## Decision

- **`ow suggest LINE`** flags only lines that lose time or an exit code, whatever the command's duration. The
  [CLI reference](../../reference/cli.md#ow-suggest) lists the rules.
- **When in doubt, say nothing.** A wrong refusal costs the agent's trust and a turn. So builds and tests come
  from a fixed list, only checks of local things count, and a line that can't be read is fine.
- **Known harmless, not merely not known harmful.** What a suggestion replaces must be known to do nothing else:
  a pipe that only shows output, a loop that only looks and sleeps. Anything unknown in it, or a file that it
  writes, means no suggestion.
- **Each suggestion says why, and what to run instead**, because a refusal alone doesn't help an agent.
- **`--hook`** speaks the common hook convention directly: JSON on stdin, exit code 2 and a reason on stderr to
  refuse. Its own failures never refuse a call.
- **Our own small reader of shell syntax.** It finds commands, pipelines and loops, and gives up on the rest.

## Alternatives considered

- **Guessing slow commands:** often wrong both ways. `run --wait --timeout` already handles any duration.
- **Regular expressions on the line:** they flag `echo 'cargo test | tail'` and text in a commit message.
- **A documented list of patterns:** every harness would implement it a little differently.
- **Rewriting the command:** hides from the agent what ran, and a wrong rewrite does damage.
- **A shell parser crate:** full parsers are large, and the rules need little of the syntax.

## Consequences

Some costly lines pass, for example a build script with a name we don't know. New rules need evidence from
real use, and tests with lines that must not be flagged.
