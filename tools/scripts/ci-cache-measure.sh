#!/usr/bin/env bash
# What the two shared caches would weigh saved: packed as the cache action packs them. One owner of the
# packing, so a pull request's base and its change are measured alike (rust-warm-cache.yml) and the canary
# save counts what it then saves. Prints `target=<bytes>` and `native=<bytes>`.
#
# A path that does not exist is left out, as the cache action leaves it out; a failure of tar or zstd is a
# failure here, never a short count.
set -euo pipefail

packed() {
  local present=()
  for path in "$@"; do if [ -e "$path" ]; then present+=("$path"); fi; done
  [ "${#present[@]}" -gt 0 ] || { echo "nothing to cache among: $*" >&2; return 1; }
  tar --posix -cf - -P "${present[@]}" | zstd -T0 --long=30 | wc -c
}

target=$(packed /ci-target ~/.cargo/registry/index ~/.cargo/registry/cache ~/.cargo/git/db)
native=$(packed ~/.cache/native-cc)
echo "target=$target"
echo "native=$native"
