#!/usr/bin/env bash
# Print the changelog section for one version, without its heading; fails if there is none.
# Usage: release-notes.sh <version>
set -euo pipefail
cd "${RELEASE_ROOT:-$(dirname "$0")/..}"

version="${1-}"
notes="$(awk -v heading="## [$version] - " '
  /^## \[/ { inside = (index($0, heading) == 1); next }
  inside { print }' CHANGELOG.md | sed -e '/./,$!d')"
if [[ -z "$version" || -z "$notes" ]]; then
  echo "error: CHANGELOG.md has no section for '$version'" >&2
  exit 1
fi
printf '%s\n' "$notes"
