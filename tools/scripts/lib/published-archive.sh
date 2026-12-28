#!/usr/bin/env bash
# A directory CI built, kept as an immutable release asset named by everything that decides its bytes. The repo's Actions
# cache sits at its 10 GB limit and evicts within hours (card 2a805524); a release asset stays until the prune job drains it.
#
# The completion contract: `<name>.ready` is uploaded LAST and names the archive by its sha256; a reader trusts nothing
# else. Any failure to restore (no release, no marker yet, a partial download, a checksum mismatch, a release pruned
# mid-download) is a MISS, said and never a failed job (Astra on #4974).
#
# GH_REPO names the repository for every call, whatever directory the caller stands in: `gh` otherwise asks the checkout it
# is run from, and a save run beside its output has none (Codex on #6723).
#
# Paths are relative names from inside a directory throughout: GNU tar (Git for Windows) reads `D:\...` as host:path (canary
# run 38223974097), and its sha256sum prefixes a line with a backslash when the path holds one (run 38238808902).

# published_archive_restore <tag> <name> <directory>: 0 restored, 1 a miss. The directory is whole or absent.
published_archive_restore() {
  local tag="$1" name="$2" into="$3" from want archive got
  : "${GH_REPO:?names the repository the archive is published in}"
  miss() { echo "$name not restored: $1"; return 1; }
  from="$(mktemp -d)"
  gh release download "$tag" -D "$from" -p "$name.ready" || { miss "no complete publication for $tag"; return 1; }
  read -r want archive < "$from/$name.ready" || { miss "unreadable marker"; return 1; }
  gh release download "$tag" -D "$from" -p "$archive" || { miss "archive $archive unavailable"; return 1; }
  got="$(cd "$from" && sha256sum "$archive" | cut -d' ' -f1)"
  [ "$got" = "$want" ] || { miss "checksum mismatch on $archive"; return 1; }
  mkdir -p "$into"
  (cd "$into" && tar -xzf - < "$from/$archive") || { rm -rf "$into"; miss "archive did not unpack"; return 1; }
  rm -rf "$from"
  echo "restored $archive from $tag"
}

# published_archive_save <tag> <name> <directory> <notes>: the archive under its own sha256, then the marker naming it, so a
# concurrent publisher's marker always names a complete archive. Whatever is published under the tag is replaced: this is
# called only when it did not restore.
published_archive_save() {
  local tag="$1" name="$2" of="$3" notes="$4" out sum archive
  : "${GH_REPO:?names the repository the archive is published in}"
  out="$(mktemp -d)"
  (cd "$of" && tar -czf - .) > "$out/whole.tar.gz"
  sum="$(cd "$out" && sha256sum whole.tar.gz | cut -d' ' -f1)"
  archive="$name-${sum:0:16}.tar.gz"
  mv "$out/whole.tar.gz" "$out/$archive"
  printf '%s %s\n' "$sum" "$archive" > "$out/$name.ready"
  gh release view "$tag" >/dev/null 2>&1 \
    || gh release create "$tag" --prerelease --target "$BUILD_SHA" --title "$tag" --notes "$notes" \
    || gh release view "$tag" >/dev/null
  gh release upload "$tag" --clobber "$out/$archive"
  gh release upload "$tag" --clobber "$out/$name.ready"
  rm -rf "$out"
}
