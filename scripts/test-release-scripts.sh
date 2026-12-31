#!/usr/bin/env bash
# Tests for prepare-release.sh, release-notes.sh and crates-to-publish.sh. Run by `just release-script-tests` and CI.
set -euo pipefail
cd "$(dirname "$0")"

RELEASE_ROOT="$(mktemp -d)"
export RELEASE_ROOT
trap 'rm -r "$RELEASE_ROOT"' EXIT

status=0
check() { # name, expected, actual
  [[ "$2" == "$3" ]] || {
    printf 'FAIL: %s\n--- expected\n%s\n--- actual\n%s\n' "$1" "$2" "$3"
    status=1
  }
}
refuses() { # name, command...
  local name="$1"
  shift
  ! "$@" >/dev/null 2>&1 || {
    echo "FAIL: $name should be refused"
    status=1
  }
}

cat > "$RELEASE_ROOT/Cargo.toml" <<'TOML'
[workspace.package]
version = "0.9.0"
[workspace.dependencies]
outwait-core = { path = "crates/outwait-core", version = "=0.9.0" }
other = { version = "0.9.0" }
TOML
cat > "$RELEASE_ROOT/Cargo.lock" <<'TOML'
name = "other"
version = "0.9.0"
name = "outwait-core"
version = "0.9.0"
TOML
cat > "$RELEASE_ROOT/CHANGELOG.md" <<'MD'
# Changelog

## [Unreleased]

### Added

- New thing.

## [0.9.0] - 2026-01-01

- Old thing.
MD

for bad in "" 1 v1.0.0 1.0 01.0.0 1.0.0-rc.1 0.9.0 0.8.9; do
  refuses "version '$bad'" ./prepare-release.sh "$bad"
done
./prepare-release.sh 0.10.0 >/dev/null

check "Cargo.toml" '[workspace.package]
version = "0.10.0"
[workspace.dependencies]
outwait-core = { path = "crates/outwait-core", version = "=0.10.0" }
other = { version = "0.9.0" }' "$(cat "$RELEASE_ROOT/Cargo.toml")"
check "Cargo.lock" 'name = "other"
version = "0.9.0"
name = "outwait-core"
version = "0.10.0"' "$(cat "$RELEASE_ROOT/Cargo.lock")"
check "CHANGELOG.md" "# Changelog

## [Unreleased]

## [0.10.0] - $(date -u +%F)

### Added

- New thing.

## [0.9.0] - 2026-01-01

- Old thing." "$(cat "$RELEASE_ROOT/CHANGELOG.md")"
check "notes" '### Added

- New thing.' "$(./release-notes.sh 0.10.0)"
check "last notes" '- Old thing.' "$(./release-notes.sh 0.9.0)"
refuses "notes for an unknown version" ./release-notes.sh 0.1.0
refuses "notes without a version" ./release-notes.sh
refuses "a release with no changes" ./prepare-release.sh 0.11.0

# A stand-in for curl, which answers from $RELEASE_ROOT/index instead of crates.io.
mkdir "$RELEASE_ROOT/bin" "$RELEASE_ROOT/index"
cat > "$RELEASE_ROOT/bin/curl" <<'SH'
#!/usr/bin/env bash
while (($# > 1)); do [[ "$1" != -o ]] || out="$2"; shift; done
file="$RELEASE_ROOT/index/${1##*/}"
[[ ! -e "$file.down" ]] || { printf 503; exit; }
if [[ -e "$file" ]]; then cat "$file" > "$out"; printf 200; else printf 404; fi
SH
chmod +x "$RELEASE_ROOT/bin/curl"
to_publish() { PATH="$RELEASE_ROOT/bin:$PATH" ./crates-to-publish.sh "$@" 2>/dev/null; }

check "crates that were never published" "" "$(to_publish 0.10.0)"
echo '{"name":"outwait-core","vers":"0.9.0"}' > "$RELEASE_ROOT/index/outwait-core"
echo '{"name":"outwait","vers":"0.9.0"}' > "$RELEASE_ROOT/index/outwait"
check "crates in a new version" $'outwait-core\noutwait' "$(to_publish 0.10.0)"
echo '{"name":"outwait-core","vers":"0.10.0"}' >> "$RELEASE_ROOT/index/outwait-core"
check "crates after a failure" "outwait" "$(to_publish 0.10.0)"
echo '{"name":"outwait","vers":"0.10.0"}' >> "$RELEASE_ROOT/index/outwait"
check "crates that are published" "" "$(to_publish 0.10.0)"
touch "$RELEASE_ROOT/index/outwait.down"
refuses "crates when crates.io is down" to_publish 0.10.0
refuses "crates without a version" to_publish

((status == 0)) && echo "ok: release scripts"
exit "$status"
