#!/bin/bash
# check-airc-pin-fresh.sh — ratchet (card d892271b): the git-pinned airc crates must not
# sit more than N days behind CambrianTech/airc canary.
#
# WHY THIS EXISTS (the unmet DoD clause of card 1eae3796). In late November 2026 continuum
# pinned every airc-* crate to a rev that was 19 DAYS OLD at discovery and had grown to 22
# by the time #6338/#6340 bumped it. Nothing in CI noticed, because nothing COULD: Cargo.toml
# only changes when someone bumps it, so drift accumulates silently BETWEEN bumps, and a
# PR-gated check that only runs on Cargo.toml-touching PRs never fires during the drift.
# Re-pins were tracked as ad-hoc cards (the 5bd642f7 class) — a process, not a gate. This is
# DoD clause 2 of card 1eae3796: "a ratchet or CI check flags a pin older than N days from
# airc canary (N measured, not guessed)."
#
# N IS MEASURED. Every consecutive bump interval in continuum's own history — all 58 gaps
# between distinct airc rev pins, 2026-06-08 → 2026-11-30, extracted with
#   git log --reverse -G 'airc-core = \{ git' -- Cargo.toml
# and the rev read out of each commit's Cargo.toml:
#     p50=1d  p75=5d  p90=10d  max=22d
#     gaps >= 8d are exactly the tail: 8,8,10,10,12,12,16,22 — the last one being THE
#     incident (a3a7396 → 25f9755), recorded as "19 days behind" when it was found.
# N=14 sits above p90 with margin: every observed cadence gap up to 12 days passes, and an
# incident-class state gets flagged around day 15 — before it becomes the next "N days
# behind" card. Re-measure (the loop above) if the tail changes; override for tests only via
# AIRC_PIN_MAX_AGE_DAYS.
#
# SEMANTICS: age = canary-tip commit date − pinned-rev commit date, both in airc repo time
# (%ct). A pin equal to the tip is ALWAYS fresh regardless of wall clock — quiet upstream
# does not rot a pin; this measures how far behind current canary the pin sits, which is the
# sense card 1eae3796's title uses ("19 days BEHIND airc canary"). With continuously-moving
# upstream, age grows ~1:1 with time-since-last-bump, so the bump-cadence measurement above
# is the right yardstick for the runtime number.
#
# COST (the card's constraint): no full clone, ever. Stage 1 fetches only the tip (--depth=1)
# and a pin equal to the tip passes immediately — the common case right after a bump. Only a
# not-at-tip pin pays stage 2: one more fetch bounded by --shallow-since=(N+30) days before
# the TIP date (epoch-relative, so a quiet upstream cannot produce a false "unreachable").
# Commit objects only; no blobs, no worktree. Runs on PRs touching Cargo.toml/Cargo.lock and
# weekly on schedule (.github/workflows/airc-pin-freshness.yml).
#
# A RATCHET THAT CANNOT LOOK MUST SAY SO: fetch failure exits non-zero (3) with a message —
# it never passes silently (the 36e8fdd6 class: a success signal that cannot report failure).

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

MAX_AGE_DAYS="${AIRC_PIN_MAX_AGE_DAYS:-14}"
AIRC_REMOTE="${AIRC_REPO_URL:-https://github.com/CambrianTech/airc.git}"
AIRC_BRANCH="${AIRC_BRANCH:-canary}"
MANIFEST="${AIRC_PIN_MANIFEST:-$REPO_ROOT/Cargo.toml}"

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

# die <exit-code> <message...> — annotation first (GitHub renders it on the check), then the
# same text plainly so a local run reads the same as CI.
die() {
  local code="$1"; shift
  printf '::error::%s\n' "$*" >&2
  printf '%s\n' "$*" >&2
  exit "$code"
}

[ -f "$MANIFEST" ] || die 2 "manifest not found: $MANIFEST (AIRC_PIN_MANIFEST override?)"

# ---- 1. the pin(s) from Cargo.toml -------------------------------------------------------
# Anchored at column 0 and on `airc-<name>` + `=` so comment history lines ("# airc-ipc
# pulls ...") and indented workspace-member strings never match — the same extraction the N
# measurement used, so what is checked is exactly what was measured. The `git =` requirement
# excludes PATH deps that share the name (core/airc-test-fixtures is a workspace crate, not an
# upstream pin): only git-sourced lines are pins this ratchet can measure.
grep -E '^airc-[A-Za-z0-9_-]+[[:space:]]*=[[:space:]]*\{[[:space:]]*git[[:space:]]*=' "$MANIFEST" > "$TMP/pin-lines.txt" 2>/dev/null || true
sed -n 's/.*rev = "\([0-9a-fA-F]\{7,40\}\)".*/\1/p' "$TMP/pin-lines.txt" > "$TMP/revs.txt" || true

AIRCLINES=$(wc -l < "$TMP/pin-lines.txt" | tr -d '[:space:]')
REVSLINES=$(wc -l < "$TMP/revs.txt" | tr -d '[:space:]')

if [ "$AIRCLINES" = "0" ]; then
  die 2 "no git-pinned airc crates found in $MANIFEST — this ratchet is out of sync with the manifest, and a gate that silently passes when its subject disappears is worse than no gate (36e8fdd6 class). If the airc deps moved or became path deps, update this script."
fi
if [ "$REVSLINES" != "$AIRCLINES" ]; then
  die 2 "$((AIRCLINES - REVSLINES)) of $AIRCLINES airc-* lines in $MANIFEST carry no rev = \"<sha>\" — mixed branch/tag pinning is not what the Cargo.toml contract allows (all crates resolve from one rev)."
fi

sort -u "$TMP/revs.txt" > "$TMP/unique-revs.txt"
UNIQ=$(wc -l < "$TMP/unique-revs.txt" | tr -d '[:space:]')
if [ "$UNIQ" != "1" ]; then
  die 2 "mixed pins: $UNIQ distinct airc revs in $MANIFEST ($(tr '\n' ' ' < "$TMP/unique-revs.txt")). All airc-* crates must resolve from ONE rev; bump or fix them together."
fi
PIN="$(head -1 "$TMP/unique-revs.txt")"

# ---- 2. fetch the canary tip (stage 1: depth 1) -------------------------------------------
mkdir -p "$TMP/fetch"
git init -q "$TMP/fetch" 2>/dev/null || true
git -C "$TMP/fetch" remote add origin "$AIRC_REMOTE"

if ! git -C "$TMP/fetch" fetch -q --depth=1 origin "$AIRC_BRANCH" 2> "$TMP/fetch.err"; then
  die 3 "could not fetch $AIRC_BRANCH tip from $AIRC_REMOTE: $(head -3 "$TMP/fetch.err" | tr '\n' ' ') — freshness UNKNOWN is a failure to report, never a pass."
fi
TIP="$(git -C "$TMP/fetch" rev-parse FETCH_HEAD)"

if [ "$PIN" = "$TIP" ]; then
  echo "✅ airc pin fresh: pinned == $AIRC_BRANCH tip ($PIN), age 0d (ceiling ${MAX_AGE_DAYS}d)."
  echo "airc-pin-freshness: pin=$PIN tip=$TIP age_days=0 max_days=$MAX_AGE_DAYS verdict=fresh"
  exit 0
fi

# ---- 3. deepen only when the pin is not the tip (stage 2, bounded window) ------------------
TIP_CT="$(git -C "$TMP/fetch" show -s --format=%ct "$TIP")"
WINDOW_DAYS=$((MAX_AGE_DAYS + 30))
if ! git -C "$TMP/fetch" fetch -q --shallow-since="@$((TIP_CT - WINDOW_DAYS * 86400))" origin "$AIRC_BRANCH" 2> "$TMP/fetch2.err"; then
  die 3 "could not deepen the $AIRC_BRANCH fetch from $AIRC_REMOTE: $(head -3 "$TMP/fetch2.err" | tr '\n' ' ') — freshness UNKNOWN is a failure to report, never a pass."
fi

if ! git -C "$TMP/fetch" cat-file -e "${PIN}^{commit}" 2>/dev/null; then
  die 2 "airc pin $PIN is NOT reachable within ${WINDOW_DAYS}d of the $AIRC_BRANCH tip — it is either more than ${WINDOW_DAYS} days behind (definitely past the ${MAX_AGE_DAYS}d ceiling), erased by a rebase/force-push, or a typo. Bump every airc-* rev= to canary tip $TIP."
fi

if ! git -C "$TMP/fetch" merge-base --is-ancestor "$PIN" "$TIP"; then
  die 2 "airc pin $PIN exists but is NOT an ancestor of $AIRC_BRANCH tip $TIP — the pinned history diverged (rebase/force-push upstream). Re-pin to $TIP."
fi

# ---- 4. measured age vs the ceiling ---------------------------------------------------------
PIN_CT="$(git -C "$TMP/fetch" show -s --format=%ct "$PIN")"
AGE_DAYS=$(( (TIP_CT - PIN_CT) / 86400 ))

if [ "$AGE_DAYS" -gt "$MAX_AGE_DAYS" ]; then
  die 1 "airc pin STALE: continuum pins the airc crates $((AGE_DAYS)) days behind $AIRC_BRANCH tip ${TIP} (ceiling ${MAX_AGE_DAYS}d, measured from bump cadence — see header of this script). Bump every airc-* rev= entry in Cargo.toml to $TIP and refresh Cargo.lock (the 1eae3796 flow)."
fi

echo "✅ airc pin fresh: pinned ${PIN} sits ${AGE_DAYS}d behind $AIRC_BRANCH tip $(printf '%.7s' "$TIP") (ceiling ${MAX_AGE_DAYS}d; p50=1d p75=5d p90=10d measured)."
echo "airc-pin-freshness: pin=$PIN tip=$TIP age_days=$AGE_DAYS max_days=$MAX_AGE_DAYS verdict=fresh"