#!/usr/bin/env bash
# Build sazare.dev/docs into a directory, and check it.
#
# usage: bash ci/book.sh <dir to build into> [<dir to keep mdBook in>]
#
# The chapters from the README and the documents beside it (ci/book.py), the
# book from them with mdBook (ci/mdbook.txt: the version, by hash), then every
# link inside the built book held to a page and an id that are there.
set -euo pipefail

OUT="${1:?usage: book.sh <dir to build into> [<dir to keep mdBook in>]}"
TOOLS="${2:-${RUNNER_TEMP:-/tmp}/mdbook}"
cd "$(dirname "$0")/.."

bash ci/fetch_pinned.sh ci/mdbook.txt "$TOOLS"
tar -xzf "$TOOLS/mdbook.tar.gz" -C "$TOOLS" mdbook
python3 -I ci/book.py src book/src
"$TOOLS/mdbook" build book --dest-dir "$(realpath -m "$OUT")"
python3 -I ci/book.py check "$OUT"
