#!/usr/bin/env bash
# Prepare a release: set the version in Cargo.toml and Cargo.lock, and turn the changelog's
# Unreleased section into one for this version. Usage: prepare-release.sh <version>, e.g. 0.2.0
# How to release: docs/how-to/release.md
set -euo pipefail
cd "${RELEASE_ROOT:-$(dirname "$0")/..}"

fail() {
  echo "error: $1" >&2
  exit 1
}

version="${1-}"
[[ "$version" =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] ||
  fail "give a version like 0.2.0 (got '$version')"
current="$(sed -n 's/^version *= *"\(.*\)"/\1/p' Cargo.toml | head -n1)"
[[ -n "$current" ]] || fail "no version in Cargo.toml"
newest="$(printf '%s\n%s\n' "$current" "$version" | sort -t. -k1,1n -k2,2n -k3,3n | tail -n1)"
[[ "$version" != "$current" && "$newest" == "$version" ]] ||
  fail "$version isn't newer than the current version, $current"
! grep -qF "## [$version]" CHANGELOG.md || fail "CHANGELOG.md already has a section for $version"
awk '/^## \[/ { inside = ($0 == "## [Unreleased]"); next } inside && /^- / { found = 1 }
  END { exit !found }' CHANGELOG.md || fail "CHANGELOG.md has nothing under Unreleased"

# Rewrites a file with an awk program that can use `old`, `new` and `day`.
rewrite() {
  local tmp
  tmp="$(mktemp)"
  awk -v old="$current" -v new="$version" -v day="$(date -u +%F)" "$2" "$1" > "$tmp"
  cat "$tmp" > "$1"
  rm "$tmp"
}

# The workspace version, and the versions of path dependencies on our own crates.
# shellcheck disable=SC2016 # $0 is awk's
rewrite Cargo.toml '
  /^version = / || /^outwait[a-z-]* = .*path = / { sub("\"" old "\"", "\"" new "\""); sub("\"=" old "\"", "\"=" new "\"") }
  { print }'
# shellcheck disable=SC2016
rewrite Cargo.lock '
  /^name = / { ours = ($0 ~ /^name = "outwait/) }
  ours && /^version = / { sub("\"" old "\"", "\"" new "\"") }
  { print }'
# shellcheck disable=SC2016
rewrite CHANGELOG.md '
  { print }
  $0 == "## [Unreleased]" { print ""; print "## [" new "] - " day }'

echo "prepared $version (was $current); next: docs/how-to/release.md"
