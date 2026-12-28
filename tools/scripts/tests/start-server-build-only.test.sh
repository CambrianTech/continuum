#!/usr/bin/env bash
# Regression: warm deploy must not reap a live core, engine, or AIRC daemon.
# Exercise the actual launcher in a scratch repo; no native builds or services.
#
# Also (card 9174fc83): A DEPLOY COMPILES THE LIBRARY ONCE. The launcher builds
# every bin of the crate on ONE cargo command line with ONE feature set. Four
# per-bin `cargo build` lines cost the IntelMac four "Compiling continuum-core"
# per deploy (18m16s + 5m41s + 5m14s + 7m46s = 37 min; 25 min on the M5) with the
# core dark for all of it under the stop-first path. The checks below pin it from
# both sides: the script text carries exactly one literal invocation, and the
# trace of a run shows one cargo line naming all four bins.
set -euo pipefail
# Linux owns the complete shared behavior contract. Windows CI additionally
# exercises only its native path/receipt/media adapter with this same fixture.
case "${1:-all}" in
  all) platforms=(MINGW64_NT-10.0 Linux Darwin); adapter_only=0 ;;
  --windows-adapter)
    case "$(uname -s)" in MINGW*|MSYS*) ;; *) echo 'Windows adapter proof requires native Git Bash' >&2; exit 2 ;; esac
    command -v cygpath >/dev/null || { echo 'Windows adapter proof requires native cygpath' >&2; exit 2; }
    platforms=(MINGW64_NT-10.0); adapter_only=1 ;;
  *) echo 'Usage: start-server-build-only.test.sh [--windows-adapter]' >&2; exit 2 ;;
esac
script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
scratch_root="$(cd "${TMPDIR:-/tmp}" && pwd -P)"
scratch="$(mktemp -d "$scratch_root/continuum-warm-build.XXXXXX")"
scratch="$(cd "$scratch" && pwd -P)"
case "$scratch" in "$scratch_root"/continuum-warm-build.*) ;; *) echo "Unsafe scratch path" >&2; exit 1 ;; esac
fixture_home="$scratch/home"
trap 'status=$?; if [ "$status" != 0 ]; then cat "$scratch/output" "$scratch/trace" >&2; fi; rm -rf "$scratch"' EXIT
mkdir -p "$scratch/repo/tools/scripts/lib" "$scratch/repo/tools/scripts/shared" "$scratch/repo/core/continuum-core/src" "$scratch/home/.cargo/bin"
cp "$script_dir/../start-server.sh" "$scratch/repo/tools/scripts/start-server.sh"
cp "$script_dir/../lib/payload-paths.sh" "$scratch/repo/tools/scripts/lib/payload-paths.sh"
cp "$script_dir/../lib/cuda-targets.sh" "$scratch/repo/tools/scripts/lib/cuda-targets.sh"
cp "$script_dir/../lib/core-features.sh" "$scratch/repo/tools/scripts/lib/core-features.sh"
# Media preparation belongs to warm build; startup must still be deferred.
printf 'echo MEDIA_PREPARE >> "$FIXTURE_TRACE"\n' > "$scratch/repo/tools/scripts/install-livekit.sh"
printf '# staged media helper\n' > "$scratch/repo/tools/scripts/start-livekit-windows.ps1"
# Toolchain setup is orthogonal to lifecycle; isolate it from the host machine.
printf ':\n' > "$scratch/repo/tools/scripts/lib/windows-build-env.sh"
printf 'CARGO_GPU_FEATURES=\n' > "$scratch/repo/tools/scripts/shared/cargo-features.sh"
printf '// fixture source\n' > "$scratch/repo/core/continuum-core/src/lib.rs"
export CARGO_TARGET_DIR="$scratch/build cache 雪"
export CONTINUUM_BUILD_RECEIPT="$scratch/artifact.receipt"
# The real Windows CLI passes a native path in this environment variable.
if command -v cygpath >/dev/null 2>&1; then
  CONTINUUM_BUILD_RECEIPT="$(cygpath -am "$CONTINUUM_BUILD_RECEIPT")"
fi
export FIXTURE_TRACE="$scratch/trace" CONTINUUM_BUILD_ONLY=1
export CONTINUUM_SKIP_SELF_BUILD=1 CONTINUUM_TRACK_BRANCH=canary
unset CONTINUUM_DEBUG CONTINUUM_RELEASE BASH_ENV
cat > "$fixture_home/.cargo/bin/cargo" <<'SH'
#!/usr/bin/env bash
set -eu
printf 'cargo %s\n' "$*" >> "$FIXTURE_TRACE"
# One command line names every bin (`--bin a --bin b …`), like real cargo.
bins=()
while [ $# -gt 0 ]; do
  if [ "$1" = --bin ]; then bins+=("$2"); shift; fi
  shift
done
[ "${#bins[@]}" -gt 0 ] || { echo 'fixture: cargo build without --bin' >&2; exit 2; }
for bin in "${bins[@]}"; do
  if [ "$bin" = continuum-core-server ] && [ "${FAIL_CORE_BUILD:-0}" = 1 ]; then
    echo 'fixture: mapped output Access is denied (os error 5)' >&2
    exit 37
  fi
  if [ "$bin" = livekit-bridge ] && [ "${FAIL_BRIDGE_BUILD:-0}" = 1 ]; then
    echo 'fixture: the bridge does not link' >&2
    exit 38
  fi
done
mkdir -p "$CARGO_TARGET_DIR/release"
for bin in "${bins[@]}"; do
  if [ "$bin" = continuum-core-server ] && [ "${FIXTURE_PLATFORM:-}" = MINGW64_NT-10.0 ]; then bin="$bin.exe"; fi
  printf '#!/usr/bin/env bash\necho LAUNCHED >> "$FIXTURE_TRACE"\nexit 99\n' > "$CARGO_TARGET_DIR/release/$bin"
  chmod +x "$CARGO_TARGET_DIR/release/$bin"
done
SH
chmod +x "$fixture_home/.cargo/bin/cargo"
# Even a suppressed command failure must leave evidence. Never call real tools.
cat > "$scratch/forbidden" <<'SH'
#!/usr/bin/env bash
echo "FORBIDDEN $0 $*" >> "$FIXTURE_TRACE"
exit 99
SH
chmod +x "$scratch/forbidden"
# livekit-server is only looked for (`command -v`) by a build-only pass, never run.
for tool in taskkill tasklist pkill pgrep airc llama-server curl powershell.exe livekit-server; do
  cp "$scratch/forbidden" "$fixture_home/.cargo/bin/$tool"
done
cp "$scratch/forbidden" "$scratch/repo/tools/scripts/track-canary.sh"
# The engine install is the one sibling a warm build RUNS, on macOS and Linux only
# (card 7c5f139d): it is stamp-gated and installs atomically beside a live lane, so
# a deploy moves the engine with the pin. It is recorded, not forbidden, and its
# failure must never fail the deploy.
cat > "$scratch/repo/tools/scripts/install-llama-server.sh" <<'SH'
#!/usr/bin/env bash
echo "ENGINE $*" >> "$FIXTURE_TRACE"
[ "${FAIL_ENGINE_BUILD:-0}" = 1 ] && exit 3
exit 0
SH
chmod +x "$scratch/repo/tools/scripts/install-llama-server.sh"
# Builtin kill cannot be shadowed with a PATH entry.
kill() { echo "FORBIDDEN kill $*" >> "$FIXTURE_TRACE"; return 99; }
export -f kill
# Linux CI simulates Windows control flow; Windows CI uses real native conversion.
if ! command -v cygpath >/dev/null 2>&1; then
  printf '#!/usr/bin/env bash\nprintf "%%s\\n" "$2"\n' > "$fixture_home/.cargo/bin/cygpath"
  chmod +x "$fixture_home/.cargo/bin/cygpath"
fi
for platform in "${platforms[@]}"; do
  printf '#!/usr/bin/env bash\necho %s\n' "$platform" > "$fixture_home/.cargo/bin/uname"
  chmod +x "$fixture_home/.cargo/bin/uname"
  for failure in 0 1; do
    : > "$FIXTURE_TRACE"
    : > "$CONTINUUM_BUILD_RECEIPT"
    status=0
    HOME="$fixture_home" FIXTURE_PLATFORM="$platform" FAIL_CORE_BUILD="$failure" bash "$scratch/repo/tools/scripts/start-server.sh" > "$scratch/output" 2>&1 || status=$?
    if grep -Eq 'FORBIDDEN|LAUNCHED' "$FIXTURE_TRACE"; then
      cat "$FIXTURE_TRACE" >&2; exit 1
    fi
    grep -q -- '--bin continuum-core-server' "$FIXTURE_TRACE"
    # The engine rides a SUCCESSFUL warm build on macOS/Linux, once; never on
    # Windows (a DLL copy beside a live lane fails there, #4382), and never after
    # a failed core build, which exits before it.
    engine_lines="$(grep -c '^ENGINE' "$FIXTURE_TRACE" || true)"
    if [ "$failure" = 0 ] && [ "$platform" != MINGW64_NT-10.0 ]; then
      [ "$engine_lines" = 1 ]
    else
      [ "$engine_lines" = 0 ]
    fi
    if [ "$failure" = 0 ]; then
      [ "$status" = 0 ]
      if [ "$platform" = MINGW64_NT-10.0 ]; then
        grep -q '^MEDIA_PREPARE$' "$FIXTURE_TRACE"
        grep -q -- '--bin livekit-bridge --release' "$FIXTURE_TRACE"
        cmp "$scratch/repo/tools/scripts/start-livekit-windows.ps1" "$CARGO_TARGET_DIR/release/start-livekit-windows.ps1"
      fi
      # The handoff stages the bridge from beside the core artifact and never runs the
      # launcher again, so a build-only pass leaves this build's bridge there (card 24875ab7).
      if [ "$platform" != MINGW64_NT-10.0 ]; then
        [ -x "$CARGO_TARGET_DIR/release/livekit-bridge" ]
      fi
      grep -q 'build-only pass complete' "$scratch/output"
      artifact="$CARGO_TARGET_DIR/release/continuum-core-server"
      if [ "$platform" = MINGW64_NT-10.0 ]; then
        artifact="$artifact.exe"
        if command -v cygpath >/dev/null 2>&1; then artifact="$(cygpath -am "$artifact")"; fi
      fi
      [ "$(cat "$CONTINUUM_BUILD_RECEIPT")" = "$artifact" ]
    else
      [ "$status" != 0 ]
      grep -q 'mapped output Access is denied' "$scratch/output"
      grep -q 'leaving the running core untouched' "$scratch/output"
      [ ! -s "$CONTINUUM_BUILD_RECEIPT" ]
      if grep -q 'build-only pass complete' "$scratch/output"; then exit 1; fi
    fi
    # One library compile: the FIRST cargo line names the core and both sidecars
    # together (the self-build is skipped here, so the CLI is off it), and no
    # later line builds the core again on the successful path. The failing path
    # is allowed exactly one more: the core-alone diagnosis. An empty cache
    # must never restore a CLI excluded from this build.
    if grep -Eq -- '--bin continuum( |$)' "$FIXTURE_TRACE"; then
      echo "FAIL: skipped CLI rebuilt during cache recovery" >&2
      exit 1
    fi
    core_lines="$(grep -c -- '--bin continuum-core-server' "$FIXTURE_TRACE" || true)"
    head -1 "$FIXTURE_TRACE" | grep -q -- '--bin continuum-core-server --bin continuum-mcp --bin forge-custodian --release$'
    if [ "$failure" = 0 ]; then [ "$core_lines" = 1 ]; else [ "$core_lines" = 2 ]; fi
    echo "PASS $platform build-only (core build failure=$failure)"
  done
done

# The native Windows adapter has no Unix engine sidecar or generic feature
# policy to repeat. The EXIT trap still owns the single scratch teardown.
if [ "$adapter_only" = 1 ]; then exit 0; fi

# A failed engine build leaves the deploy green: the core still ships, the lanes
# keep the engine they run, and the warm pass says so.
printf '#!/usr/bin/env bash\necho Darwin\n' > "$fixture_home/.cargo/bin/uname"
: > "$FIXTURE_TRACE"; : > "$CONTINUUM_BUILD_RECEIPT"
HOME="$fixture_home" FIXTURE_PLATFORM=Darwin FAIL_CORE_BUILD=0 FAIL_ENGINE_BUILD=1 \
  bash "$scratch/repo/tools/scripts/start-server.sh" > "$scratch/output" 2>&1
if grep -Eq 'FORBIDDEN|LAUNCHED' "$FIXTURE_TRACE"; then cat "$FIXTURE_TRACE" >&2; exit 1; fi
grep -q 'engine build failed in the build-only pass' "$scratch/output"
grep -q 'build-only pass complete' "$scratch/output"
[ -s "$CONTINUUM_BUILD_RECEIPT" ]
echo "PASS a failed engine build does not fail the deploy"

# A bridge older than its sources is rebuilt by the build-only pass; when that build fails
# the stale one is removed, so the handoff cannot stage a bridge of another build beside
# the new core, and the core still deploys.
mkdir -p "$scratch/repo/core/livekit-bridge/src"
bridge="$CARGO_TARGET_DIR/release/livekit-bridge"
for bridge_fails in 0 1; do
  printf 'stale\n' > "$bridge"; chmod +x "$bridge"; touch -t 202001010000 "$bridge"
  printf '// newer than the bridge\n' > "$scratch/repo/core/livekit-bridge/src/main.rs"
  : > "$FIXTURE_TRACE"; : > "$CONTINUUM_BUILD_RECEIPT"
  HOME="$fixture_home" FIXTURE_PLATFORM=Darwin FAIL_CORE_BUILD=0 FAIL_BRIDGE_BUILD="$bridge_fails" \
    bash "$scratch/repo/tools/scripts/start-server.sh" > "$scratch/output" 2>&1
  if grep -Eq 'FORBIDDEN|LAUNCHED' "$FIXTURE_TRACE"; then cat "$FIXTURE_TRACE" >&2; exit 1; fi
  grep -q -- '--bin livekit-bridge --release' "$FIXTURE_TRACE"
  grep -q 'build-only pass complete' "$scratch/output"
  if [ "$bridge_fails" = 0 ]; then
    [ -x "$bridge" ]
    if grep -q '^stale$' "$bridge"; then echo 'the stale bridge was not rebuilt' >&2; exit 1; fi
  else
    [ ! -e "$bridge" ]
    grep -q 'livekit-bridge build failed' "$scratch/output"
  fi
done
echo "PASS a stale bridge is rebuilt by the build-only pass, and removed when its build fails"

# ── A deploy compiles the library once (card 9174fc83) ───────────────────────
# Static: the launcher spells `cargo build` against the crate manifest ONCE, inside
# build_core_bins. A second literal is the defect returning — every path (deploy,
# #296 restore, #194 forced rebuild, the GPU-free CLI arm) must call the function.
launcher="$scratch/repo/tools/scripts/start-server.sh"
literal_builds="$(grep -cE '^[^#]*cargo build --manifest-path "\$CORE_MANIFEST"' "$launcher" || true)"
if [ "$literal_builds" != 1 ]; then
  echo "start-server.sh has $literal_builds literal 'cargo build --manifest-path \"\$CORE_MANIFEST\"' lines; the law is ONE (build_core_bins)" >&2
  exit 1
fi
grep -qF 'build_core_bins "$CONTINUUM_FEATURES" $core_build_bins' "$launcher"
echo "PASS static: one literal cargo build for the crate's bins"

# Behavioural: with the CLI's self-build allowed and a feature set that links no GPU
# runtime, ALL FOUR bins ride one cargo line with the core's feature set.
printf '#!/usr/bin/env bash\necho Linux\n' > "$fixture_home/.cargo/bin/uname"
: > "$FIXTURE_TRACE"; : > "$CONTINUUM_BUILD_RECEIPT"
HOME="$fixture_home" FIXTURE_PLATFORM=Linux FAIL_CORE_BUILD=0 CONTINUUM_SKIP_SELF_BUILD= \
  bash "$launcher" > "$scratch/output" 2>&1
if grep -Eq 'FORBIDDEN|LAUNCHED' "$FIXTURE_TRACE"; then cat "$FIXTURE_TRACE" >&2; exit 1; fi
[ "$(grep '^cargo build ' "$FIXTURE_TRACE" | grep -vc -- '--bin livekit-bridge')" = 1 ]
grep -q -- '--bin continuum-core-server --bin continuum-mcp --bin forge-custodian --bin continuum --release$' "$FIXTURE_TRACE"
grep -q 'the library compiles once' "$scratch/output"
# No profile in config.env: headless, and the build says so rather than guessing.
grep -q 'node profile: headless' "$scratch/output"
echo "PASS one cargo invocation names all four bins with one feature set"

# The one sanctioned exception, pinned to its smallest shape: a set that links a GPU
# runtime (cuda) gives the socket-client CLI its own GPU-free set — a SECOND line, the
# only one, carrying `--bin continuum` alone; the other three still share one line.
printf 'CARGO_GPU_FEATURES="--features cuda,load-dynamic-ort"\n' > "$scratch/repo/tools/scripts/shared/cargo-features.sh"
printf '#!/usr/bin/env bash\necho 8.6\n' > "$fixture_home/.cargo/bin/nvidia-smi"
printf '#!/usr/bin/env bash\necho compute_86\n' > "$fixture_home/.cargo/bin/nvcc"
chmod +x "$fixture_home/.cargo/bin/nvidia-smi" "$fixture_home/.cargo/bin/nvcc"
unset CUDA_PATH CUDA_COMPUTE_CAP
: > "$FIXTURE_TRACE"; : > "$CONTINUUM_BUILD_RECEIPT"
HOME="$fixture_home" FIXTURE_PLATFORM=Linux FAIL_CORE_BUILD=0 CONTINUUM_SKIP_SELF_BUILD= \
  bash "$launcher" > "$scratch/output" 2>&1
if grep -Eq 'FORBIDDEN|LAUNCHED' "$FIXTURE_TRACE"; then cat "$FIXTURE_TRACE" >&2; exit 1; fi
[ "$(grep '^cargo build ' "$FIXTURE_TRACE" | grep -vc -- '--bin livekit-bridge')" = 2 ]
grep -q -- '--bin continuum-core-server --bin continuum-mcp --bin forge-custodian --release --features cuda,load-dynamic-ort$' "$FIXTURE_TRACE"
grep -q -- '--bin continuum --release$' "$FIXTURE_TRACE"
echo "PASS a GPU-runtime box separates only the CLI, on exactly one extra line"

# ── The node profile (core-features.sh): calls and 3D avatars come from config.env ──
# what this catches: `default = []` silently turning calls/avatars off on a node that hosts
# them, and a misspelled profile building a node without what it asked for.
mkdir -p "$fixture_home/.continuum"
printf "CONTINUUM_NODE_FEATURES='avatar-3d, livekit-webrtc'\n" > "$fixture_home/.continuum/config.env"
: > "$FIXTURE_TRACE"; : > "$CONTINUUM_BUILD_RECEIPT"
HOME="$fixture_home" FIXTURE_PLATFORM=Linux FAIL_CORE_BUILD=0 CONTINUUM_SKIP_SELF_BUILD= \
  CONTINUUM_NODE_FEATURES=stale-parent-value bash "$launcher" > "$scratch/output" 2>&1
if grep -Eq 'FORBIDDEN|LAUNCHED' "$FIXTURE_TRACE"; then cat "$FIXTURE_TRACE" >&2; exit 1; fi
grep -q -- '--bin continuum-core-server --bin continuum-mcp --bin forge-custodian --release --features cuda,load-dynamic-ort,livekit-webrtc,avatar-3d$' "$FIXTURE_TRACE"
grep -q -- '--bin continuum --release$' "$FIXTURE_TRACE"
grep -q 'node profile: livekit-webrtc,avatar-3d' "$scratch/output"
echo "PASS the node profile adds calls and avatars to the core, in canonical order, never to the GPU-free CLI"

printf 'CONTINUUM_NODE_FEATURES=livekit-webrtc,avatars\n' > "$fixture_home/.continuum/config.env"
: > "$FIXTURE_TRACE"; : > "$CONTINUUM_BUILD_RECEIPT"
status=0
HOME="$fixture_home" FIXTURE_PLATFORM=Linux FAIL_CORE_BUILD=0 CONTINUUM_SKIP_SELF_BUILD= \
  bash "$launcher" > "$scratch/output" 2>&1 || status=$?
[ "$status" != 0 ]
if grep -q '^cargo build ' "$FIXTURE_TRACE"; then cat "$FIXTURE_TRACE" >&2; exit 1; fi
grep -q 'names `avatars`' "$scratch/output"
rm -f "$fixture_home/.continuum/config.env"
echo "PASS an unrecognized node profile refuses the build, naming the word"

# ── A Mac's avatar frame converter is the metal backend's (core-features.sh) ──
# what this catches: a Mac build with avatars and calls but no `metal`. The Metal converter
# is gated on that feature (continuum-live, live/video/mod.rs), so such a build would publish
# through an IOSurface bridge nothing fills; the profile refuses it and names the feature.
(
  . "$script_dir/../lib/core-features.sh"
  export CONTINUUM_NODE_FEATURES=livekit-webrtc,avatar-3d
  select_core_features "Darwin arm64" 2>/dev/null
  [ "$CONTINUUM_FEATURES" = "--features metal,accelerate,livekit-webrtc,avatar-3d" ]
  status=0
  select_core_features "Darwin x86_64" 2> "$scratch/refused" || status=$?
  [ "$status" != 0 ]
  grep -q 'avatar-3d' "$scratch/refused"
  export CONTINUUM_NODE_FEATURES=livekit-webrtc
  select_core_features "Darwin x86_64" 2>/dev/null
  [ "$CONTINUUM_FEATURES" = "--features llama/mac-cpu-only,livekit-webrtc" ]
)
echo "PASS a Mac with avatars and calls builds with metal, and one without metal is refused by name"
