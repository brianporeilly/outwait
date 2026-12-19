#!/usr/bin/env bash
# Every folder under docs/ has a README.md that links every page and subfolder in it
# (docs/reference/conventions/documentation.md, rule 2).
set -euo pipefail
cd "$(dirname "$0")/.."

status=0
while IFS= read -r dir; do
  index="$dir/README.md"
  if [[ ! -f "$index" ]]; then
    echo "error: $dir has no README.md" >&2
    status=1
    continue
  fi
  for entry in "$dir"/*; do
    name="$(basename "$entry")"
    if [[ -d "$entry" ]]; then
      pattern="\]\((\./)?${name}/(README\.md)?(#[^)]*)?\)"
    elif [[ "$name" == *.md && "$name" != "README.md" ]]; then
      pattern="\]\((\./)?${name//./\\.}(#[^)]*)?\)"
    else
      continue
    fi
    if ! grep -Eq "$pattern" "$index"; then
      echo "error: $index does not link $name" >&2
      status=1
    fi
  done
done < <(find docs -type d | sort)
exit "$status"
