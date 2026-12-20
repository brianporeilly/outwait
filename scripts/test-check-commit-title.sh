#!/usr/bin/env bash
# Tests for check-commit-title.sh. Run by `just commit-title-tests` and CI.
set -euo pipefail
cd "$(dirname "$0")"

valid=(
  "feat: add wait"
  "feat(cli): add --stall to wait"
  "fix(core)!: change log record framing"
  "build(deps): update rust crate clap to v4.7.0"
  "build(deps): lock file maintenance"
  "build(toolchain): update rust to v1.101.0"
  "ci: update github actions"
  "docs: explain stall detection"
  "chore: tidy scripts"
  "refactor(core): split reader from supervisor"
  "feat(cli): support JSON output"
  "Revert \"feat(cli): add --stall to wait\""
)
invalid=(
  ""
  "add wait"
  "feature: add wait"
  "Feat: add wait"
  "feat(CLI): add wait"
  "feat(ui): add wait"
  "feat:add wait"
  "feat:  add wait"
  "feat: Add wait"
  "feat: add wait."
  "feat(): add wait"
  "feat: this summary is far too long to fit in a squash commit subject line ok"
)

status=0
for t in "${valid[@]}"; do
  ./check-commit-title.sh "$t" 2>/dev/null || { echo "FAIL: rejected valid title: $t"; status=1; }
done
for t in "${invalid[@]}"; do
  ! ./check-commit-title.sh "$t" 2>/dev/null || { echo "FAIL: accepted invalid title: $t"; status=1; }
done
(( status == 0 )) && echo "ok: ${#valid[@]} valid and ${#invalid[@]} invalid titles"
exit "$status"
