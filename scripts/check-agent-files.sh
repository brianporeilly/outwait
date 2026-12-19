#!/usr/bin/env bash
# CLAUDE.md and GEMINI.md must be symlinks to AGENTS.md (ADR 0005).
set -euo pipefail
cd "$(dirname "$0")/.."

status=0
for f in CLAUDE.md GEMINI.md; do
  if [[ ! -L "$f" ]]; then
    echo "error: $f must be a symlink to AGENTS.md" >&2
    status=1
  elif [[ "$(readlink "$f")" != "AGENTS.md" ]]; then
    echo "error: $f points to '$(readlink "$f")', expected AGENTS.md" >&2
    status=1
  fi
done
[[ -f AGENTS.md && ! -L AGENTS.md ]] || { echo "error: AGENTS.md must be a regular file" >&2; status=1; }
exit "$status"
