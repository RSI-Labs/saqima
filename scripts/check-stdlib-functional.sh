#!/usr/bin/env bash
# Fast functional gate for the Saqima standard library.
set -euo pipefail

cd "$(dirname "$0")/.."

echo "==> Rust mirror functional contract tests"
cargo test -p saqima-std \
  --test functional_core_data \
  --test functional_encoding_security \
  --test functional_services \
  --test functional_network_protocol

echo "==> compiled Saqima functional tests"
cargo test -p saqima-driver --test stdlib_functional

echo "==> CLI functional tests"
cargo test -p saqima-driver --test stdlib_cli

echo "==> standard-library aggregate tests"
cargo test -p saqima-driver --test stdlib_libraries
cargo test -p saqima-driver --test std_modules
