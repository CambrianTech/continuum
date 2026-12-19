#!/bin/bash
# Self-running ratchet test for tools/scripts/check-airc-pin-fresh.sh (card d892271b).
#
# Builds a SYNTHETIC "airc" remote whose canary commits sit at exact epoch offsets from now
# (GIT_AUTHOR_DATE/GIT_COMMITTER_DATE = "@<epoch> +0000"), then runs the real checker against
# fixture manifests via the AIRC_* env overrides. No network, no real repo — and critically,
# the STALE fixtures prove the gate goes RED: a ratchet that cannot fail is decoration
# (the pipefail-ratchet workflow's mutation-proof argument, applied here as permanent tests).
#
# Ceiling under test: AIRC_PIN_MAX_AGE_DAYS=5 → fetch window = 5+30 = 35d before the tip.
# Synthetic canary commit ages (days before NOW): 90, 45, 20, 8, 6, 3, 1(tip).
# Ages measured from the TIP (now-1d): off3→2d pass · off6→5d pass (=ceiling, fail is >N) ·
# off8→7d FAIL(1) · off20→19d FAIL(1), inside window · off45→44d unreachable FAIL(2).

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CHECKER="$SCRIPT_DIR/../check-airc-pin-fresh.sh"

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

NOW=$(date +%s)
DAY=86400
MAXD=5

# ---- synthetic remote -------------------------------------------------------------------------
mkdir -p "$TMP/remote"
git init -q "$TMP/remote"
git -C "$TMP/remote" symbolic-ref HEAD refs/heads/canary 2>/dev/null || git -C "$TMP/remote" checkout -q -b canary
# The synthetic commits below must not depend on an ambient git identity: GitHub's runners
# set none (the first CI run of this very suite died there, run 49402295204 — "empty ident
# name"), while a developer machine usually has one, which is how the bug hid. Repo-local
# config makes the fixture hermetic in both places.
git -C "$TMP/remote" config user.name "airc-pin-freshness ratchet test"
git -C "$TMP/remote" config user.email "ratchet-test@continuum.invalid"

# bash 3.2 has no associative arrays — one SHA_<off> variable per offset
for off in 90 45 20 8 6 3 1; do
  epoch=$((NOW - off * DAY))
  GIT_AUTHOR_DATE="@$epoch +0000" GIT_COMMITTER_DATE="@$epoch +0000" \
    sh -c "cd '$TMP/remote' && echo 'commit $off days ago' > f.txt && git add -A && GIT_AUTHOR_DATE='@$epoch +0000' GIT_COMMITTER_DATE='@$epoch +0000' git commit -qm 'c$off'"
  eval "SHA_$off=\$(git -C '$TMP/remote' rev-parse HEAD)"
done
TIP_SHA="$SHA_1"

# ---- fixture manifests -------------------------------------------------------------------------
manifest() { # $1=name, rest = airc lines; writes $TMP/$1.toml
  local name="$1"; shift
  { for line in "$@"; do printf '%s\n' "$line"; done; } > "$TMP/$name.toml"
}
airc_line() { printf 'airc-%s = { git = "https://github.com/CambrianTech/airc", rev = "%s" }\n' "$1" "$2"; }

manifest fresh    "$(airc_line core "$TIP_SHA")"          "$(airc_line lib "$TIP_SHA")"
manifest at_max   "$(airc_line core "$SHA_6")"            # age from tip == 5d == ceiling → pass
manifest under    "$(airc_line core "$SHA_3")"            # age 2d → pass
manifest stale    "$(airc_line core "$SHA_8")"            # age 7d > 5 → exit 1
manifest far      "$(airc_line core "$SHA_20")"           # age 19d, in window → exit 1
manifest outwin   "$(airc_line core "$SHA_45")"           # age 44d > window 35d → exit 2 unreachable
manifest mixed    "$(airc_line core "$TIP_SHA")"          "$(airc_line lib "$SHA_8")"  # two revs → exit 2
manifest nopins   '# airc-core = { git = "https://github.com/CambrianTech/airc", rev = "deadbeef" }' \
                  'airc-test-fixtures = { path = "core/airc-test-fixtures" }' \
                  'serde = { version = "1", features = ["derive"] }'                   # comment + path-dep only → exit 2

# ---- runner -------------------------------------------------------------------------------------
FAILURES=0
check() { # $1=label, $2=expected-exact-status ('any-nonzero' allowed), $3=manifest, $4+=substring that must appear in output
  local label="$1" want="$2" man="$3"; shift 3
  local out status=0
  out="$(AIRC_REPO_URL="file://$TMP/remote" AIRC_BRANCH=canary AIRC_PIN_MAX_AGE_DAYS=$MAXD \
         AIRC_PIN_MANIFEST="$TMP/$man.toml" bash "$CHECKER" 2>&1)" || status=$?
  local ok=1
  if [ "$want" = "any-nonzero" ]; then
    [ "$status" != "0" ] || ok=0
  else
    [ "$status" = "$want" ] || ok=0
  fi
  for needle in "$@"; do
    case "$out" in *"$needle"*) ;; *) ok=0 ;; esac
  done
  if [ "$ok" = "1" ]; then
    echo "  ok: $label (exit $status)"
  else
    FAILURES=$((FAILURES + 1))
    echo "  FAIL: $label — expected exit '$want', got '$status'; output:"
    printf '%s\n' "$out" | sed 's/^/        /'
  fi
}

check "pin == tip passes as fresh (fast path)"            0 fresh          "fresh" "age_days=0"
check "pin exactly at the ceiling passes (>N, not >=N)"   0 at_max         "verdict=fresh"
check "pin under the ceiling passes"                      0 under          "verdict=fresh"
check "stale pin (6d > 5) fails with the measured age"    1 stale          "STALE" "days behind" "ceiling 5d"
check "far-but-reachable pin fails as measured stale"     1 far            "STALE"
check "pin outside the fetch window fails unreachable"    any-nonzero outwin "NOT reachable"
check "mixed revs fail loudly"                            2 mixed          "mixed pins"
check "comment-only manifest cannot pass silently"        2 nopins         "out of sync"

if [ "$FAILURES" != "0" ]; then
  echo "FAILED: $FAILURES check(s) on the airc-pin-freshness ratchet (card d892271b)" >&2
  exit 1
fi
echo "ok: check-airc-pin-fresh flags stale pins and passes fresh ones, with no silent-pass paths (card d892271b)"