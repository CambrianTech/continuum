#!/usr/bin/env bash
# Wrap a cargo build (--no-run, --message-format=json) so its compiler errors are
# VISIBLE when the build is red (card 760d8496).
#
# The defect this kills: `cargo test ... --message-format=json > stream.jsonl` sends every
# compiler-message record — errors included — into a file nobody prints or uploads, so a red
# job's whole receipt is cargo's summary line ("could not compile X due to 9 previous errors")
# with no indication of WHAT failed. Measured live on PR #4251 (2026-09-20): the author had to
# read the errors off a different job that happened to run plain cargo check.
#
# Contract:
#   1. The child's exit status stays authoritative — this wrapper never retries or re-builds.
#   2. Cargo's stdout (the JSON stream) goes ONLY to the named file; its stderr (progress,
#      "Compiling ...") passes through to the console untouched, so a live job still shows it
#      is working and no non-JSON text ever pollutes the artifact.
#   3. On non-zero exit, every error-level compiler-message record in the stream is rendered
#      (.message.rendered when present, .message.message otherwise) BEFORE failing, so
#      `due to N previous errors` is followed by the actual diagnostics in the log.
#   4. The raw stream stays on disk for the job's artifact upload — a reader can always get
#      the full compiler output even when the rendering above is truncated.
#
# Usage: ci-cargo-build.sh <stream.jsonl> -- cargo test ... [--message-format=json]
set -u
# pipefail ratchet (scripts/ratchets/check-pipefail.sh): this script pipes in its no-jq
# fallback branch; without pipefail a failed grep could report as success through head.
set -o pipefail

stream="${1:?usage: ci-cargo-build.sh <stream.jsonl> -- cargo ...}"
shift
[ "${1:-}" = "--" ] || { echo "ci-cargo-build.sh: expected '--' after the stream path" >&2; exit 2; }
shift

# stdout (JSON) APPENDED to the file, stderr (progress) untouched. No tee/process substitution:
# those race the renderer below against an async writer still flushing the tail.
# Append, not truncate: callers may wrap several cargo invocations into ONE stream
# (rust-warm-cache.yml accumulates every crate's build into warm.jsonl).
"$@" >> "$stream"
status=$?

if [ "$status" -ne 0 ]; then
    echo "::group::cargo build failures rendered from $stream (exit $status)"
    if command -v jq >/dev/null 2>&1; then
        # Errors in stream order. `rendered` is what the developer sees locally; fall back
        # to the bare message when a record lacks it, and to a marker when neither exists.
        # -R + fromjson? : a partially-flushed or corrupt line (normal on a live file)
        # must not abort the whole rendering — skip it and keep every valid record.
        jq -Rr 'fromjson? | select(.reason == "compiler-message" and .message.level == "error")
               | (.message.rendered // .message.message // "compiler error (no rendered text)")' \
            "$stream" 2>/dev/null \
            || echo "(could not parse $stream — inspect the uploaded artifact)"
    else
        # No jq on this runner: surface raw error records rather than failing silently.
        # Ugly but honest — the point is that SOMETHING reaches the log.
        grep '"level":"error"' "$stream" 2>/dev/null | head -50 \
            || echo "(no jq and no parsable errors found in $stream)"
    fi
    echo "::endgroup::"
fi

exit "$status"