#!/usr/bin/env bash
# What this catches: a half-published or altered archive restored as whole, or a miss failing the build it only speeds up.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
source "$here/../lib/published-archive.sh"
work="$(mktemp -d)"; trap 'rm -rf "$work"' EXIT
export BUILD_SHA=test GH_REPO=owner/repo
cd "$work" # outside any checkout, as the save is
command -v sha256sum >/dev/null || sha256sum() { shasum -a 256 "$@"; }
# a release is a directory of files here
gh() {
  local verb="$2" tag="$3"; shift 3
  [ "${GH_REPO:-}" = owner/repo ] || { echo "no repository" >&2; return 1; }
  case "$verb" in
    view) [ -d "$work/$tag" ] ;;
    create) mkdir -p "$work/$tag" ;;
    upload) cp "$2" "$work/$tag/" ;;
    download) [ -f "$work/$tag/$4" ] && cp "$work/$tag/$4" "$2/" ;;
  esac
}
mkdir -p "$work/made/lib"; echo engine > "$work/made/lib/a.lib"
if published_archive_restore t engine "$work/none"; then echo "FAIL: restored what was never published"; exit 1; fi
published_archive_save t engine "$work/made" notes
published_archive_restore t engine "$work/back"
[ "$(cat "$work/back/lib/a.lib")" = engine ] || { echo "FAIL: not what was saved"; exit 1; }
for archive in "$work"/t/engine-*.tar.gz; do echo altered >> "$archive"; done
if published_archive_restore t engine "$work/altered"; then echo "FAIL: restored an altered archive"; exit 1; fi
[ ! -e "$work/altered" ] || { echo "FAIL: left a half"; exit 1; }
rm "$work"/t/engine-*.tar.gz
if published_archive_restore t engine "$work/gone"; then echo "FAIL: restored a marker with no archive"; exit 1; fi
if (unset GH_REPO; published_archive_save t engine "$work/made" notes) 2>/dev/null; then echo "FAIL: saved with no repository named"; exit 1; fi
echo "PASS published archives restore whole or not at all"
