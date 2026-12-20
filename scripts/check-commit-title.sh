#!/usr/bin/env bash
# Check that a PR title or commit subject follows Conventional Commits as this repository uses
# them (docs/reference/conventions/git-and-prs.md). Usage: check-commit-title.sh "<title>"
# Exits 0 if valid; otherwise prints why to stderr and exits 1.
set -euo pipefail

# Keep these lists in sync with docs/reference/conventions/git-and-prs.md.
TYPES=(feat fix perf refactor test docs build ci chore revert)
SCOPES=(core cli mcp testbin docs ci deps toolchain release)
MAX_LENGTH=72

title="${1-}"
fail() {
  echo "error: $1" >&2
  echo "  title: $title" >&2
  echo "  expected: <type>(<scope>)!: <summary>, e.g. 'feat(cli): add --stall to wait'" >&2
  echo "  see docs/reference/conventions/git-and-prs.md" >&2
  exit 1
}

# GitHub's "Revert" button produces this form; accept it as is.
if [[ "$title" =~ ^Revert\ \".+\"$ ]]; then
  exit 0
fi

type_alt="$(IFS='|'; echo "${TYPES[*]}")"
re="^(${type_alt})(\(([a-z0-9-]+)\))?(!)?: (.+)$"
if [[ ! "$title" =~ $re ]]; then
  if [[ "$title" =~ ^([A-Za-z]+)(\([^\)]*\))?!?: ]]; then
    fail "unknown type '${BASH_REMATCH[1]}'; use one of: ${TYPES[*]}"
  fi
  fail "not in Conventional Commits form"
fi
scope="${BASH_REMATCH[3]}"
summary="${BASH_REMATCH[5]}"

if [[ -n "$scope" ]]; then
  known=false
  for s in "${SCOPES[@]}"; do [[ "$s" == "$scope" ]] && known=true; done
  $known || fail "unknown scope '$scope'; use one of: ${SCOPES[*]} (or none)"
fi
[[ "$summary" =~ ^[A-Z][a-z] ]] && fail "summary starts with a capital letter; use lowercase"
[[ "$summary" =~ ^[[:space:]] ]] && fail "extra space after ':'"
[[ "$summary" =~ [.[:space:]]$ ]] && fail "summary ends with a period or space"
(( ${#title} <= MAX_LENGTH )) || fail "title is ${#title} characters; keep it to $MAX_LENGTH"
exit 0
