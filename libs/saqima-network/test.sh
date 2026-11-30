#!/usr/bin/env bash
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/../.." && pwd)
cd "$ROOT"

SAQ=${SAQ:-./target/release/saq}
LIB=libs/saqima-network
CACHE=$(mktemp -d "${TMPDIR:-/tmp}/saqima-network-cache.XXXXXX")
trap 'rm -rf "$CACHE"' EXIT

"$SAQ" check "$LIB/src/network.sqi"
"$SAQ" lint "$LIB/src/network.sqi"
"$SAQ" test "$LIB/src/network.sqi" --no-cache --jobs 1 --cache-root "$CACHE/test"
"$SAQ" doc "$LIB/src/network.sqi" --html --output "$LIB/docs/api.html"
"$SAQ" build "$LIB/examples/basic" --run --root "$CACHE/build" \
  --output "${TMPDIR:-/tmp}/saqima-network-basic"
