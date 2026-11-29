#!/usr/bin/env bash
# Reproducible verification for the Saqima v0 workspace.
set -euo pipefail

cd "$(dirname "$0")/.."

echo "==> formatting"
cargo fmt --all -- --check

echo "==> clippy"
cargo clippy --workspace --all-targets -- -D warnings

echo "==> tests"
cargo test --workspace

echo "==> compiler smoke test"
cargo run -p saqima-cli -- check examples/hello.sqi

echo "==> build smoke test"
cargo run -p saqima-cli -- build examples/hello.sqi --optimization release \
  --output /tmp/saqima-check-hello

echo "==> async/effect check smoke test"
cargo run -p saqima-cli -- check examples/async.sqi

echo "==> feature build smoke test"
cargo run -p saqima-cli -- build examples/features.sqi --optimization release \
  --output /tmp/saqima-check-features

echo "==> NLL borrow smoke test"
cargo run -p saqima-cli -- build examples/borrows.sqi --optimization release \
  --output /tmp/saqima-check-borrows

echo "==> dynamic trait dispatch smoke test"
cargo run -p saqima-cli -- build examples/dyn.sqi --optimization release \
  --output /tmp/saqima-check-dyn

echo "==> effect handler smoke test"
cargo run -p saqima-cli -- build examples/effects.sqi --optimization release \
  --output /tmp/saqima-check-effects

echo "==> async state machine smoke test"
cargo run -p saqima-cli -- build examples/async_state.sqi --optimization release \
  --output /tmp/saqima-check-async

echo "==> canonical IR smoke test"
cargo run -p saqima-cli -- ir examples/hello.sqi

echo "==> query database smoke test"
rm -f /tmp/saqima-check-query.db /tmp/saqima-check-query.db-shm /tmp/saqima-check-query.db-wal
cargo run -p saqima-cli -- check examples/hello.sqi --query-db /tmp/saqima-check-query.db
cargo run -p saqima-cli -- check examples/hello.sqi --query-db /tmp/saqima-check-query.db

echo "==> multi-module project check"
cargo run -p saqima-cli -- check examples/project

echo "==> multi-module project build"
cargo run -p saqima-cli -- build examples/project --optimization release \
  --output /tmp/saqima-check-project

echo "==> ABI smoke test"
cargo run -p saqima-cli -- abi examples/hello.sqi --check

echo "==> package manifest smoke test"
cargo run -p saqima-cli -- package check examples/saqima.toml

echo "==> package resolve smoke test"
cargo run -p saqima-cli -- package resolve examples/saqima.toml \
  --registry examples/registry.toml --output /tmp/saqima-check.lock

echo "==> action key smoke test"
cargo run -p saqima-cli -- action-key examples/hello.sqi --optimization release

echo "OK"
