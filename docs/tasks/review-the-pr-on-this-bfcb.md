# Task: review-the-pr-on-this-bfcb

## Goal

Review the updated [PR #26](https://github.com/brianporeilly/outwait/pull/26) and return the
findings in this session and the harness pause summary for human review.

## Constraints

- Review only. Stay on the harness branch and do not push.
- Use the existing Rust toolchain and shared build cache. Limit build and test concurrency.

## Done

- Reviewed all 16 files at `b4dd60a` against `origin/main` (`8af84dd`), then updates at `f9e39c3`.
- Verified PR head `ee60342` and reviewed its changes to `suggest.rs` and the CLI reference.
  Checked 36 shell lines through `ow suggest --hook`. Direct downstream redirection, `tee`, `jq`,
  `grep -q`, simple retries, iterating over files, lock waits and waiting after `kill` now pass.
- Remaining refusals (exit 2) at `ee60342`, with paths relative to `crates/outwait/src/`:
  - `suggest.rs:451-459` treats all `sed` as display only. In
    `cargo test | sed -n '/FAILED/w failures.txt' && cat failures.txt` the suggested replacement
    drops the write. Skip scripts with writes or unknown side effects.
  - `suggest.rs:247-249,273-274,341-345` lets a local first stage hide later actions. Both
    `until cat request.json | curl -fsS --data-binary @- "$url"; do sleep 5; done` and the same
    pipeline before `&& break` in a retry loop are called file polling. Check all stages.
    `until test -f ack; do echo ping >> requests; sleep 5; done` also writes on every retry.
    Check redirections before classifying a command as passive.
  - `suggest.rs:464-466` allows `grep -q` but refuses the equivalent
    `cargo test | grep --silent 'result: ok' && echo ok`. The replacement changes the predicate.
  - `suggest.rs:691` consumes the next word after bare `--reap`, attributing the child's flag to
    `ow` in `ow run --reap systemctl --wait start example | tail`. Honor `require_equals`.
  - `shell.rs:125` loses subshell scope in `set -o pipefail; (set +o pipefail); cargo test | tail`
    and treats `sleep 10 & cat report.txt` as sequential. Preserve shell boundaries.
  - `suggest.rs:148,709-712` misses `cargo test | tail; echo 'rc:'"${PIPESTATUS[0]}"` and
    scans beyond the script operand in `bash script.sh -c 'cargo test | tail'`.
- Missed warning (exit 0) at `suggest.rs:89,170-177`. Even `systemctl status foo` suppresses
  a later `while pgrep -f 'make test'; do sleep 5; done`. Limit suppression to stop operations.
- Formatting, Clippy and diff whitespace passed. 200 tests passed, including all 110 CLI tests,
  fixture tests and doctests. Two unchanged core tests failed in the parallel Cargo run,
  `each_io_mode_connects_the_streams_as_documented` (no child
  processes) and `supervises_a_command_to_its_exit` (unexpected lingering PID). No retries.
- No product code, tests or product docs changed.
- PR #26 — request changes before merge for lost file writes and false refusals of active retries. Reviewed a temporary export of the current PR. No GitHub comment posted.
- Verified PR head `ee60342` and reviewed its changes to `suggest.rs` and the CLI reference.
- Checked 36 shell lines through `ow suggest --hook`. Direct downstream redirection, `tee`, `jq`,
- `grep -q`, simple retries, iterating over files, lock waits and waiting after `kill` now pass.
- Remaining refusals (exit 2) at `ee60342`, with paths relative to `crates/outwait/src/`:
- `suggest.rs:451-459` treats all `sed` as display only. In
- `cargo test | sed -n '/FAILED/w failures.txt' && cat failures.txt` the suggested replacement
- drops the write. Skip scripts with writes or unknown side effects.
- `suggest.rs:247-249,273-274,341-345` lets a local first stage hide later actions. Both
- `until cat request.json | curl -fsS --data-binary @- "$url"; do sleep 5; done` and the same
- pipeline before `&& break` in a retry loop are called file polling. Check all stages.
- `until test -f ack; do echo ping >> requests; sleep 5; done` also writes on every retry.
- Check redirections before classifying a command as passive.
- `suggest.rs:464-466` allows `grep -q` but refuses the equivalent
- `cargo test | grep --silent 'result: ok' && echo ok`. The replacement changes the predicate.
- `suggest.rs:691` consumes the next word after bare `--reap`, attributing the child's flag to
- `ow` in `ow run --reap systemctl --wait start example | tail`. Honor `require_equals`.
- `shell.rs:125` loses subshell scope in `set -o pipefail; (set +o pipefail); cargo test | tail`
- and treats `sleep 10 & cat report.txt` as sequential. Preserve shell boundaries.
- `suggest.rs:148,709-712` misses `cargo test | tail; echo 'rc:'"${PIPESTATUS[0]}"` and
- scans beyond the script operand in `bash script.sh -c 'cargo test | tail'`.
- Missed warning (exit 0) at `suggest.rs:89,170-177`. Even `systemctl status foo` suppresses
- a later `while pgrep -f 'make test'; do sleep 5; done`. Limit suppression to stop operations.
- Formatting, Clippy and diff whitespace passed. 200 tests passed, including all 110 CLI tests,
- fixture tests and doctests. Two unchanged core tests failed in the parallel Cargo run,
- `each_io_mode_connects_the_streams_as_documented` (no child
- processes) and `supervises_a_command_to_its_exit` (unexpected lingering PID). No retries.
- No product code, tests or product docs changed.
- Used locked Cargo tests because nextest was unavailable. The two failures are consistent with inline supervisors sharing child processes under parallel Cargo testing. No evidence ties them to this PR.

## Decisions

- Request changes for lost writes and active retries. ADR 0017 prioritizes avoiding false refusals.
- Tested a temporary export of the PR head because the harness checkout has older code.
- Used locked Cargo tests because nextest is unavailable. The core failures are consistent with
  concurrent inline supervisors sharing child processes. No evidence ties them to this PR.
- Return the review here and pause as requested. No PR comment was posted.

## Open questions

Which additional shell and option parsing cases should block merge?

## Next step

Have the maintainer review the findings and select the fixes required before merge.
