#!/usr/bin/env bash
# Build the Saqima-hosted preview compiler with the Rust-hosted compiler.
set -euo pipefail

cd "$(dirname "$0")/../.."
ROOT="$(pwd)"
SAQ="${SAQ_BIN:-$ROOT/target/debug/saq}"

if [[ ! -x "$SAQ" ]]; then
  echo "missing Rust-hosted saq at $SAQ" >&2
  echo "build it first: cargo build -p saqima-cli" >&2
  exit 1
fi

mkdir -p "$ROOT/preview/bin"
"$SAQ" build "$ROOT/preview/src/main.sqi" --output "$ROOT/preview/bin/previewc"
# The Rust-hosted compiler emits side artifacts next to the executable.
rm -rf "$ROOT/preview/bin/previewc.dSYM"
rm -f "$ROOT/preview/bin/previewc.ll"       "$ROOT/preview/bin/previewc.multishot.c"       "$ROOT/preview/bin/previewc.tasks.c"
echo "previewc: $ROOT/preview/bin/previewc"
echo "usage:   $ROOT/preview/bin/previewc < input.sqi > output.ll"
