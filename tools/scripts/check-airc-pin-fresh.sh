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
# So stage 1 now parses Cargo.toml as TOML (python3 stdlib tomllib, `python` fallback for
# dev machines without the python3 alias) and identifies an airc pin as ANY git dependency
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
# very rev the manifest pins>, URL and SHA both compared. A hand-edited or stale lock —
# including one that resolved the dep from another repository at the same SHA (class 3, at
# resolution level) — fails with the two sources quoted side by side.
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
# COST (the card's constraint): no full clone, ever. Stage 1 is an in-process TOML parse of
# two files that already sit in the checkout — no network at all. Stage 2 fetches only the
# tip (--depth=1) and a pin equal to the tip passes immediately — the common case right after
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

# The candidate must be EXECUTED, not merely located: Windows ships "App Execution Alias"
# stubs named python3.exe / python.exe on PATH that only print a Microsoft Store hint when
# run — `command -v` happily finds them and hands the ratchet an interpreter that parses
# nothing. Probe each candidate for a working TOML library before trusting it.
find_python() {
  local c
  for c in python3 python py; do
    if "$c" -c 'import sys
try:
    import tomllib
except ModuleNotFoundError:
    try:
        import tomli
    except ModuleNotFoundError:
        raise SystemExit(1)
' >/dev/null 2>&1; then
      command -v "$c"
      return 0
    fi
  done
  return 1
}
PYTHON="$(find_python || true)"
[ -n "$PYTHON" ] || die 3 "no usable Python interpreter (python3/python/py with stdlib tomllib or pip's tomli) on PATH — stage 1 parses the manifest as TOML and deliberately has no text-matching fallback: pattern matching is exactly how rev-before-git pins, renamed deps, and fork-at-same-SHA pointers false-passed (Codex review of #6412). Freshness UNKNOWN is a failure to report, never a pass."
# The parser prints exactly one line, PIN=<rev>, on success. Exit 3 = environment problem
# (no TOML library); any other non-zero = manifest/lock contract violation (exit 2 here),
# with the reason as its first stderr line.
PARSE_OUT="$(AIRC_REPO_URL="$AIRC_REMOTE" "$PYTHON" - "$MANIFEST" "$LOCKFILE" <<'PYEOF' 2>"$TMP/parse.err"
import os, re, sys
try:
    import tomllib
except ModuleNotFoundError:
    try:
        import tomli as tomllib
    except ModuleNotFoundError:
        print("no tomllib or tomli available — need Python >= 3.11 (or pip install tomli)", file=sys.stderr)
        sys.exit(3)

def fail(msg):
    print(msg, file=sys.stderr)
    sys.exit(2)

manifest_path = sys.argv[1]
lock_path = sys.argv[2]
canonical = os.environ["AIRC_REPO_URL"]

from urllib.parse import urlsplit

def norm(url):
    p = urlsplit(url.strip())
    path = p.path.rstrip("/")
    if path.endswith(".git"):
        path = path[:-4]
    return (p.scheme.lower(), p.netloc.lower(), path)

CN = norm(canonical)

try:
    with open(manifest_path, "rb") as f:
        man = tomllib.load(f)
except Exception as e:  # OSError or TOMLDecodeError — either way the manifest is unreadable
    fail("cannot parse %s as TOML: %s" % (manifest_path, e))

# Dependency tables a git pin may live in. continuum keeps its airc pins under
# [workspace.dependencies]; members inherit from there, so scanning it (plus the per-target
# and dev/build variants) is what makes the ratchet see every declared pin exactly once — an
# inheriting entry (`foo.workspace = true`) carries no git URL and contributes nothing.
dep_tables = []
for key in ("dependencies", "dev-dependencies", "build-dependencies", "workspace.dependencies"):
    v = man.get(key) if not key.startswith("workspace") else man.get("workspace", {}).get("dependencies")
    if isinstance(v, dict):
        dep_tables.append(("[%s]" % key, v))
targ = man.get("target")
if isinstance(targ, dict):
    for tname, tv in targ.items():
        if not isinstance(tv, dict):
            continue
        for key in ("dependencies", "dev-dependencies", "build-dependencies"):
            v = tv.get(key)
            if isinstance(v, dict):
                dep_tables.append(("[target.%s.%s]" % (tname, key), v))

pins = []  # (table, name, url, rev-lowercased)
for tname, table in dep_tables:
    for name, spec in table.items():
        if isinstance(spec, dict) and "git" in spec:
            url = spec["git"]
            if norm(url) != CN:
                if name.startswith("airc-"):
                    fail("%s %s resolves from %r, not the airc repository (%r). A dependency named airc-* must resolve from airc — re-pin it to canary tip or remove the fork pointer; this ratchet refuses to measure what it cannot see." % (tname, name, url, canonical))
                continue  # an unrelated git dependency: not an airc pin
            rev = spec.get("rev")
            if not isinstance(rev, str) or len(rev.strip()) < 7:
                fail("%s %s is a git pin without rev = \"<sha>\" — branch/tag pinning is not what the single-rev contract allows (all pins resolve from one rev)." % (tname, name))
            pins.append((tname, name, url, rev.strip().lower()))
        elif isinstance(spec, str) and name.startswith("airc-"):
            fail("%s %s = \"%s\" is a registry-sourced dependency with an airc-* name — the single-rev-from-airc-canary contract does not allow it (a published crate would shadow the git pin)." % (tname, name, spec))

if not pins:
    fail("no git-pinned airc crates found in %s — this ratchet is out of sync with the manifest, and a gate that silently passes when its subject disappears is worse than no gate (36e8fdd6 class). If the airc deps moved tables or became path deps, update this script." % manifest_path)

revs = sorted({p[3] for p in pins})
if len(revs) > 1:
    fail("mixed pins: %d distinct airc revs across %d dependencies (%s). All airc-* crates must resolve from ONE rev; bump or fix them together." % (len(revs), len(pins), " ".join(revs)))

pin = revs[0]

# ---- Cargo.lock cross-check: the resolution agrees with the declaration -------------------
try:
    with open(lock_path, "rb") as f:
        lock = tomllib.load(f)
except FileNotFoundError:
    fail("Cargo.lock not found at %s — the ratchet verifies that the pins RESOLVED from airc (AIRC_PIN_LOCK override?); a missing lock is a failure to report, never a pass." % lock_path)
except Exception as e:
    fail("cannot parse %s as TOML: %s" % (lock_path, e))

pkgs = {}
for p in lock.get("package", []):
    if isinstance(p, dict) and "name" in p:
        pkgs[p["name"]] = p

for tname, name, url, rev in pins:
    pkg = pkgs.get(name)
    if pkg is None:
        fail("Cargo.lock has no [[package]] entry for %s (declared in %s) — the lock does not reflect the manifest; it is stale or hand-edited." % (name, tname))
    src = pkg.get("source")
    m = re.match(r"^git\+(.+)$", src if isinstance(src, str) else "")
    if not m:
        fail("Cargo.lock source for %s is %r, not a git+<airc-url>?rev=<sha> line — the pin did not resolve from airc." % (name, src))
    lurl, _, query = m.group(1).partition("?")
    if norm(lurl) != CN:
        fail("Cargo.lock resolved %s from %r, not the airc repository (%r) — even at a matching SHA that is a different codebase; re-resolve against canary." % (name, lurl, canonical))
    q = {}
    for kv in query.split("&"):
        if "=" in kv:
            k, v = kv.split("=", 1)
            q[k] = v
    qrev = q.get("rev", "").split("#", 1)[0].lower()  # cargo writes git+...?rev=<full>#<abbrev> in lock sources
    if qrev != rev:
        fail("Cargo.lock disagrees with Cargo.toml on %s: lock source carries rev=%r but the manifest pins %r — refresh the lock (cargo update) or fix the pin; a declaration and a resolution that differ is exactly what the old text-matching ratchet could not see." % (name, qrev or "(none)", rev))

print("PIN=" + pin)
PYEOF
)" || { rc=$?; msg="$(head -1 "$TMP/parse.err" 2>/dev/null || true)"; [ -n "$msg" ] || msg="pin parser failed with exit $rc and no message"; if [ "$rc" = "3" ]; then die 3 "$msg"; else die 2 "$msg"; fi; }

case "$PARSE_OUT" in
  PIN=?*) ;;
  *) die 2 "pin parser returned no rev (last line: ${PARSE_OUT:-<empty>}) — treat as a contract violation, not a pass." ;;
esac
PIN="${PARSE_OUT#PIN=}"

# ---- 2. fetch the canary tip (stage 1 of the git work: depth 1) ---------------------------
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

echo "✅ airc pin fresh: pinned ${PIN} sits ${AGE_DAYS}d behind $AIRC_BRANCH tip $(printf '%.7s' "$TIP") (ceiling ${MAX_AGE_DAYS}d; p50=1d p75=5d p90=10d measured)."
echo "airc-pin-freshness: pin=$PIN tip=$TIP age_days=$AGE_DAYS max_days=$MAX_AGE_DAYS verdict=fresh"
