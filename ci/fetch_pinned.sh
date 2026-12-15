#!/usr/bin/env bash
# Fetch the files a list names into a directory, each held to its SHA-256.
#
# usage: bash ci/fetch_pinned.sh <list> <dir>
#
# The list: one file a line, `<sha256>  <file name>  <url>`; `#` starts a
# comment. A file already in <dir> with the hash listed is kept (a cache); any
# other is downloaded. A file whose hash isn't the one listed is not left in
# <dir>, and the exit is 1, saying both hashes: the file changed where it is
# served, or the list is wrong. Nothing is used unverified.
set -euo pipefail

LIST="${1:?usage: fetch_pinned.sh <list> <dir>}"
DIR="${2:?usage: fetch_pinned.sh <list> <dir>}"
mkdir -p "$DIR"

sha() { sha256sum "$1" | cut -d' ' -f1; }

n=0
while read -r want name url extra; do
  [[ -z "$want" || "$want" == \#* ]] && continue
  if [[ -z "${url:-}" || -n "${extra:-}" || "$name" == */* || "$name" == .* ]]; then
    echo "$LIST: not \`<sha256>  <file name>  <url>\`: $want $name ${url:-} ${extra:-}" >&2
    exit 2
  fi
  n=$((n + 1))
  if [[ -f "$DIR/$name" && "$(sha "$DIR/$name")" == "$want" ]]; then
    echo "kept     $name"
    continue
  fi
  rm -f "$DIR/$name" "$DIR/$name.part"
  curl -fsSL --connect-timeout 20 --retry 5 --retry-delay 15 -o "$DIR/$name.part" "$url"
  got="$(sha "$DIR/$name.part")"
  if [[ "$got" != "$want" ]]; then
    rm -f "$DIR/$name.part"
    echo "$name: SHA-256 is not the one listed in $LIST" >&2
    echo "  listed: $want" >&2
    echo "  served: $got  ($url)" >&2
    exit 1
  fi
  mv "$DIR/$name.part" "$DIR/$name"
  echo "fetched  $name"
done < "$LIST"
[[ "$n" -gt 0 ]] || { echo "$LIST: names no file" >&2; exit 2; }
