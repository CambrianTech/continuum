#!/usr/bin/env bash
# Regression (card 760d8496): a RED cargo build must render its compile errors.
#
# The live incident: PR #4251's `cargo test -p continuum-core --lib` job ran with
# --message-format=json into lib-artifacts.jsonl, which nobody printed or uploaded, so the
# whole receipt was "could not compile continuum-core (lib test) due to 9 previous errors" —
# the actual diagnostics were unreachable without reading a different job's log.
#
# This test feeds a jsonl stream containing ONE error record through ci-cargo-build.sh's
# failure path and asserts the rendered text reaches stdout (the CI log). It also pins:
#   - the child's exit status stays authoritative,
#   - cargo's stderr passes through untouched (progress is still visible live),
#   - a GREEN build renders nothing extra and exits 0.
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
wrapper="$script_dir/../ci-cargo-build.sh"
[ -x "$wrapper" ] || chmod +x "$wrapper"

scratch="$(mktemp -d "${TMPDIR:-/tmp}/continuum-ci-cargo-build.XXXXXX")"
trap 'rm -rf "$scratch"' EXIT

fail() { echo "FAIL: $*" >&2; exit 1; }

# A fake cargo that emits a realistic JSON stream: one warning, ONE error record with
# rendered text (including a Unicode snippet — the renderer must not choke on it), and a
# build-finished record. Exit status is passed through as argv[1].
fake_cargo="$scratch/fake-cargo.sh"
cat > "$fake_cargo" <<'EOF'
#!/usr/bin/env bash
status="${FAKE_CARGO_STATUS:-7}"
echo "warning: unused variable" # stderr-style noise goes below; this line is stdout JSON-adjacent
printf '%s\n' '{"reason":"compiler-message","message":{"level":"warning","message":"unused"}}'
printf '%s\n' '{"reason":"compiler-message","message":{"level":"error","message":"bad constructor","rendered":"error[E0308]: mismatched types\n  --> src/lib.rs:10:5\n   | \n10 |     let x = oops();  // 日本語 must survive"}}'
printf '%s\n' '{"reason":"build-finished","success":false}'
echo "Compiling continuum-core v0.0.0" >&2   # cargo's progress channel
exit "$status"
EOF
chmod +x "$fake_cargo"

# --- Failure path: the rendered error must reach the log, status must survive. ---
stream="$scratch/red.jsonl"
out="$scratch/red.out" err="$scratch/red.err"
set +e
FAKE_CARGO_STATUS=7 bash "$wrapper" "$stream" -- bash "$fake_cargo" >"$out" 2>"$err"
status=$?
set -e

[ "$status" -eq 7 ] || fail "child exit status must stay authoritative, got $status (expected 7)"
grep -q "error\[E0308\]: mismatched types" "$out" \
    || fail "rendered error text missing from the log:\n$(cat "$out")"
grep -q "日本語 must survive" "$out" \
    || fail "Unicode snippet lost in rendering — the receipt is useless if it mangles source:"\
"\n$(cat "$out")"
grep -q "::group::cargo build failures rendered from" "$out" \
    || fail "failure diagnostics not grouped for CI log readability:\n$(cat "$out")"
# The raw stream must stay on disk for the artifact upload.
[ -s "$stream" ] || fail "raw jsonl stream was not retained for artifact upload"
grep -q '"level":"error"' "$stream" || fail "stream lost the error record"
# Cargo's stderr progress channel must pass through untouched (live visibility).
grep -q "Compiling continuum-core" "$err" \
    || fail "cargo stderr progress was swallowed — live jobs must still show progress:\n$(cat "$err")"

# --- Success path: exit 0, no failure group rendered. ---
stream2="$scratch/green.jsonl"
out2="$scratch/green.out" err2="$scratch/green.err"
set +e
FAKE_CARGO_STATUS=0 bash "$wrapper" "$stream2" -- bash "$fake_cargo" >"$out2" 2>"$err2"
status=$?
set -e

[ "$status" -eq 0 ] || fail "green build must exit 0, got $status"
! grep -q "::group::cargo build failures" "$out2" \
    || fail "green build rendered a failure group:\n$(cat "$out2")"
[ -s "$stream2" ] || fail "green stream was not retained for artifact upload"
# --- Append semantics: rust-warm-cache.yml wraps EVERY crate's build into ONE stream,
# so a second invocation must append, never truncate the first run's records. ---
stream3="$scratch/accum.jsonl"
bash "$wrapper" "$stream3" -- bash -c 'printf "%s\n" "{\"reason\":\"compiler-artifact\",\"target\":{\"name\":\"first\"}}"' >/dev/null 2>&1
FAKE_CARGO_STATUS=0 bash "$wrapper" "$stream3" -- bash "$fake_cargo" >/dev/null 2>&1
grep -q '"name":"first"' "$stream3" \
    || fail "second invocation truncated the first run's records — warm.jsonl accumulation broken"
grep -q 'build-finished' "$stream3" \
    || fail "second invocation did not append its records"

# --- Usage guard: missing '--' is an error, not a silent pass. ---
set +e
bash "$wrapper" "$scratch/usage.jsonl" bash "$fake_cargo" >/dev/null 2>&1
status=$?
set -e
[ "$status" -eq 2 ] || fail "missing '--' must exit 2, got $status"

echo "ok: ci-cargo-build renders compile errors on failure and passes status through (card 760d8496)"