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
#
# The false-pass classes are permanent fixtures too (Codex's review of #6412, 2026-12-20):
#   revfresh    — `rev` written before `git`: must be MEASURED, not dropped (the old grep's
#                 ordering assumption); a legitimate reordered manifest still passes fresh.
#   revfirst    — one pin git-first at tip + one rev-first stale: the old extractor measured
#                 only the first and passed FRESH; the parsed ratchet sees both revs → mixed.
#   renamed     — an airc pin under a non-airc-* name, stale: invisible to name-prefix
#                 matching (old gate passed fresh); URL-based identification measures it.
#   forkpin     — a dep pointing at a DIFFERENT repository at the tip's SHA: old gate read the
#                 rev and found it "fresh" upstream; the ratchet refuses to measure a pointer
#                 that is not the airc repo (exit 2, before any fetch).
#   lockmismatch — manifest pins the tip but Cargo.lock resolved a different rev: the
#                 declaration/resolution cross-check fails loudly where text matching never
#                 looked. Every fixture that reaches resolution verification carries a
#                 matching synthetic Cargo.lock; the mismatch fixture corrupts exactly one.
# Second-round holds (Codex on a05a6360, 2026-12-20) are fixtures too: badfrag / nofrag prove
# the #fragment — the resolved commit, full 40-hex in real locks — is validated against the
# rev rather than stripped; forkalias proves an airc-named lock entry at a fork URL fails
# even when the manifest's own pins are clean.
# Third-round hold (Codex on 0dc436c8/ace66b75) is a fixture too: renameok proves a valid
# package = "airc-lib" rename resolves through the lock BY PACKAGE NAME; renamefork proves a
# renamed fork pointer is classified by that resolved name and refused before any fetch.
# Fourth-round hold (Codex on 5528c6f4) is a fixture too: regshadow proves a registry TABLE
# spec — chat = { package = "airc-lib", version = "1" } — fails loudly beside another valid git
# pin; the is_str-only check let that shape through (the lock pass only judges git+ lines).

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CHECKER="$SCRIPT_DIR/../check-airc-pin-fresh.sh"

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

NOW=$(date +%s)
DAY=86400
MAXD=5

REPO_URL="file://$TMP/remote"   # what the fixtures declare AND what AIRC_REPO_URL resolves to
FORK_URL="file://$TMP/fork"     # a DIFFERENT repository, for the fork-at-same-SHA fixture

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

bash -c 'cd "$1" && git init -q .' _ "$TMP/fork" 2>/dev/null || true  # plausibility only; never fetched

# bash 3.2 has no associative arrays — one SHA_<off> variable per offset
for off in 90 45 20 8 6 3 1; do
  epoch=$((NOW - off * DAY))
  GIT_AUTHOR_DATE="@$epoch +0000" GIT_COMMITTER_DATE="@$epoch +0000" \
    sh -c "cd '$TMP/remote' && echo 'commit $off days ago' > f.txt && git add -A && GIT_AUTHOR_DATE='@$epoch +0000' GIT_COMMITTER_DATE='@$epoch +0000' git commit -qm 'c$off'"
  eval "SHA_$off=\$(git -C '$TMP/remote' rev-parse HEAD)"
done
TIP_SHA="$SHA_1"

# ---- fixture manifests + locks ------------------------------------------------------------------
manifest() { # $1=name, rest = manifest lines; writes $TMP/$1.toml under [workspace.dependencies] — the table continuum actually keeps its pins in
  local name="$1"; shift
  { printf '[workspace.dependencies]\n'; for line in "$@"; do printf '%s\n' "$line"; done; } > "$TMP/$name.toml"
}
airc_line() { printf 'airc-%s = { git = "%s", rev = "%s" }\n' "$1" "$REPO_URL" "$2"; }
writelock() { # $1=name, then pairs dep=rev → $TMP/$1.lock with matching git+ source lines in the
              # REAL lock format: ?rev=<full>#<fragment>, where the fragment IS the resolved commit —
              # a full 40-hex one equal to rev (Codex read all 15 real sources at #6491's head).
  local name="$1"; shift
  : > "$TMP/$name.lock"
  printf 'version = 3\n' >> "$TMP/$name.lock"
  for pair in "$@"; do
    local r="${pair#*=}"
    printf '[[package]]\nname = "%s"\nversion = "0.1.0"\nsource = "git+%s?rev=%s#%s"\n\n' \
      "${pair%%=*}" "$REPO_URL" "$r" "$r" >> "$TMP/$name.lock"
  done
}

manifest fresh    "$(airc_line core "$TIP_SHA")"          "$(airc_line lib "$TIP_SHA")"
writelock fresh   airc-core="$TIP_SHA" airc-lib="$TIP_SHA"
manifest at_max   "$(airc_line core "$SHA_6")"            # age from tip == 5d == ceiling → pass
writelock at_max  airc-core="$SHA_6"
manifest under    "$(airc_line core "$SHA_3")"            # age 2d → pass
writelock under   airc-core="$SHA_3"
manifest stale    "$(airc_line core "$SHA_8")"            # age 7d > 5 → exit 1
writelock stale   airc-core="$SHA_8"
manifest far      "$(airc_line core "$SHA_20")"           # age 19d, in window → exit 1
writelock far     airc-core="$SHA_20"
manifest outwin   "$(airc_line core "$SHA_45")"           # age 44d > window 35d → exit 2 unreachable
writelock outwin  airc-core="$SHA_45"
manifest mixed    "$(airc_line core "$TIP_SHA")"          "$(airc_line lib "$SHA_8")"  # two revs → exit 2 (before the lock is read)
manifest nopins   '# airc-core = { git = "https://github.com/CambrianTech/airc", rev = "deadbeef" }' \
                  'airc-test-fixtures = { path = "core/airc-test-fixtures" }' \
                  'serde = { version = "1", features = ["derive"] }'                   # comment + path-dep only → exit 2

# false-pass classes (Codex, #6412 review) — each one passed the OLD text-matching extractor:
manifest revfresh "$(airc_line core "$TIP_SHA")" \
                  "airc-lib = { rev = \"${TIP_SHA}\", git = \"$REPO_URL\" }"           # reordered keys, both fresh → pass
writelock revfresh airc-core="$TIP_SHA" airc-lib="$TIP_SHA"
manifest revfirst "$(airc_line core "$TIP_SHA")" \
                  "airc-lib = { rev = \"${SHA_8}\", git = \"$REPO_URL\" }"             # stale line written rev-first → old: dropped, FRESH; new: mixed
# (revfirst dies on the single-rev invariant before the lock is read — no lock needed)
manifest renamed  "$(airc_line core "$TIP_SHA")" \
                  "continuum-airc = { git = \"$REPO_URL\", rev = \"${SHA_8}\" }"       # stale pin under a non-airc-* name → old: invisible, FRESH; new: mixed
# (renamed likewise dies on single-rev before the lock)
manifest forkpin  "airc-core = { git = \"$FORK_URL\", rev = \"${TIP_SHA}\" }"          # different repo at the tip's SHA → exit 2, no fetch

manifest lockmismatch "$(airc_line core "$TIP_SHA")"                                    # manifest says tip…
writelock lockmismatch airc-core="$SHA_8"                                               # …lock resolved an older rev → exit 2

# second-round holds (Codex on a05a6360): the #fragment IS the resolved commit and must equal
# the rev; an airc-named entry at a fork URL fails even when the manifest's own pins are clean.
manifest badfrag "$(airc_line core "$TIP_SHA")"                                         # …but the resolved commit is another one → exit 2
{ printf 'version = 3\n[[package]]\nname = "airc-core"\nversion = "0.1.0"\nsource = "git+%s?rev=%s#%s"\n' \
    "$REPO_URL" "$TIP_SHA" "$SHA_8" > "$TMP/badfrag.lock"; }
manifest nofrag  "$(airc_line core "$TIP_SHA")"                                         # …with no #fragment at all → exit 2
{ printf 'version = 3\n[[package]]\nname = "airc-core"\nversion = "0.1.0"\nsource = "git+%s?rev=%s"\n' \
    "$REPO_URL" "$TIP_SHA" > "$TMP/nofrag.lock"; }
manifest forkalias "$(airc_line core "$TIP_SHA")"                                       # clean manifest pin…
{ printf 'version = 3\n' > "$TMP/forkalias.lock"
  printf '[[package]]\nname = "airc-core"\nversion = "0.1.0"\nsource = "git+%s?rev=%s#%s"\n\n' \
    "$REPO_URL" "$TIP_SHA" "$TIP_SHA" >> "$TMP/forkalias.lock"
  printf '[[package]]\nname = "airc-lib"\nversion = "0.1.0"\nsource = "git+%s?rev=%s#%s"\n\n' \
    "$FORK_URL" "$TIP_SHA" "$TIP_SHA" >> "$TMP/forkalias.lock"; }                      # …but a lock alias resolves from a fork → exit 2

# third-round hold (Codex on 0dc436c8/ace66b75): Cargo resolves a dependency to its PACKAGE,
# which is what the lock names it — spec.package must be resolved before classification and
# matching. A valid rename passes the full lock check; a renamed fork pointer is refused by name.
manifest renameok  "chat = { package = \"airc-lib\", git = \"$REPO_URL\", rev = \"${TIP_SHA}\" }" # valid rename → fresh
writelock renameok airc-lib="$TIP_SHA"                                                             # lock names it by its PACKAGE, not the key
manifest renamefork "chat = { package = \"airc-lib\", git = \"$FORK_URL\", rev = \"${TIP_SHA}\" }"  # renamed fork pointer → exit 2, no fetch

# fourth-round hold (Codex on 5528c6f4): a registry TABLE spec for an airc-* package is a shadow
# in either manifest shape; it dies in classification before the lock is read — no lock needed.
manifest regshadow "$(airc_line core "$TIP_SHA")" \
                  'chat = { package = "airc-lib", version = "1" }'                   # valid git pin present + registry table spec → exit 2

# ---- runner -------------------------------------------------------------------------------------
FAILURES=0
check() { # $1=label, $2=expected-exact-status ('any-nonzero' allowed), $3=manifest, $4+=substring that must appear in output
  local label="$1" want="$2" man="$3"; shift 3
  local out status=0
  out="$(AIRC_REPO_URL="$REPO_URL" AIRC_BRANCH=canary AIRC_PIN_MAX_AGE_DAYS=$MAXD \
         AIRC_PIN_MANIFEST="$TMP/$man.toml" AIRC_PIN_LOCK="$TMP/$man.lock" bash "$CHECKER" 2>&1)" || status=$?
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
check "rev-before-git keys are measured, not dropped"     0 revfresh       "verdict=fresh"
check "stale line written rev-first is seen (was a false fresh)" 2 revfirst "mixed pins"
check "renamed stale pin is seen by repo URL (was invisible)"    2 renamed  "mixed pins"
check "fork at the same SHA is refused, never measured"   2 forkpin        "not the airc repository"
check "lock resolving a different rev fails loudly"       2 lockmismatch   "disagrees with Cargo.toml"
check "lock #fragment differing from the rev fails loudly" 2 badfrag      "#fragment" "differs from pinned rev"
check "lock source with no #fragment fails loudly"        2 nofrag       "has no #fragment"
check "airc-named lock alias at a fork URL fails loudly"  2 forkalias    "fork pointer at resolution level"
check "valid package= rename resolves through the lock by package name" 0 renameok   "verdict=fresh"
check "renamed fork pointer is refused by its resolved package name"     2 renamefork "not the airc repository"
check "registry table spec shadowing an airc name fails loudly"          2 regshadow  "registry-sourced, not a git pin"

if [ "$FAILURES" != "0" ]; then
  echo "FAILED: $FAILURES check(s) on the airc-pin-freshness ratchet (card d892271b)" >&2
  exit 1
fi
echo "ok: check-airc-pin-fresh flags stale pins, sees reordered/renamed/forked pointers, resolves package= renames through the lock by name, and validates fragments — no silent-pass paths (card d892271b)"
