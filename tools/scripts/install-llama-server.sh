#!/usr/bin/env bash
# install-llama-server.sh — build the inference engine WE OWN.
#
# continuum's serving daemon launches `llama-server` (llama.cpp's OpenAI-/v1
# gateway). That binary is OURS now, not a borrowed one: a third-party
# llama-server would make our inference hostage to a tool we do not ship. This script builds llama-server from the llama.cpp
# submodule we already vendor and build for the in-process FFI lib
# (core/vendor/llama.cpp — our fork, github.com/CambrianTech/llama.cpp), into a
# continuum-owned path. ONE llama.cpp source of truth for both the lib and the
# server; no external dependency.
#
# Idempotent: if the installed binary's stamp matches the tracked gitlink + the
# detected backend, it's a no-op. Pass --force to rebuild regardless.
#
# Backend is detected the same way core/llama/build.rs gates the FFI build:
#   macOS arm64 → Metal · Linux + nvcc → CUDA · otherwise → CPU.
set -euo pipefail

FORCE=0
[ "${1:-}" = "--force" ] && FORCE=1

# ── paths ────────────────────────────────────────────────────────────
# Repo root is two up from tools/scripts/.
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
SUBMODULE="$REPO_ROOT/core/vendor/llama.cpp"

CONTINUUM_HOME="${CONTINUUM_HOME:-$HOME/.continuum}"
source "$SCRIPT_DIR/lib/payload-paths.sh"
PAYLOAD_ROOT="$(managed_payload_root "$CONTINUUM_HOME")" || exit 1
INSTALL_DIR="$PAYLOAD_ROOT/bin"
INSTALL_BIN="$INSTALL_DIR/llama-server"
STAMP_FILE="$INSTALL_DIR/.llama-server.stamp"
# One shared build cache; source ownership is checked before configuring it.
BUILD_DIR="${CONTINUUM_STORAGE_PATH:-$PAYLOAD_ROOT}/cache/llama-server-build"

# ── toolchain ────────────────────────────────────────────────────────
# cmake on PATH, else the manifest install location — a user who provisioned via
# install-manifest has cmake at ~/.continuum/tools/cmake/bin but may not have added it to
# PATH (Windows especially). Discover it rather than falsely failing. (CONTINUUM_HOME is
# already resolved above.)
if ! command -v cmake >/dev/null 2>&1; then
  for c in "$PAYLOAD_ROOT/tools/cmake/bin/cmake" "$PAYLOAD_ROOT/tools/cmake/bin/cmake.exe"; do
    if [ -x "$c" ]; then PATH="$(dirname "$c"):$PATH"; export PATH; break; fi
  done
fi
if ! command -v cmake >/dev/null 2>&1; then
  echo "✗ FATAL: cmake not found — required to build llama-server from source." >&2
  echo "  macOS: brew install cmake · Debian/Ubuntu: apt-get install cmake · Windows: install-manifest 'cmake' module" >&2
  exit 1
fi

# ── engine pin resolution ────────────────────────────────────────────
# The superproject names the required engine, even when the submodule checkout drifted.
# Resolved FIRST so every refusal below can carry its sha (card e2944d68).
ENGINE_PIN="$(git -C "$REPO_ROOT" rev-parse HEAD:core/vendor/llama.cpp)" || exit 1
if [[ ! "$ENGINE_PIN" =~ ^[0-9a-f]{40}$ ]]; then
  echo "FATAL: cannot resolve the tracked llama.cpp gitlink" >&2
  exit 1
fi
SUBMODULE_HEAD="$(git -C "$REPO_ROOT" rev-parse --short "$ENGINE_PIN")" || exit 1

# ── submodule presence ───────────────────────────────────────────────
# A fresh clone may not have the submodule checked out yet. Init it from our
# fork rather than failing — this is the public-user path.
if [ ! -f "$SUBMODULE/tools/server/CMakeLists.txt" ]; then
  echo "→ llama.cpp submodule not populated; initializing core/vendor/llama.cpp …" >&2
  git -C "$REPO_ROOT" submodule update --init core/vendor/llama.cpp >&2 \
    || echo "⚠ init did not complete (no local objects and the remote may not serve this sha by name); the guard below says what stands where" >&2
fi
if [ ! -f "$SUBMODULE/tools/server/CMakeLists.txt" ]; then
  echo "✗ FATAL: llama.cpp submodule missing at $SUBMODULE even after init — expected checkout of $ENGINE_PIN (recorded pin: core/vendor/LLAMA_CPP_PIN)." >&2
  echo "  If another checkout on this machine holds it, copy by reference:" >&2
  echo "    git -C \"$REPO_ROOT\" submodule update --init --reference <that-checkout>/core/vendor/llama.cpp core/vendor/llama.cpp" >&2
  exit 1
fi

# ── backend detection (mirrors core/llama/build.rs) ──────────────────
OS="$(uname -s)"
ARCH="$(uname -m)"
BACKEND="cpu"
EXE=""          # binary suffix — ".exe" on Windows, load-bearing for every path below
WIN_CUDA=0      # Windows+CUDA needs a distinct build path (MSVC env + Ninja)
declare -a BACKEND_DEFS=()
if [ "$OS" = "Darwin" ] && [ "$ARCH" = "arm64" ]; then
  BACKEND="metal"
  BACKEND_DEFS=(-DGGML_METAL=ON -DGGML_METAL_EMBED_LIBRARY=ON)
elif [ "$OS" = "Darwin" ]; then
  # INTEL MAC: Metal must be turned OFF **explicitly**. Not setting it is not the same
  # as setting it off — llama.cpp's ggml/CMakeLists.txt does
  #     if (APPLE) set(GGML_METAL_DEFAULT ON)
  # and APPLE is true for every macOS, Intel included. So the arm64 branch above reads
  # as "Metal only on Apple Silicon" while an Intel Mac silently inherited a METAL BUILD
  # from upstream's default.
  #
  # Measured 2026-09-05 (card cd8f0bc7): on this dual-GPU Intel Mac — UHD 630 + Radeon
  # Pro 560X — that binary HANGS inside Metal init and never returns. `--version` prints
  # nothing, the process sits in uninterruptible wait, and SIGKILL does not reap it.
  # DYLD_PRINT_LIBRARIES showed every llama dylib loading fine and then stopping dead on
  # libggml-metal → AppleIntelKBLGraphicsMTLDriver → AMDMTLBronzeDriver. It cost this
  # node fifty minutes of downtime, an entire evening of zero hosted citizens, and five
  # falsified hypotheses before anyone looked at what the process actually LOADS.
  #
  # The Rust side already knew: this tier builds with `--features llama/mac-cpu-only`.
  # Only the llama install was guessing, and it guessed by omission.
  BACKEND="cpu"
  BACKEND_DEFS=(-DGGML_METAL=OFF -DGGML_BLAS=ON -DGGML_BLAS_VENDOR=Apple)
elif [ "$OS" = "Linux" ] && command -v nvcc >/dev/null 2>&1; then
  BACKEND="cuda"
  BACKEND_DEFS=(-DGGML_CUDA=ON)
else
  case "$OS" in
    MINGW*|MSYS*|CYGWIN*)
      EXE=".exe"
      if command -v nvcc >/dev/null 2>&1 || [ -x "$PAYLOAD_ROOT/cuda-toolkit/bin/nvcc.exe" ] || [ -x "$PAYLOAD_ROOT/cuda-toolkit/Library/bin/nvcc.exe" ]; then
        BACKEND="cuda"; WIN_CUDA=1
        # arch=native → build for THIS machine's GPU (portable; NOT a hardcoded sm_120).
        BACKEND_DEFS=(-DGGML_CUDA=ON -DCMAKE_CUDA_ARCHITECTURES=native)
      fi
      # non-NVIDIA Windows falls through to the CPU build (llama.cpp CPU works on Win).
      ;;
  esac
fi
if [[ "$BACKEND" == cuda ]]; then
  if ! command -v nvcc >/dev/null 2>&1 && [[ -x "$PAYLOAD_ROOT/cuda-toolkit/bin/nvcc.exe" || -x "$PAYLOAD_ROOT/cuda-toolkit/Library/bin/nvcc.exe" ]]; then
    export CUDA_PATH="$PAYLOAD_ROOT/cuda-toolkit"
  fi
  source "$SCRIPT_DIR/lib/cuda-targets.sh"
  configure_cuda_targets || exit 1
  BACKEND_DEFS=(-DGGML_CUDA=ON "-DCMAKE_CUDA_ARCHITECTURES=$CMAKE_CUDA_ARCHITECTURES")
fi
# Windows binaries carry .exe — apply the suffix to the installed path now, before the
# idempotency check and every downstream use.
INSTALL_BIN="${INSTALL_BIN}${EXE}"

# RECORD THE PLACEMENT DECISION WHERE THE CORE READS IT. The core's main lanes read
# CONTINUUM_SERVING_PLACEMENT from ~/.continuum/config.env (#3740): "cpu" pins every lane
# to the CPU and the backend receipt accepts a GPU-less server BY PLAN; anything else is
# the GPU and the receipt refuses a server that loads no GPU backend. The decision is
# made HERE, once, next to the build that implements it — an Intel Mac (Metal OFF, #3729)
# is the case: BigMama's review of #3740 — "a fix that needs a human to edit a file is
# not a fix"; IntelMac had written the key by hand an hour earlier and could not see it.
# Replace-or-append so re-running install is idempotent and other keys survive.
config_env_upsert() {
  local key="$1" value="$2" file="$HOME/.continuum/config.env"
  mkdir -p "$HOME/.continuum"
  touch "$file"
  if grep -qE "^[[:space:]]*${key}[[:space:]]*=" "$file"; then
    local tmp; tmp="$(mktemp)"
    sed -E "s|^[[:space:]]*${key}[[:space:]]*=.*|${key}=${value}|" "$file" > "$tmp" && mv "$tmp" "$file"
  else
    printf '%s=%s\n' "$key" "$value" >> "$file"
  fi
}
if [ "$BACKEND" = "cpu" ]; then
  config_env_upsert CONTINUUM_SERVING_PLACEMENT cpu
  echo "serving placement: cpu (backend=$BACKEND) — recorded in ~/.continuum/config.env" >&2
else
  config_env_upsert CONTINUUM_SERVING_PLACEMENT gpu
  echo "serving placement: gpu (backend=$BACKEND) — recorded in ~/.continuum/config.env" >&2
fi

STAMP_WANT="$SUBMODULE_HEAD:$BACKEND"
if [[ "$BACKEND" == cuda ]]; then STAMP_WANT+=":$CMAKE_CUDA_ARCHITECTURES"; fi

# ── engine slot (card 7a6a033a; the core half is #4491) ──────────────
# A deploy builds the engine into the IDLE slot the core names
# (`<home>/bin/engine-{a,b,c}`, the one no live lane runs and `current` does not name) and
# then PROMOTES it. Nothing a running lane executes is ever replaced: on POSIX that only
# worked because a live process keeps its unlinked inode, and on Windows it cannot work at
# all. The core resolves `current` at every launch, and #4464's convergence relaunches the
# lanes onto it. Windows keeps its PowerShell slot path here (`continuum install`'s engine
# arm), which moves to the same verbs in its own half.
#
# VERSION SKEW: the first deploy carrying the verbs is run by the OLD deployed CLI, which does
# not know them. Then this deploy installs the pre-slot way, says so, and the next deploy
# (run by the new CLI) uses the slots.
SLOT=""
CLI="${CONTINUUM_CLI:-$(command -v continuum || true)}"
engine_cli() { CONTINUUM_HOME="$CONTINUUM_HOME" "$CLI" engine "$@"; }
promote_slot() {
  local result=0
  engine_cli promote "$SLOT" "$STAMP_WANT" >&2 || result=$?
  if [ "$result" -eq 4 ]; then
    echo "Engine attempt deferred; verified current engine preserved." >&2
    local kept
    kept="$(tr -d '[:space:]' < "$INSTALL_DIR/current")"
    case "$kept" in engine-a|engine-b|engine-c) ;; *) exit 1 ;; esac
    printf '%s\n' "$INSTALL_DIR/$kept/llama-server"
    exit 0
  fi
  if [ "$result" -ne 0 ]; then
    echo "✗ FATAL: the engine in $SLOT verified but was not promoted; the lanes keep the engine they have." >&2
    exit 1
  fi
}
case "$(uname -s)" in
  Darwin|Linux)
    if [ -z "$CLI" ] || ! "$CLI" --help 2>&1 | grep -q "continuum engine idle-slot"; then
      echo "→ the deployed CLI has no engine slots yet: installing to $INSTALL_DIR this once; the next deploy uses the slots" >&2
    else
      current_slot="$(tr -d '[:space:]' < "$INSTALL_DIR/current" 2>/dev/null || true)"
      case "$current_slot" in engine-a|engine-b|engine-c) ;; *) current_slot="" ;; esac
      if [ "$FORCE" -eq 0 ] && [ -n "$current_slot" ] && [ -x "$INSTALL_DIR/$current_slot/llama-server" ] \
         && [ "$(cat "$INSTALL_DIR/$current_slot/.llama-server.stamp" 2>/dev/null)" = "$STAMP_WANT" ]; then
        echo "✓ llama-server already current in $current_slot ($STAMP_WANT)" >&2
        echo "$INSTALL_DIR/$current_slot/llama-server"
        exit 0
      fi
      # A slot that ALREADY holds this pin is promoted as is, before any build (card 6d5bacab):
      # a build whose promotion never happened. Promotion overwrites nothing, so it needs no
      # proof the slot is idle; with every slot populated and a lane that predates engine
      # records, idle-slot would skip every deploy and that engine would never be used.
      if [ "$FORCE" -eq 0 ]; then
        for built in engine-a engine-b engine-c; do
          [ "$built" = "$current_slot" ] && continue
          if [ -x "$INSTALL_DIR/$built/llama-server" ] \
             && [ "$(cat "$INSTALL_DIR/$built/.llama-server.stamp" 2>/dev/null)" = "$STAMP_WANT" ]; then
            SLOT="$built"
            echo "→ engine slot: $built already holds $STAMP_WANT, promoting it without a build" >&2
            promote_slot
            echo "$INSTALL_DIR/$built/llama-server"
            exit 0
          fi
        done
      fi
      set +e
      slot_dir="$(engine_cli idle-slot)"
      rc=$?
      set -e
      if [ "$rc" -eq 3 ]; then
        echo "⚠ every engine slot is current or run by a live lane: the engine build is skipped this deploy; the lanes keep their engine" >&2
        exit 0
      elif [ "$rc" -ne 0 ] || [ -z "$slot_dir" ]; then
        echo "✗ FATAL: \`continuum engine idle-slot\` failed (exit $rc); no slot can be proven idle, so nothing is built." >&2
        exit 1
      fi
      SLOT="$(basename "$slot_dir")"
      LEGACY_BIN="$INSTALL_BIN"
      LEGACY_STAMP="$STAMP_FILE"
      INSTALL_DIR="$slot_dir"
      INSTALL_BIN="$INSTALL_DIR/llama-server"
      STAMP_FILE="$INSTALL_DIR/.llama-server.stamp"
      mkdir -p "$INSTALL_DIR"
      echo "→ engine slot: building into $SLOT (current: ${current_slot:-none})" >&2
      # A slot that already holds this pin (built, then its promote failed) is promoted as is.
      if [ "$FORCE" -eq 0 ] && [ -x "$INSTALL_BIN" ] && [ "$(cat "$STAMP_FILE" 2>/dev/null)" = "$STAMP_WANT" ]; then
        promote_slot
        echo "$INSTALL_BIN"
        exit 0
      fi
      # MIGRATION without a rebuild: the pre-slot engine already verified at this pin is copied
      # into the slot (same atomic copy + re-sign as a fresh build) and promoted. A rebuild would
      # cost hours on a CPU-served node for a binary that is already here.
      if [ "$FORCE" -eq 0 ] && [ -z "$current_slot" ] && [ -x "$LEGACY_BIN" ] \
         && [ "$(cat "$LEGACY_STAMP" 2>/dev/null)" = "$STAMP_WANT" ]; then
        rm -f "$INSTALL_BIN" "$STAMP_FILE"
        cp "$LEGACY_BIN" "$INSTALL_BIN.tmp.$$"
        if [ "$(uname -s)" = "Darwin" ]; then
          codesign -s - --force "$INSTALL_BIN.tmp.$$" 2>/dev/null \
            || echo "⚠ codesign ad-hoc re-sign failed — the version check below is the gate" >&2
        fi
        mv -f "$INSTALL_BIN.tmp.$$" "$INSTALL_BIN"
        chmod +x "$INSTALL_BIN"
        "$INSTALL_BIN" --version >/dev/null 2>&1 || {
          echo "✗ FATAL: the copied pre-slot engine does not run from $SLOT; not promoted." >&2
          exit 1
        }
        echo "$STAMP_WANT" > "$STAMP_FILE"
        echo "→ migrated the pre-slot engine ($STAMP_WANT) into $SLOT, no rebuild" >&2
        promote_slot
        echo "$INSTALL_BIN"
        exit 0
      fi
    fi
    ;;
esac

# ── idempotency ──────────────────────────────────────────────────────
if [ "$FORCE" -eq 0 ] && [ -x "$INSTALL_BIN" ] && [ -f "$STAMP_FILE" ] \
   && [ "$(cat "$STAMP_FILE" 2>/dev/null)" = "$STAMP_WANT" ]; then
  echo "✓ llama-server already current at $INSTALL_BIN ($STAMP_WANT)" >&2
  echo "$INSTALL_BIN"
  exit 0
fi

# ── build ────────────────────────────────────────────────────────────
# Reusing a verified slot at the pin needs no source checkout mutation. A new build,
# however, must never stamp another commit (or dirty tracked source) as that pin — and it
# may not compile a fork checkout that disagrees with EITHER record of the decision:
# core/vendor/LLAMA_CPP_PIN is THE DECISION (source-hygiene's vendor_pin test enforces
# file == gitlink on merged trees), HEAD:core/vendor/llama.cpp is what this tree stamps,
# and the checkout is what would actually be compiled. 2026-12-27 M5: a worktree whose
# submodule read "not initialized" deployed only after hand-moving the fork; skipping that
# step built the previous fork under a new pin and reported success (card e2944d68).
PIN_FILE="$REPO_ROOT/core/vendor/LLAMA_CPP_PIN"
if [ ! -f "$PIN_FILE" ]; then
  echo "✗ FATAL: core/vendor/LLAMA_CPP_PIN is missing from this tree — the pin decision file every canary commit carries; refusing to build without it (gitlink says $ENGINE_PIN)" >&2
  exit 1
fi
PIN_RECORDED="$(tr -d '[:space:]' < "$PIN_FILE")" || { echo "✗ FATAL: cannot read $PIN_FILE" >&2; exit 1; }
if [ "$PIN_RECORDED" != "$ENGINE_PIN" ]; then
  echo "✗ FATAL: core/vendor/LLAMA_CPP_PIN records $PIN_RECORDED but this tip's gitlink is $ENGINE_PIN — the tree disagrees with its own pin decision; fix both in one commit before building" >&2
  exit 1
fi
if [ ! -e "$SUBMODULE/.git" ]; then
  echo "✗ FATAL: core/vendor/llama.cpp is not initialized in this tree (no checkout at all; expected $ENGINE_PIN, recorded pin $PIN_RECORDED)" >&2
  echo "  align it from any checkout on this machine that holds it:" >&2
  echo "    git -C \"$REPO_ROOT\" submodule update --init [--reference <that-checkout>/core/vendor/llama.cpp] core/vendor/llama.cpp" >&2
  exit 1
fi
ACTUAL_ENGINE_HEAD="$(git -C "$SUBMODULE" rev-parse HEAD)" || exit 1
ENGINE_SOURCE_STATUS="$(git -C "$SUBMODULE" status --porcelain --untracked-files=no)" || exit 1
if [ "$ACTUAL_ENGINE_HEAD" != "$ENGINE_PIN" ] || \
   [ -n "$ENGINE_SOURCE_STATUS" ]; then
  echo "FATAL: llama.cpp source differs from tracked pin $ENGINE_PIN (checkout is at ${ACTUAL_ENGINE_HEAD:-<none>}; recorded pin $PIN_RECORDED); preserve local work and align the submodule before building" >&2
  exit 1
fi
echo "→ building llama-server ($BACKEND, llama.cpp@$SUBMODULE_HEAD) from $SUBMODULE" >&2
mkdir -p "$BUILD_DIR" "$INSTALL_DIR"

# Server-only build. LLAMA_CURL=OFF: we serve local GGUF paths (-m), never fetch
# models by URL, so the libcurl dependency is dead weight + a portability snag.
declare -a CMAKE_ARGS=(
  -DCMAKE_BUILD_TYPE=Release
  # Backends are LINKED IN STATICALLY. They must NOT be dynamically loadable.
  #
  # History, because this flipped twice in one day and the second flip is the
  # one that serves. #3749 set BUILD_SHARED_LIBS+GGML_BACKEND_DL+CPU_ALL_VARIANTS
  # to fix `Available devices: (none)`: the loader dlopened each ggml-*.dll and
  # found no `ggml_backend_init`, which ggml-backend-impl.h:241 only exports under
  # `#ifdef GGML_BACKEND_DL`. That DID fix device ENUMERATION — and left the
  # SERVER dark. Measured on BigMama 2026-09-05, same binary, seconds apart:
  #   llama-server --list-devices        -> CUDA0: NVIDIA GeForce RTX 5090 (32606 MiB)
  #   llama-server -m MODEL -ngl 999     -> warning: no usable GPU found
  # The serving lane came up on CPU with 15.8 GB in host RAM and 500 MiB of a
  # 32 GB card in use, while serving/status reported ready:true lanes:3. In DL
  # mode the server's startup asks `llama_supports_gpu_offload()` before the
  # backends have been dlopened; --list-devices loads them first. Setting
  # GGML_BACKEND_PATH did not help.
  #
  # Static linking removes the failure mode rather than timing around it: with no
  # dlopen there is no unexported symbol, no load order, and no silent
  # partial registry — a backend either compiled in or it did not.
  # GGML_CPU_ALL_VARIANTS goes with it (it exists to pick a CPU variant at
  # runtime, which is a DL-mode concern) and GGML_NATIVE returns to its default
  # ON, which is what we want: we compile per machine from source, so tuning for
  # the host CPU is free and costs no portability.
  -DBUILD_SHARED_LIBS=OFF
  -DLLAMA_BUILD_SERVER=ON
  -DLLAMA_BUILD_TOOLS=ON
  -DLLAMA_BUILD_COMMON=ON
  -DLLAMA_BUILD_TESTS=OFF
  -DLLAMA_BUILD_EXAMPLES=OFF
  -DLLAMA_CURL=OFF
  # No TLS in the engine: it listens on localhost and loads local GGUF paths, so
  # cpp-httplib needs no OpenSSL (LLAMA_OPENSSL defaults ON and finds whatever is installed).
  -DLLAMA_OPENSSL=OFF
  "${BACKEND_DEFS[@]}"
)

# Parallelism: nproc (Linux) / sysctl (macOS), default 4.
# A warm build beside a CPU-served lane is given one job (card 682a5abf); that budget
# arrives as CARGO_BUILD_JOBS and holds for the engine build too.
JOBS="${CARGO_BUILD_JOBS:-$( (command -v nproc >/dev/null 2>&1 && nproc) || sysctl -n hw.ncpu 2>/dev/null || echo 4)}"

# A reboot may build from a different worktree. Keep incremental metadata only
# when it belongs to this source; the native installer uses the same guard.
cmake "-DSOURCE_DIR=$SUBMODULE" "-DBUILD_DIR=$BUILD_DIR" \
  -P "$SCRIPT_DIR/lib/prepare-llama-build.cmake" >&2

if [ "$WIN_CUDA" -eq 1 ]; then
  # Windows + CUDA is its own build path. Two hard requirements the Unix path lacks:
  #   1. The MSVC toolchain env (cl.exe as nvcc's host compiler + INCLUDE/LIB). We run
  #      cmake INSIDE a VS2022 developer shell via `cmd /c call vcvars64` so bash never
  #      has to import Windows-style PATH/INCLUDE/LIB (which would corrupt its own PATH).
  #   2. The Ninja generator. The Visual Studio generator mangles nvcc's `-ccbin` when the
  #      host-compiler path contains spaces (`-ccbin=C:Program Files...`), so we use Ninja
  #      and let nvcc auto-find cl.exe from the dev-shell PATH (never pass a spaced
  #      CMAKE_CUDA_HOST_COMPILER — that reintroduces the mangling).
  # VS2022 (14.4x) is selected EXPLICITLY: nvcc 12.x rejects the newer 14.5x/VS18 toolset,
  # and a machine may have both installed.
  vswhere="/c/Program Files (x86)/Microsoft Visual Studio/Installer/vswhere.exe"
  [ -x "$vswhere" ] || { echo "✗ FATAL: vswhere not found — install VS2022 BuildTools (install-manifest 'msvc' module)." >&2; exit 1; }
  vs_path="$("$vswhere" -version "[17.0,18.0)" -products '*' \
              -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 \
              -property installationPath 2>/dev/null | head -1)"
  [ -n "$vs_path" ] || { echo "✗ FATAL: VS2022 (14.4x) with the C++ x64 toolset not found — nvcc needs it, not VS18/14.5x." >&2; exit 1; }
  vcvars="$vs_path\\VC\\Auxiliary\\Build\\vcvars64.bat"
  # Ninja + nvcc: on PATH, else the manifest install locations (a manifest-provisioned box
  # has these under ~/.continuum but may not export them on PATH).
  ninja_exe="$(command -v ninja 2>/dev/null || echo "$PAYLOAD_ROOT/tools/ninja/ninja.exe")"
  [ -x "$ninja_exe" ] || { echo "✗ FATAL: ninja not found (install-manifest toolchain)." >&2; exit 1; }
  nvcc_exe="$(command -v nvcc 2>/dev/null || true)"
  [ -x "$nvcc_exe" ] || nvcc_exe="$PAYLOAD_ROOT/cuda-toolkit/bin/nvcc.exe"
  [ -x "$nvcc_exe" ] || nvcc_exe="$PAYLOAD_ROOT/cuda-toolkit/Library/bin/nvcc.exe"
  [ -x "$nvcc_exe" ] || { echo "✗ FATAL: nvcc not found (install-manifest 'cuda' module)." >&2; exit 1; }
  cmake_exe="$(command -v cmake)"
  # Windows-native paths for the cmd context.
  win_sub="$(cygpath -w "$SUBMODULE")"
  win_build="$(cygpath -w "$BUILD_DIR")"
  win_ninja="$(cygpath -w "$ninja_exe")"
  win_nvcc="$(cygpath -w "$nvcc_exe")"
  win_cmake="$(cygpath -w "$cmake_exe")"
  # CMAKE_CUDA_COMPILER is passed EXPLICITLY (not left to PATH discovery) — nvcc may not be
  # on PATH, and its path locates the whole CUDA toolkit for cmake (cublas at link time).
  # We emit the configure+build into a .bat and run THAT, rather than an inline
  # `cmd /c "call vcvars && cmake …"`: the vcvars/cmake paths contain spaces AND parens, and
  # escaping nested quotes through bash→cmd corrupts them ('vcvars64.bat' is not recognized).
  # A .bat carries native Windows quoting cleanly, and `call ... && …` in one script keeps
  # the vcvars env live across configure and build. CMAKE_ARGS are plain -DKEY=VALUE.
  build_bat="$BUILD_DIR/_win_build.bat"
  {
    echo "@echo off"
    echo "call \"$vcvars\" >nul || exit /b 1"
    echo "\"$win_cmake\" -S \"$win_sub\" -B \"$win_build\" -G Ninja -DCMAKE_MAKE_PROGRAM=\"$win_ninja\" -DCMAKE_CUDA_COMPILER=\"$win_nvcc\" ${CMAKE_ARGS[*]} || exit /b 1"
    echo "\"$win_cmake\" --build \"$win_build\" --target llama-server llama-quantize --config Release -j $JOBS || exit /b 1"
  } > "$build_bat"
  cmd //c "$(cygpath -w "$build_bat")" >&2
else
  cmake -S "$SUBMODULE" -B "$BUILD_DIR" "${CMAKE_ARGS[@]}" >&2
  # BOTH targets. llama-quantize is not optional tooling: it carries our fork's
  # `--resident-only` + tier-manifest emit (fork #40), which is the ONLY way to
  # produce the resident tier a MoE pages around. Building only llama-server
  # vendored the capability in and never shipped the tool that exposes it — so
  # the forge custodian had nothing to call and MoE tiering silently had no
  # engine (glass-boxed 2026-08-05). Same built-≠-shipped class as #296.
  cmake --build "$BUILD_DIR" --target llama-server llama-quantize --config Release -j"$JOBS" >&2
fi

BUILT_BIN="$BUILD_DIR/bin/llama-server${EXE}"
if [ ! -x "$BUILT_BIN" ]; then
  echo "✗ FATAL: build finished but $BUILT_BIN is missing." >&2
  exit 1
fi

# Verify the quantize tool the SAME way, and fail just as loud. A soft warning
# here would recreate exactly the gap this change closes: for three days the
# fork carried `--resident-only` while the build emitted no tool to invoke it,
# and nothing said so — the forge custodian would have failed at RUN time, on a
# 91GB job, instead of at BUILD time in one second. If a platform genuinely
# cannot build this target we want to learn it now, explicitly, not discover it
# from a mysteriously empty tier manifest weeks later.
BUILT_QUANTIZE="$BUILD_DIR/bin/llama-quantize${EXE}"
if [ ! -x "$BUILT_QUANTIZE" ]; then
  echo "✗ FATAL: build finished but $BUILT_QUANTIZE is missing." >&2
  echo "  llama-quantize carries our fork's --resident-only + tier manifest (fork #40)." >&2
  echo "  Without it the forge custodian cannot produce a MoE resident tier." >&2
  exit 1
fi

# ── install + stamp ──────────────────────────────────────────────────
# ATOMIC replace (rm + temp + mv), never `cp -f` over the destination in place:
# macOS caches code signatures by inode, so overwriting an existing (or
# previously-executed) Mach-O yields Killed:9 on the next exec — which made the
# verify loop below false-FATAL a perfectly healthy build and delete it (live
# 2026-08-01; the "flaky verify" note below was this class, not memory
# pressure). Ad-hoc re-sign on macOS so the copied binary carries a valid
# signature of its own. Same discipline as start-server.sh's CLI install copy.
rm -f "$INSTALL_BIN"
cp "$BUILT_BIN" "$INSTALL_BIN.tmp.$$"
if [ "$(uname -s)" = "Darwin" ]; then
  codesign -s - --force "$INSTALL_BIN.tmp.$$" 2>/dev/null \
    || echo "⚠ codesign ad-hoc re-sign failed — proceeding (verify below is the gate)" >&2
fi
mv -f "$INSTALL_BIN.tmp.$$" "$INSTALL_BIN"
chmod +x "$INSTALL_BIN"

# Windows is a SHARED build: llama-server.exe is a thin launcher that loads its
# ggml*.dll / llama*.dll siblings from its own directory. Ship them alongside the exe or
# it can't start. (The CUDA RUNTIME dlls — cublas etc. — are NOT copied here; they come
# from the manifest runtime_path on PATH at serve time, one owner for that concern.)
if [ -n "$EXE" ]; then
  # The exe above is copied atomically and verified FATAL. These DLLs are the
  # artifacts it CANNOT RUN WITHOUT, and they used to be copied with
  # `2>/dev/null || true` — the loud failure guarded, the silent one not. That is
  # inverted: a missing exe fails at once, a STALE or unreplaced DLL produces a
  # server that starts and has no backend. On Windows the copy fails routinely,
  # because a running llama-server holds these open. Measured 2026-09-05: a
  # month-old ggml-cuda.dll survived every reinstall this way while the install
  # reported success, and the node hosted nobody. Fail loud instead.
  for _dll in "$BUILD_DIR/bin/"*.dll; do
    [ -e "$_dll" ] || continue
    cp -f "$_dll" "$INSTALL_DIR/" || {
      echo "✗ FATAL: could not install $(basename "$_dll") into $INSTALL_DIR." >&2
      echo "  On Windows this usually means a running llama-server holds it open." >&2
      echo "  Stop the core and its engine (\`continuum stop --engine\`) and rerun; do NOT ship a partial set." >&2
      exit 1
    }
  done

  # The CUDA backend links cudart/cublas, which live in the toolkit rather than
  # beside the server. Windows searches the LOADING MODULE'S directory, so without
  # these ggml-cuda.dll fails to load at all — the empty-reason
  # "load_backend: failed to load ...ggml-cuda.dll" that hid a 5090 for weeks.
  if [ "$BACKEND" = "cuda" ]; then
    _cuda_bin="$(dirname "$nvcc_exe")"
    for _rt in cudart64_*.dll cublas64_*.dll cublasLt64_*.dll; do
      for _src in "$_cuda_bin"/$_rt; do
        [ -e "$_src" ] && cp -f "$_src" "$INSTALL_DIR/" 2>/dev/null || true
      done
    done
  fi
fi

# The verify below runs the binary standalone. On Windows+CUDA it dynamically loads the
# CUDA runtime (ggml-cuda.dll → cublas), which lives outside INSTALL_DIR — put the manifest
# CUDA runtime dirs on PATH just for the verify (same glob the runtime_path module uses,
# so this stays in step with it rather than hardcoding a version).
if [ "$WIN_CUDA" -eq 1 ]; then
  for d in "$CONTINUUM_HOME"/cuda-*/bin "$CONTINUUM_HOME"/cuda-*/Library/bin; do
    [ -d "$d" ] && PATH="$d:$PATH"
  done
  export PATH
fi

# Verify the installed binary runs BEFORE stamping it (2026-07-26, M5+BigMama
# two-box dogfood). The old order (stamp THEN verify) had two failure modes:
#   1. STAMP-BEFORE-VERIFY (BigMama): a genuinely-broken build still got its
#      stamp written, so the next run saw stamp==SUBMODULE_HEAD, decided it was
#      "already current", skipped the rebuild, and served the broken binary
#      forever. The stamp must be the LAST step, written only after proof.
#   2. FLAKY VERIFY (M5): a fresh Mach-O's first exec can transiently SIGKILL
#      (Killed:9) under concurrent build+serve memory/Metal pressure even though
#      the binary is perfectly healthy — a single --version check then false-
#      FATALs a good install. Retry once before declaring failure.
# On genuine failure, remove the binary so it can't masquerade as installed.
verify_ok=0
for _attempt in 1 2; do
  if "$INSTALL_BIN" --version >/dev/null 2>&1; then verify_ok=1; break; fi
  sleep 1
done
if [ "$verify_ok" -ne 1 ]; then
  rm -f "$INSTALL_BIN"
  echo "✗ FATAL: built llama-server does not run (--version failed after retry)." >&2
  exit 1
fi
# ── POSTCONDITION: ASK THE BINARY WHAT IT CAN ACTUALLY DO ────────────
# Everything above verifies that FILES EXIST. None of it verifies the engine
# WORKS, and that gap is what cost this project a GPU node for weeks: the build
# succeeded, the files were all present, the install said ✓, and llama-server
# reported `Available devices: (none)` on a host with an RTX 5090 because the
# ggml backends could not be loaded. A precondition cannot catch that; only
# running the thing can. One command, one second.
#
# We only REFUSE when the build selected a GPU backend and the engine reports no
# GPU — the case where the two disagree. A cpu backend reporting no GPU device is
# correct and must stay silent (an Intel Mac deliberately builds CPU-only, #3729).
if [ "$BACKEND" != "cpu" ]; then
  _devices="$("$INSTALL_BIN" --list-devices 2>&1 || true)"
  # STRUCTURAL, NOT AN ALLOWLIST. The first version matched
  # `(CUDA|Metal|Vulkan|ROCm|SYCL)[0-9]*:` — an enumeration of prefixes I happened
  # to know, tested against a Metal line I WROTE MYSELF. M5 pasted the real one:
  #
  #     MTL0: Apple M5 Pro (53084 MiB, 53083 MiB free)
  #
  # `MTL0`, not `Metal0`. That allowlist would have FATAL'd every install on every
  # Apple-silicon host — refusing a working machine, which is strictly worse than
  # the bug this check exists to catch. An allowlist of device prefixes is a
  # promise to know every backend llama.cpp will ever name, and we do not.
  #
  # So match the SHAPE of a device row — any indented `<id>: <text>` — and EXCLUDE
  # the rows that are not a GPU. A DENYLIST of CPU markers, not an allowlist of GPU
  # ones, because the two fail in opposite directions:
  #
  #   allowlist of GPU prefixes -> an unknown GPU is REFUSED   (breaks a working host)
  #   denylist of CPU markers   -> an unknown GPU is ACCEPTED  (fails safe)
  #
  # The excluded rows, all from real output pasted by the fleet 2026-09-05:
  #   "(none)"                              — the engine's no-backend marker
  #   "BLAS: Accelerate (0 MiB, 0 MiB free)" — IntelMac's CPU-only build
  #   "CPU: ..."                             — the plain CPU device
  # Without the BLAS/CPU exclusions a purely structural match would ACCEPT a
  # GPU-backend build whose engine offers only a CPU device — which is precisely
  # the bug this postcondition exists to catch, so the structural version alone
  # would have been a green light for the original failure.
  if ! printf '%s' "$_devices" \
       | grep -viE '^[[:space:]]*(\(none\)|(BLAS|CPU)[0-9]*:)' \
       | grep -qE '^[[:space:]]+[^[:space:]:]+:[[:space:]]+[^[:space:]]'; then
    echo "✗ FATAL: built for '$BACKEND' but the installed server reports no $BACKEND device." >&2
    echo "  This install would serve every citizen on the CPU while a GPU sits idle," >&2
    echo "  and the serving receipt would refuse the lane outright. Its own words:" >&2
    printf '%s\n' "$_devices" | sed 's/^/      /' >&2
    echo "  NOT stamping — a broken engine must not be blessed as current." >&2
    exit 1
  fi
  echo "→ engine reports: $(printf '%s' "$_devices" \
    | grep -vE '^[[:space:]]*\(none\)[[:space:]]*$' \
    | grep -E '^[[:space:]]+[^[:space:]:]+:[[:space:]]+[^[:space:]]' \
    | head -1 | sed 's/^[[:space:]]*//')" >&2

  # SECOND GATE — probe the SERVING code path, not just enumeration.
  #
  # The first gate above asks `--list-devices`, and on 2026-09-05 that gate PASSED
  # on a host whose serving lane was running entirely on CPU. Same binary, seconds
  # apart: --list-devices printed CUDA0 while `-m MODEL --n-gpu-layers 999` printed
  # "no usable GPU found". A postcondition that exercises a different code path
  # than the product does is not a postcondition; it is a second opinion from
  # someone who was not there.
  #
  # llama.cpp prints that warning during argument handling, BEFORE it opens the
  # model, so a deliberately absent path reaches the verdict without needing a
  # multi-GB GGUF at install time. We ignore the model-load errors that follow.
  _offload="$("$INSTALL_BIN" -m /nonexistent/postcondition-probe.gguf                 --n-gpu-layers 999 2>&1 || true)"
  if printf '%s' "$_offload" | grep -qF 'no usable GPU found'; then
    echo "✗ FATAL: built for '$BACKEND' and the device list looks right, but the" >&2
    echo "  SERVER path reports 'no usable GPU found' — offload would be silently" >&2
    echo "  ignored and this node would serve its citizens on the CPU while" >&2
    echo "  reporting itself ready. This is the #3749 dynamic-backend regression." >&2
    echo "  NOT stamping — an engine that enumerates a GPU it cannot use is worse" >&2
    echo "  than one that admits it has none." >&2
    exit 1
  fi
  echo "→ engine offloads on the serving path (no 'no usable GPU' warning)" >&2
fi

echo "$STAMP_WANT" > "$STAMP_FILE"   # stamp LAST — only a verified-good binary is blessed
# A slot build becomes the engine only now: verified, stamped, then promoted (the core
# re-checks binary and stamp before it flips `current`).
[ -n "$SLOT" ] && promote_slot

echo "✓ llama-server installed: $INSTALL_BIN ($STAMP_WANT)" >&2
echo "$INSTALL_BIN"
