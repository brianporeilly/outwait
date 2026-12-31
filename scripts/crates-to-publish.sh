#!/usr/bin/env bash
# Print our crates that crates.io doesn't have in this version yet, in the order to publish them.
# Leaves out crates that were never published: only a person can do that the first time.
# Usage: crates-to-publish.sh <version>. How to release: docs/how-to/release.md
set -euo pipefail

version="${1-}"
[[ -n "$version" ]] || { echo "error: give a version" >&2; exit 1; }
index="$(mktemp)"
trap 'rm "$index"' EXIT

for crate in outwait-core outwait; do
  # https://doc.rust-lang.org/cargo/reference/registry-index.html
  code="$(curl -sS --retry 3 -o "$index" -w '%{http_code}' "https://index.crates.io/ou/tw/$crate")"
  case "$code" in
    200) grep -qF "\"vers\":\"$version\"" "$index" || echo "$crate" ;;
    404) echo "$crate isn't on crates.io; publish it by hand the first time: docs/how-to/release.md" >&2 ;;
    *) echo "error: crates.io answered $code for $crate" >&2; exit 1 ;;
  esac
done
