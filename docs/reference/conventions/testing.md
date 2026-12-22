# Testing conventions

How tests are written, organized and run.

## Runner and commands

| Command | Runs |
| --- | --- |
| `just test` | `cargo nextest run --workspace --all-features --locked`, then `cargo test --doc` (nextest doesn't run doctests) |
| `cargo nextest run -p outwait-core <filter>` | one crate, filtered |
| `cargo insta review` | review changed snapshots |
| `just coverage` | `cargo llvm-cov nextest` HTML report (informational, not a gate) |

Profiles are in `.config/nextest.toml`. `default` terminates tests that run past their timeout;
`ci` runs everything (no fail-fast), never retries, and writes JUnit output.

## Kinds of tests

| Kind | Where | Use for |
| --- | --- | --- |
| Unit | `#[cfg(test)] mod tests` beside the code | pure logic: record framing, escape classification, condition matching |
| Property | unit tests using `proptest` | parsers and normalizers: log records round-trip, stripping never panics or grows text, cursors are monotonic |
| Integration | `crates/<crate>/tests/*.rs` | library behavior with real processes and files |
| CLI end-to-end | `crates/outwait/tests/*.rs` with `assert_cmd` | flags, exit codes, human and JSON output |
| Snapshot | `insta` inside the above | output shape; snapshots are committed |
| Doctest | doc comments | public API examples |
| Fuzz (later) | `fuzz/` with `cargo-fuzz` | log reader and ANSI normalizer |

## Rules

1. **Deterministic.** No fixed `sleep` to wait for something. Wait for a condition with a deadline
   (poll the job state or log). Fixed sleeps are allowed only inside `outwait-testbin` scripts,
   where timing is the thing under test.
2. **Use `outwait-testbin`, not real tools.** Process tests drive the workspace's test fixture
   binary, which can emit scripted lines on stdout and stderr, `\r` progress, color codes and
   cursor escapes, invalid UTF-8, huge lines, prompts that read stdin, silence (to trigger stall),
   a daemonizing grandchild, and any exit code or signal. Tests don't depend on `docker`, `cargo`,
   `sh` or other machine tools. Tests in any crate get the binary's path from
   `outwait_testbin::path()` (a dev-dependency); its own steps are documented in
   `crates/outwait-testbin/src/main.rs`, and new steps are added there as tests need them.
3. **Isolated state.** Every test that creates jobs uses its own `tempfile::TempDir` as
   `OUTWAIT_DIR`. Tests never touch the real state directory or the home directory.
4. **Clean up processes.** Tests kill every job they start, including on failure (use a guard
   that kills on drop). A test leaking processes is a failing test. Unit tests in `outwait-core`
   that have child processes hold `own_children()`, because plain `cargo test` runs them in one
   process, where a supervisor takes all children for its job's.
5. **Bounded.** Every test finishes in seconds; the nextest timeout is a safety net, not a design
   tool. Mark genuinely slow tests and keep them few.
6. **Snapshots are redacted.** Timestamps, durations, job ids, paths, PIDs and byte counts that
   vary are redacted with `insta` redactions or filters. Review snapshot changes like code.
7. **Both follow modes are tested.** Tests that wait for output run with the native file-watching
   backend and again with `OUTWAIT_POLL=1`
   ([ADR 0009](../../explanation/decisions/0009-follow-logs-with-inotify-kqueue-and-polling.md)).
8. **Platform-specific behavior is tested where it applies.** Use
   `#[cfg(target_os = "linux")]` on tests for Linux-only behavior (subreaper, cgroups) rather than
   skipping at runtime.
9. **No flaky tests, no retries.** A test that fails intermittently is a bug to fix now or to
   report in an issue with the `flaky` label; never paper over it with retries or `#[ignore]`.
10. **Test the contract.** Every documented flag, JSON field and exit code has at least one test.

## Acceptance tests from the design

The goals in [the design](../../explanation/design.md#goals-acceptance-tests) each get an
end-to-end test once the feature exists, named after the goal (for example
`goal_never_lose_output`).
