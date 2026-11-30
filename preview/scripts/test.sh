#!/usr/bin/env bash
# Build the Saqima-hosted preview compiler, compile the pass fixtures to LLVM IR,
# verify the IR with clang, and compare behavior with the Rust-hosted compiler.
set -euo pipefail

cd "$(dirname "$0")/../.."
ROOT="$(pwd)"
SAQ="${SAQ_BIN:-$ROOT/target/debug/saq}"
PREVIEW="$ROOT/preview"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

if [[ ! -x "$SAQ" ]]; then
  echo "missing Rust-hosted saq at $SAQ" >&2
  echo "build it first: cargo build -p saqima-cli" >&2
  exit 1
fi

if ! command -v clang >/dev/null 2>&1; then
  echo "clang is required only to verify the generated .ll files" >&2
  exit 1
fi

echo "==> build previewc (written in Saqima)"
"$SAQ" build "$PREVIEW/src/main.sqi" --output "$TMP/previewc" >/dev/null

echo "==> pass fixtures: preview LLVM IR vs Rust-hosted compiler"
for source in "$PREVIEW"/tests/pass/*.sqi; do
  base="${source%.sqi}"
  name="$(basename "$base")"
  expected_out="$base.expected"
  expected_status="$(cat "$base.exit")"

  if ! "$TMP/previewc" < "$source" > "$TMP/$name.ll"; then
    echo "FAIL $name: preview compiler exited non-zero" >&2
    exit 1
  fi

  if ! clang "$TMP/$name.ll" -o "$TMP/$name.bin" >/dev/null 2>&1; then
    echo "FAIL $name: generated LLVM IR was rejected by clang" >&2
    cat "$TMP/$name.ll" >&2
    exit 1
  fi

  set +e
  "$TMP/$name.bin" > "$TMP/$name.preview.out"
  preview_status=$?
  set -e

  if ! diff -u "$expected_out" "$TMP/$name.preview.out"; then
    echo "FAIL $name: preview stdout mismatch" >&2
    exit 1
  fi
  if [[ "$preview_status" != "$expected_status" ]]; then
    echo "FAIL $name: preview exit $preview_status, expected $expected_status" >&2
    exit 1
  fi

  # Cross-check against the existing Rust-hosted compiler. This is evidence
  # that the preview accepts the same source subset and preserves its behavior.
  "$SAQ" build "$source" --output "$TMP/$name.ref" >/dev/null 2>&1

  set +e
  "$TMP/$name.ref" > "$TMP/$name.ref.out"
  ref_status=$?
  set -e

  if ! diff -u "$TMP/$name.ref.out" "$TMP/$name.preview.out"; then
    echo "FAIL $name: preview and Rust-hosted compiler disagree on stdout" >&2
    exit 1
  fi
  if [[ "$ref_status" != "$preview_status" ]]; then
    echo "FAIL $name: preview exit $preview_status, Rust-hosted exit $ref_status" >&2
    exit 1
  fi

  echo "ok $name (stdout and exit $preview_status match)"
done

echo "==> fail fixtures: rejecting invalid programs"
for source in "$PREVIEW"/tests/fail/*.sqi; do
  name="$(basename "${source%.sqi}")"
  set +e
  "$TMP/previewc" < "$source" > "$TMP/$name.out" 2>&1
  status=$?
  set -e
  if [[ "$status" -eq 0 ]]; then
    echo "FAIL $name: invalid program was accepted" >&2
    exit 1
  fi
  if ! grep -q '^error: ' "$TMP/$name.out"; then
    echo "FAIL $name: rejected without a diagnostic" >&2
    cat "$TMP/$name.out" >&2
    exit 1
  fi
  echo "ok $name (rejected with diagnostic)"
done

echo "preview compiler: OK"
