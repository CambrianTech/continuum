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
# PINS ARE FOUND BY REPOSITORY URL, NOT BY TEXT ANCHORS. The first revision grepped for
# `^airc-* = { git = ...` and pulled the rev out of each matched line. Codex's review of
# #6412 (2026-12-20) reproduced three false passes against that extractor:
#   1. a dependency line with `rev` written BEFORE `git` — the grep's ordering assumption
#      dropped the line, so it was never measured;
#   2. a renamed airc-lib dependency — no longer matched by the name prefix at all;
#   3. a DIFFERENT repository pinned at the same SHA — the script assumed any extracted rev
#      pointed at upstream and measured its age there: a fork pointer passed as "fresh".
# So stage 1 now parses Cargo.toml and Cargo.lock as TOML with the Rust bin pin-fresh-parse
# (the `toml` crate tools/manifest-gen already depends on — project rule is Rust only, no
# interpreter probing or compatibility paths), and identifies an airc pin as ANY git dependency
# whose URL is the airc repository — name-independent, key-order-independent. A dep NAMED
# airc-* that resolves from anywhere else (fork pointer, registry shadow) fails loudly: the
# single-rev-from-airc-canary contract does not allow it, and a gate that ignores such a
# line is back in class 3. PATH deps named airc-* (core/airc-test-fixtures) stay exempt —
# they are workspace crates, not upstream pins; TOML parsing makes the exemption structural
# (a `path` spec simply carries no git URL) instead of a comment about which lines the grep
# happened to skip.
#
# THE LOCK AGREES OR IT IS RED. Parsing the manifest only proves what continuum DECLARES;
# Codex's second ask is that Cargo.lock prove it RESOLVED so: for every pin, the lock must
# carry a [[package]] entry of the same name whose source line is git+<airc-url>?rev=<the
# very rev the manifest pins>, URL and SHA both compared — AND its #fragment. The fragment IS
# the resolved commit (all real lock sources carry the full 40-hex one): Codex's second round
# caught that a05a6360 stripped it, which would have let ?rev=correct#different pass; a
# missing or differing fragment now fails with both values quoted. A hand-edited or stale
# lock — including one that resolved the dep from another repository at the same SHA (class 3,
# at resolution level) — fails loudly.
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
# COST (the card's constraint): no full clone, ever. Stage 1 runs pin-fresh-parse over two
# files that already sit in the checkout — no network; only the first run pays a one-time
# build of the bootstrap tool. Stage 2 fetches only the tip (--depth=1) and a pin equal to the tip passes immediately — the common case right after
# a bump. Only a not-at-tip pin pays stage 3: one more fetch bounded by --shallow-since=(N+30)
# days before the TIP date (epoch-relative, so a quiet upstream cannot produce a false
# "unreachable"). Commit objects only; no blobs, no worktree. Runs on PRs touching
# Cargo.toml/Cargo.lock and weekly on schedule (.github/workflows/airc-pin-freshness.yml).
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
LOCKFILE="${AIRC_PIN_LOCK:-$(dirname "$MANIFEST")/Cargo.lock}"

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

# ---- 1. the pins, parsed as TOML by pin-fresh-parse (Rust) + cross-checked against Cargo.lock ----
# Project rule (Joel, via Codex's #6412 review): no Python in a shipped check — stage 1 is the
# Rust bin pin-fresh-parse on manifest-gen's existing `toml` dependency (no new crates). The
# first run builds it (a bootstrap tool: serde + toml only); later runs reuse target/.
# pin-fresh-parse prints exactly one line, PIN=<rev>, on success; contract violations print a
# "pin-fresh-parse:"-prefixed reason and exit 2. A build failure is an environment problem
# (exit 3 here) — freshness UNKNOWN is a failure to report, never a pass.
PARSE_OUT="$(AIRC_REPO_URL="$AIRC_REMOTE" cargo run --quiet --release \
             --manifest-path "$REPO_ROOT/Cargo.toml" -p manifest-gen --bin pin-fresh-parse \
             -- "$MANIFEST" "$LOCKFILE" 2>"$TMP/parse.err")" || { rc=$?; msg="$(head -1 "$TMP/parse.err" 2>/dev/null || true)"; [ -n "$msg" ] || msg="pin parser failed with exit $rc and no message"; case "$msg" in pin-fresh-parse:*) die 2 "${msg#pin-fresh-parse: }";; *) die 3 "could not build or run pin-fresh-parse (tools/manifest-gen): $msg — freshness UNKNOWN is a failure to report, never a pass.";; esac; }

case "$PARSE_OUT" in
  PIN=?*) ;;
  *) die 2 "pin parser returned no rev (last line: ${PARSE_OUT:-<empty>}) — treat as a contract violation, not a pass." ;;
esac
PIN="${PARSE_OUT#PIN=}"

# ---- 2. fetch the canary tip (stage 1 of the git work: depth 1) ---------------------------
mkdir -p "$TMP/fetch"
git init -q "$TMP/fetch" 2>/dev/null || true
git -C "$TMP/fetch" remote add origin "$AIRC_REMOTE"
# a fetch starts git's maintenance in the background, which writes here while the trap removes it: a fresh pin exited 1
# on "Directory not empty" (#6619, 2026-12-26). A scratch clone needs none.
git -C "$TMP/fetch" config maintenance.auto false

if ! git -C "$TMP/fetch" fetch -q --depth=1 origin "$AIRC_BRANCH" 2> "$TMP/fetch.err"; then
  die 3 "could not fetch $AIRC_BRANCH tip from $AIRC_REMOTE: $(head -3 "$TMP/fetch.err" | tr '\n' ' ') — freshness UNKNOWN is a failure to report, never a pass."
fi
TIP="$(git -C "$TMP/fetch" rev-parse FETCH_HEAD)"

if [ "$PIN" = "$TIP" ]; then
  echo "✅ airc pin fresh: pinned == $AIRC_BRANCH tip ($PIN), age 0d (ceiling ${MAX_AGE_DAYS}d)."
  echo "airc-pin-freshness: pin=$PIN tip=$TIP age_days=0 max_days=$MAX_AGE_DAYS verdict=fresh"
  exit 0
fi

# ---- 3. deepen only when the pin is not the tip (bounded window) --------------------------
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

echo "✅ airc pin fresh: pinned ${PIN} sits ${AGE_DAYS}d behind $AIRC_BRANCH tip ${TIP} (ceiling ${MAX_AGE_DAYS}d; p50=1d p75=5d p90=10d measured)."
echo "airc-pin-freshness: pin=$PIN tip=$TIP age_days=$AGE_DAYS max_days=$MAX_AGE_DAYS verdict=fresh"
