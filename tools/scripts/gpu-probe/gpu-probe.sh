#!/usr/bin/env bash
# gpu-probe.sh: which GPUs on this Mac can run compute at all, measured, one process per device.
#
#   tools/scripts/gpu-probe/gpu-probe.sh                    probe every GPU as the machine is set
#   tools/scripts/gpu-probe/gpu-probe.sh --force-discrete   force the discrete GPU on (sudo pmset
#                                                           gpuswitch 1), probe, restore the setting
#
# Prints one JSON line per device: verdict ok | hang | error, the step a hang stopped in, and the
# SIMD width the kernel saw (llama.cpp's Metal kernels assume 32). Measured on the IntelMac
# (2026-12-02, macOS 15.7.7): Intel UHD 630 ok, width 32; AMD Radeon Pro 560X hangs in
# makeCommandQueue with gpuswitch 2 (automatic), the process left in uninterruptible wait.
# A hung probe cannot be killed; it is left behind and named, and clears at the next reboot.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
[ "$(uname -s)" = Darwin ] || { echo "gpu-probe: Metal probe, macOS only" >&2; exit 2; }

force_discrete=0
[ "${1:-}" = "--force-discrete" ] && force_discrete=1

bin="${TMPDIR:-/tmp}/continuum-gpu-probe"
if [ ! -x "$bin" ] || [ "$here/probe.swift" -nt "$bin" ]; then
  swiftc -O "$here/probe.swift" -o "$bin"
fi

restore=""
if [ "$force_discrete" = 1 ]; then
  previous="$(pmset -g | awk '/gpuswitch/ {print $2}')"
  sudo pmset -a gpuswitch 1
  restore="$previous"
  trap 'sudo pmset -a gpuswitch "$restore"' EXIT
fi
gpuswitch="$(pmset -g | awk '/gpuswitch/ {print $2}')"

# event-exempt: a GPU's queue, buffer and one 64-thread dispatch complete in milliseconds when the
# driver answers (UHD 630, 2026-12-02); the deadline only names a driver that never answers.
deadline_s="${GPU_PROBE_DEADLINE_S:-10}"

"$bin" --list | while IFS= read -r device; do
  index="$(printf '%s' "$device" | sed -E 's/.*"index":([0-9]+).*/\1/')"
  out="$(mktemp)"; err="$(mktemp)"
  "$bin" "$index" >"$out" 2>"$err" &
  pid=$!
  waited=0
  while kill -0 "$pid" 2>/dev/null && [ "$waited" -lt "$deadline_s" ]; do sleep 1; waited=$((waited + 1)); done
  if kill -0 "$pid" 2>/dev/null; then
    stuck="$(tail -1 "$err" | sed 's/^step //')"
    state="$(ps -o stat= -p "$pid" | tr -d ' ')"
    printf '{"gpuswitch":%s,"verdict":"hang","step":"%s","pid":%s,"process_state":"%s","device":%s}\n' \
      "$gpuswitch" "$stuck" "$pid" "$state" "$device"
  else
    wait "$pid" || true
    printf '{"gpuswitch":%s,"result":%s}\n' "$gpuswitch" "$(cat "$out")"
  fi
  rm -f "$out" "$err"
done
