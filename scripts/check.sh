#!/usr/bin/env bash
# Reproducible verification for the Saqima v0 workspace.
set -euo pipefail

cd "$(dirname "$0")/.."

SAQ_BIN="${CARGO_TARGET_DIR:-target}/debug/saq"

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

echo "==> multi-trait dyn/upcast smoke test"
cargo run -p saqima-cli -- build examples/dyn_multi.sqi --optimization release \
  --output /tmp/saqima-check-dyn-multi

echo "==> associated type smoke test"
cargo run -p saqima-cli -- build examples/associated.sqi --optimization release \
  --output /tmp/saqima-check-associated

echo "==> project query reuse smoke test"
rm -rf /tmp/saqima-check-project-query /tmp/saqima-check-project-query.db \
  /tmp/saqima-check-project-query.db-shm /tmp/saqima-check-project-query.db-wal
cp -R examples/project_multishot /tmp/saqima-check-project-query
cargo run -p saqima-cli -- check /tmp/saqima-check-project-query \
  --query-db /tmp/saqima-check-project-query.db --functions
cargo run -p saqima-cli -- check /tmp/saqima-check-project-query \
  --query-db /tmp/saqima-check-project-query.db --functions

echo "==> project module object cache smoke test"
rm -rf /tmp/saqima-check-modules-project /tmp/saqima-check-modules-root \
  /tmp/saqima-check-modules-bin
cp -R examples/project_multishot /tmp/saqima-check-modules-project
cargo run -p saqima-cli -- build /tmp/saqima-check-modules-project \
  --optimization release --root /tmp/saqima-check-modules-root \
  --output /tmp/saqima-check-modules-bin
rm -rf /tmp/saqima-check-modules-root/project-build
cargo run -p saqima-cli -- build /tmp/saqima-check-modules-project \
  --optimization release --root /tmp/saqima-check-modules-root \
  --output /tmp/saqima-check-modules-bin

echo "==> C FFI smoke test"
cargo run -p saqima-cli -- build examples/ffi.sqi --optimization release \
  --output /tmp/saqima-check-ffi

echo "==> async task spawn smoke test"
cargo run -p saqima-cli -- build examples/tasks.sqi --optimization release \
  --output /tmp/saqima-check-tasks

echo "==> multi-shot effect smoke test"
cargo run -p saqima-cli -- build examples/multishot.sqi --optimization release \
  --output /tmp/saqima-check-multishot

echo "==> effectful task isolation smoke test"
cargo run -p saqima-cli -- build examples/tasks_effects.sqi --optimization release \
  --output /tmp/saqima-check-tasks-effects

echo "==> effect handler smoke test"
cargo run -p saqima-cli -- build examples/effects.sqi --optimization release \
  --output /tmp/saqima-check-effects

echo "==> async state machine smoke test"
cargo run -p saqima-cli -- build examples/async_state.sqi --optimization release \
  --output /tmp/saqima-check-async

echo "==> documentation generator smoke test"
rm -f /tmp/saqima-check-docs.json /tmp/saqima-check-docs.html /tmp/saqima-check-saqdoc.json
cargo run --quiet -p saqima-cli -- doc examples/doc.sqi \
  --output /tmp/saqima-check-docs.json
cargo run --quiet -p saqima-cli -- doc examples/doc.sqi --html \
  --output /tmp/saqima-check-docs.html
cargo run --quiet -p saqima-cli -- doc examples/doc.sqi --hash
cargo run --quiet -p saqima-doc --bin saqdoc -- examples/doc.sqi \
  --output /tmp/saqima-check-saqdoc.json

echo "==> test runner smoke test"
rm -rf /tmp/saqima-check-test-cache
cargo run --quiet -p saqima-cli -- test examples/tests.sqi \
  --cache-root /tmp/saqima-check-test-cache
cargo run --quiet -p saqima-cli -- test examples/tests.sqi \
  --cache-root /tmp/saqima-check-test-cache

echo "==> ThinLTO smoke test"
rm -rf /tmp/saqima-check-thin-root /tmp/saqima-check-thin-bin
cargo run --quiet -p saqima-cli -- build examples/project \
  --optimization release --thin-lto \
  --root /tmp/saqima-check-thin-root --output /tmp/saqima-check-thin-bin
set +e
/tmp/saqima-check-thin-bin
thin_status=$?
set -e
test "$thin_status" -eq 42
file /tmp/saqima-check-thin-root/project-modules/obj/*.o | grep -q "LLVM bitcode"

echo "==> persisted/distributed ThinLTO index smoke test"
rm -rf /tmp/saqima-check-lto-root /tmp/saqima-check-lto-index.json \
  /tmp/saqima-check-lto-bin /tmp/saqima-check-lto-missing
cargo run --quiet -p saqima-cli -- lto-index examples/project \
  --optimization release --root /tmp/saqima-check-lto-root \
  --output /tmp/saqima-check-lto-index.json
cargo run --quiet -p saqima-cli -- lto-link /tmp/saqima-check-lto-index.json \
  --root /tmp/saqima-check-lto-root --output /tmp/saqima-check-lto-bin
set +e
/tmp/saqima-check-lto-bin
lto_status=$?
set -e
test "$lto_status" -eq 42
rm -rf /tmp/saqima-check-lto-root/project-modules/obj
if cargo run --quiet -p saqima-cli -- lto-link /tmp/saqima-check-lto-index.json \
  --root /tmp/saqima-check-lto-root \
  --output /tmp/saqima-check-lto-missing \
  > /tmp/saqima-check-lto-missing.log 2>&1; then
  echo "ThinLTO link without objects unexpectedly succeeded"
  exit 1
fi
grep -q "is missing at" /tmp/saqima-check-lto-missing.log

echo "==> user-defined async destructor smoke test"
cat > /tmp/saqima-check-async-drop.sqi <<'EOF'
module demo;
struct Resource { value: i32 }
impl Drop for Resource {
    async fn drop(&mut self) {
        println_i32(self.value);
        await yield_now();
        println_i32(self.value + 1);
    }
}
async fn work(resource: Resource) -> i32 {
    await yield_now();
    let _ = resource.value;
    1
}
fn main() -> i32 {
    let resource = Resource { value: 40 };
    let task = spawn(work(resource));
    cancel(task);
    0
}
EOF
async_drop_output=$(cargo run --quiet -p saqima-cli -- run /tmp/saqima-check-async-drop.sqi \
  --optimization release)
printf '%s' "$async_drop_output" | grep -q "40"
printf '%s' "$async_drop_output" | grep -q "41"

echo "==> structured concurrency scope smoke test"
rm -rf /tmp/saqima-check-scope-root /tmp/saqima-check-scope
cargo run --quiet -p saqima-cli -- build examples/scope.sqi \
  --optimization release --root /tmp/saqima-check-scope-root \
  --output /tmp/saqima-check-scope
scope_output=$(/tmp/saqima-check-scope)
printf '%s' "$scope_output" | grep -q "7"

echo "==> path-sensitive, field and generic async-drop smoke test"
cat > /tmp/saqima-check-async-drop-glue.sqi <<'EOF'
module demo;
struct Inner { value: i32 }
impl Drop for Inner {
    async fn drop(&mut self) {
        println_i32(self.value);
    }
}
struct Wrapper<T> { value: T }
impl<T> Drop for Wrapper<T> {
    async fn drop(&mut self) {
        println_i32(7);
    }
}
struct Outer { inner: Inner }
async fn work() -> i32 {
    let first = Wrapper<i32> { value: 1 };
    let outer = Outer { inner: Inner { value: 40 } };
    await yield_now();
    first.value + outer.inner.value
}
fn main() -> i32 {
    let task = spawn(work());
    let _ = await task;
    0
}
EOF
async_glue_output=$(cargo run --quiet -p saqima-cli -- run   /tmp/saqima-check-async-drop-glue.sqi --optimization release)
printf '%s' "$async_glue_output" | grep -q "40"
printf '%s' "$async_glue_output" | grep -q "7"

echo "==> LSP workspace index and cancellation smoke test"
rm -rf /tmp/saqima-check-lsp-workspace
mkdir -p /tmp/saqima-check-lsp-workspace
cat > /tmp/saqima-check-lsp-workspace/lib.sqi <<'EOF'
module lib;
pub fn helper() -> i32 { 42 }
EOF
ws_init='{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":"file:///tmp/saqima-check-lsp-workspace"}}'
ws_cancel='{"jsonrpc":"2.0","method":"$/cancelRequest","params":{"id":2}}'
ws_cancelled='{"jsonrpc":"2.0","id":2,"method":"workspace/symbol","params":{"query":"helper"}}'
ws_symbol='{"jsonrpc":"2.0","id":3,"method":"workspace/symbol","params":{"query":"helper"}}'
ws_exit='{"jsonrpc":"2.0","method":"exit","params":null}'
ws_output=$({
  printf 'Content-Length: %s\r\n\r\n%s' "${#ws_init}" "$ws_init"
  printf 'Content-Length: %s\r\n\r\n%s' "${#ws_cancelled}" "$ws_cancelled"
  printf 'Content-Length: %s\r\n\r\n%s' "${#ws_cancel}" "$ws_cancel"
  printf 'Content-Length: %s\r\n\r\n%s' "${#ws_symbol}" "$ws_symbol"
  printf 'Content-Length: %s\r\n\r\n%s' "${#ws_exit}" "$ws_exit"
} | cargo run --quiet -p saqima-cli -- lsp)
printf '%s' "$ws_output" | grep -q workspaceSymbolProvider
printf '%s' "$ws_output" | grep -q '"code":-32800'
printf '%s' "$ws_output" | grep -q helper

echo "==> disjoint method-bearing impls smoke test"
cargo run --quiet -p saqima-cli -- build examples/disjoint_impls.sqi \
  --optimization release --output /tmp/saqima-check-disjoint
set +e
/tmp/saqima-check-disjoint
DISJOINT_STATUS=$?
set -e
test "$DISJOINT_STATUS" -eq 42
echo "==> trait impl specialization smoke test"
cat > /tmp/saqima-check-specialization.sqi <<'EOF'
module demo;
trait Show { fn show(&self) -> i32; }
struct Wrapper<T> { value: T }
impl<T> Show for Wrapper<T> { fn show(&self) -> i32 { 1 } }
impl Show for Wrapper<i32> { fn show(&self) -> i32 { 42 } }
fn main() -> i32 {
  let generic = Wrapper { value: true };
  let specific = Wrapper { value: 7 };
  let dynamic: &dyn Show = &specific;
  if generic.show() == 1 && specific.show() == 42 && dynamic.show() == 42 { 42 } else { 1 }
}
EOF
cargo run --quiet -p saqima-cli -- build /tmp/saqima-check-specialization.sqi \
  --optimization release --output /tmp/saqima-check-specialization
set +e
/tmp/saqima-check-specialization
SPECIALIZATION_STATUS=$?
set -e
test "$SPECIALIZATION_STATUS" -eq 42

echo "==> trait coherence smoke test"
cat > /tmp/saqima-check-coherence.sqi <<'EOF'
module demo;
trait Marker {}
struct Thing {}
impl Marker for Thing {}
impl Marker for Thing {}
fn main() -> i32 { 0 }
EOF
if cargo run --quiet -p saqima-cli -- check /tmp/saqima-check-coherence.sqi \
  > /tmp/saqima-check-coherence.log 2>&1; then
  echo "coherence smoke unexpectedly passed"
  exit 1
fi
grep -q "SAQ1031" /tmp/saqima-check-coherence.log

rm -rf /tmp/saqima-check-orphan
mkdir -p /tmp/saqima-check-orphan
cat > /tmp/saqima-check-orphan/lib.sqi <<'EOF'
module lib;
pub trait Show { fn show(&self) -> i32; }
pub struct Thing { pub value: i32 }
EOF
cat > /tmp/saqima-check-orphan/app.sqi <<'EOF'
module app;
import lib;
impl Show for Thing { fn show(&self) -> i32 { 1 } }
fn main() -> i32 { 0 }
EOF
if cargo run --quiet -p saqima-cli -- check /tmp/saqima-check-orphan \
  > /tmp/saqima-check-orphan.log 2>&1; then
  echo "orphan smoke unexpectedly passed"
  exit 1
fi
grep -q "SAQ1032" /tmp/saqima-check-orphan.log

echo "==> async debug state and LLDB pretty-printer smoke test"
rm -rf /tmp/saqima-check-async-debug /tmp/saqima-check-async-debug.dSYM
cargo run --quiet -p saqima-cli -- dbg examples/async_state.sqi --batch \
  --break saq_example_async_state_pipeline_poll --run \
  --lldb-command next --lldb-command "saqima-state task" \
  --output /tmp/saqima-check-async-debug \
  --root /tmp/saqima-check-async-debug-root \
  > /tmp/saqima-check-async-debug.log 2>&1
grep -q "Saqima async state=" /tmp/saqima-check-async-debug.log
grep -q "async.saq_example_async_state_pipeline" /tmp/saqima-check-async-debug.log

echo "==> debug info and LLDB smoke test"
if command -v dwarfdump >/dev/null 2>&1 && command -v lldb >/dev/null 2>&1; then
  rm -rf /tmp/saqima-check-debug /tmp/saqima-check-debug.dSYM
  cargo run --quiet -p saqima-cli -- dbg examples/hello.sqi --batch \
    --break saq_example_hello_add --run \
    --output /tmp/saqima-check-debug > /tmp/saqima-check-debug.log 2>&1
  grep -q "Breakpoint 1" /tmp/saqima-check-debug.log
  grep -q "hello.sqi:10" /tmp/saqima-check-debug.log
  dwarfdump --debug-info /tmp/saqima-check-debug.dSYM | grep -q "DW_TAG_subprogram"
  dwarfdump --debug-info /tmp/saqima-check-debug.dSYM | grep -q "DW_TAG_variable"
fi

echo "==> LSP capability smoke test"
lsp_init='{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}'
lsp_exit='{"jsonrpc":"2.0","method":"exit","params":null}'
lsp_output=$({
  printf 'Content-Length: %s\r\n\r\n%s' "${#lsp_init}" "$lsp_init"
  printf 'Content-Length: %s\r\n\r\n%s' "${#lsp_exit}" "$lsp_exit"
} | cargo run --quiet -p saqima-cli -- lsp)
printf '%s' "$lsp_output" | grep -q documentFormattingProvider
printf '%s' "$lsp_output" | grep -q codeActionProvider
printf '%s' "$lsp_output" | grep -q completionProvider
printf '%s' "$lsp_output" | grep -q renameProvider
printf '%s' "$lsp_output" | grep -q signatureHelpProvider
printf '%s' "$lsp_output" | grep -q semanticTokensProvider

echo "==> formatter and linter smoke test"
cargo run -p saqima-cli -- fmt examples/features.sqi > /tmp/saqima-check-formatted.sqi
cargo run -p saqima-cli -- fmt --check /tmp/saqima-check-formatted.sqi
cargo run -p saqima-cli -- lint examples/features.sqi
cargo run -p saqima-format --bin saqfmt -- --check /tmp/saqima-check-formatted.sqi
cargo run -p saqima-lint --bin saqlint -- examples/features.sqi

echo "==> canonical IR smoke test"
cargo run -p saqima-cli -- ir examples/hello.sqi

echo "==> query database smoke test"
rm -f /tmp/saqima-check-query.db /tmp/saqima-check-query.db-shm /tmp/saqima-check-query.db-wal
cargo run -p saqima-cli -- check examples/hello.sqi --query-db /tmp/saqima-check-query.db
cargo run -p saqima-cli -- check examples/hello.sqi --query-db /tmp/saqima-check-query.db

echo "==> codegen query cache smoke test"
rm -rf /tmp/saqima-check-codegen-root-a /tmp/saqima-check-codegen-root-b
cargo run -p saqima-cli -- build examples/hello.sqi --optimization release \
  --root /tmp/saqima-check-codegen-root-a \
  --query-db /tmp/saqima-check-query.db \
  --output /tmp/saqima-check-codegen-a
cargo run -p saqima-cli -- build examples/hello.sqi --optimization release \
  --root /tmp/saqima-check-codegen-root-b \
  --query-db /tmp/saqima-check-query.db \
  --output /tmp/saqima-check-codegen-b
cargo run -p saqima-cli -- query stats --db /tmp/saqima-check-query.db

echo "==> query eviction smoke test"
cargo run -p saqima-cli -- query evict --db /tmp/saqima-check-query.db --max-entries 1
cargo run -p saqima-cli -- query stats --db /tmp/saqima-check-query.db

echo "==> function query reuse smoke test"
rm -f /tmp/saqima-check-functions.db /tmp/saqima-check-functions.db-shm /tmp/saqima-check-functions.db-wal
cargo run -p saqima-cli -- check examples/hello.sqi \
  --query-db /tmp/saqima-check-functions.db --functions
cargo run -p saqima-cli -- check examples/hello.sqi \
  --query-db /tmp/saqima-check-functions.db --functions

echo "==> multi-module project check"
cargo run -p saqima-cli -- check examples/project

echo "==> multi-module project build"
cargo run -p saqima-cli -- build examples/project --optimization release \
  --output /tmp/saqima-check-project

echo "==> ABI smoke test"
cat > /tmp/saqima-check-abi.sqi <<'EOF'
module demo.simple;
pub fn add(a: i32, b: i32) -> i32 { a + b }
fn main() -> i32 { add(1, 2) }
EOF
cargo run --quiet -p saqima-cli -- abi /tmp/saqima-check-abi.sqi --check \
  --manifest-output /tmp/saqima-check-abi.json
python3 - <<'PY'
import json
manifest = json.load(open("/tmp/saqima-check-abi.json"))
manifest["compiler_version"] = "0.0.9"
manifest["compiler_fingerprint"] = f"saqc 0.0.9 ({manifest['target']['triple']})"
json.dump(manifest, open("/tmp/saqima-check-abi-old.json", "w"), indent=2)
manifest["abi_version"] = 2
json.dump(manifest, open("/tmp/saqima-check-abi-bad.json", "w"), indent=2)
PY
cargo run --quiet -p saqima-cli -- abi-check /tmp/saqima-check-abi-old.json \
  > /tmp/saqima-check-abi-old.log 2>&1
grep -q "compatibility: ok (cross-compiler: true)" /tmp/saqima-check-abi-old.log
if cargo run --quiet -p saqima-cli -- abi-check /tmp/saqima-check-abi-bad.json \
  > /tmp/saqima-check-abi-bad.log 2>&1; then
  echo "ABI major mismatch unexpectedly passed"
  exit 1
fi
grep -q "module ABI version 2 is incompatible" /tmp/saqima-check-abi-bad.log
python3 - <<'PY'
import json
manifest = json.load(open("/tmp/saqima-check-abi.json"))
for name in ["v1-conformance", "v2-dictionary-layout"]:
    artifact = json.load(open(f"crates/saqima-abi/fixtures/{name}.json"))
    artifact["target"] = manifest["target"]
    json.dump(artifact, open(f"/tmp/saqima-check-abi-{name}.json", "w"), indent=2)
PY
cargo run --quiet -p saqima-cli -- abi-check \
  /tmp/saqima-check-abi-v1-conformance.json > /tmp/saqima-check-abi-conformance.log
grep -q "effect-abi: ok" /tmp/saqima-check-abi-conformance.log
grep -q "generic-dictionary-abi: ok" /tmp/saqima-check-abi-conformance.log
if cargo run --quiet -p saqima-cli -- abi-check \
  /tmp/saqima-check-abi-v2-dictionary-layout.json \
  > /tmp/saqima-check-abi-future.log 2>&1; then
  echo "future generic dictionary layout unexpectedly passed"
  exit 1
fi

echo "==> cross-version .smi interface smoke test"
cat > /tmp/saqima-check-iface-lib.sqi <<'EOF'
module lib;
pub struct Point { pub x: i32, pub y: i32 }
pub fn add(a: i32, b: i32) -> i32 { a + b }
pub fn origin() -> Point { Point { x: 0, y: 0 } }
EOF
cat > /tmp/saqima-check-iface-app.sqi <<'EOF'
module app;
import lib;
fn main() -> i32 {
    let point = origin();
    add(point.x, 2)
}
EOF
cargo run --quiet -p saqima-cli -- interface /tmp/saqima-check-iface-lib.sqi \
  --artifact /tmp/saqima-check-current.smi > /tmp/saqima-check-current-smi.log
cargo run --quiet -p saqima-cli -- interface-check \
  /tmp/saqima-check-current.smi /tmp/saqima-check-iface-app.sqi \
  > /tmp/saqima-check-current-smi-check.log
grep -q "typecheck: ok" /tmp/saqima-check-current-smi-check.log
cargo run --quiet -p saqima-cli -- interface-check \
  crates/saqima-interface/fixtures/old-lib.smi.json \
  /tmp/saqima-check-iface-app.sqi > /tmp/saqima-check-old-smi.log
grep -q "cross-version: true" /tmp/saqima-check-old-smi.log
cat > /tmp/saqima-check-iface-trait.sqi <<'EOF'
module app;
import lib;
struct Local { x: i32 }
impl Show for Local {
    fn show(&self) -> i32 { self.x }
    fn label(&self, prefix: i32) -> i32 { prefix + self.x }
}
fn describe<T: Show>(value: T) -> i32 { value.show() + value.label(1) }
fn emit() -> i32 !{Telemetry} { Telemetry.record("boot") }
fn main() -> i32 { describe(Local { x: 40 }) }
EOF
cargo run --quiet -p saqima-cli -- interface-check \
  crates/saqima-interface/fixtures/old-trait-lib.smi.json \
  /tmp/saqima-check-iface-trait.sqi > /tmp/saqima-check-old-trait-smi.log
grep -q "cross-version: true" /tmp/saqima-check-old-trait-smi.log
cat > /tmp/saqima-check-iface-trait-bad.sqi <<'EOF'
module app;
import lib;
fn bad<T: Show>(value: T) -> i32 { value.show(1) }
fn main() -> i32 { 0 }
EOF
if cargo run --quiet -p saqima-cli -- interface-check \
  crates/saqima-interface/fixtures/old-trait-lib.smi.json \
  /tmp/saqima-check-iface-trait-bad.sqi \
  > /tmp/saqima-check-old-trait-bad.log 2>&1; then
  echo "wrong trait method arity unexpectedly passed"
  exit 1
fi
grep -q "SAQ1005" /tmp/saqima-check-old-trait-bad.log

cargo run --quiet -p saqima-cli -- package keygen \
  --output /tmp/saqima-check-iface.key > /tmp/saqima-check-iface-key.log
cargo run --quiet -p saqima-cli -- interface /tmp/saqima-check-iface-lib.sqi \
  --artifact /tmp/saqima-check-iface-binary.smi --binary \
  --sign-key /tmp/saqima-check-iface.key --publisher alice \
  > /tmp/saqima-check-iface-sign.log
head -c 4 /tmp/saqima-check-iface-binary.smi | grep -q "SMI1"
cargo run --quiet -p saqima-cli -- interface-check \
  /tmp/saqima-check-iface-binary.smi /tmp/saqima-check-iface-app.sqi \
  --require-signature > /tmp/saqima-check-iface-binary-check.log
grep -q "typecheck: ok" /tmp/saqima-check-iface-binary-check.log
cp /tmp/saqima-check-iface-binary.smi /tmp/saqima-check-iface-tampered.smi
python3 - <<'PY2'
from pathlib import Path
path = Path("/tmp/saqima-check-iface-tampered.smi")
bytes = bytearray(path.read_bytes())
bytes[len(bytes) // 2] ^= 1
path.write_bytes(bytes)
PY2
if cargo run --quiet -p saqima-cli -- interface-check \
  /tmp/saqima-check-iface-tampered.smi /tmp/saqima-check-iface-app.sqi \
  --require-signature > /tmp/saqima-check-iface-tampered.log 2>&1; then
  echo "tampered binary .smi unexpectedly passed"
  exit 1
fi

if cargo run --quiet -p saqima-cli -- interface-check \
  crates/saqima-interface/fixtures/future-format-minor.smi.json \
  /tmp/saqima-check-iface-app.sqi \
  > /tmp/saqima-check-future-smi.log 2>&1; then
  echo "future interface format unexpectedly passed"
  exit 1
fi
grep -q "interface format minor" /tmp/saqima-check-future-smi.log
grep -q "is newer" /tmp/saqima-check-future-smi.log
cat > /tmp/saqima-check-iface-bad.sqi <<'EOF'
module app;
import lib;
fn main() -> i32 { add(true, 2) }
EOF
if cargo run --quiet -p saqima-cli -- interface-check \
  crates/saqima-interface/fixtures/old-lib.smi.json \
  /tmp/saqima-check-iface-bad.sqi > /tmp/saqima-check-bad-smi.log 2>&1; then
  echo "bad interface typecheck unexpectedly passed"
  exit 1
fi
grep -q "SAQ1004" /tmp/saqima-check-bad-smi.log

echo "==> package manifest smoke test"
cargo run -p saqima-cli -- package check examples/saqima.toml

echo "==> package resolve smoke test"
cargo run -p saqima-cli -- package resolve examples/saqima.toml \
  --registry examples/registry.toml --output /tmp/saqima-check.lock

echo "==> package dependency graph smoke test"
cargo run --quiet -p saqima-cli -- package graph examples/saqima.toml \
  --lockfile /tmp/saqima-check.lock
cargo run --quiet -p saqima-cli -- package graph examples/saqima.toml \
  --lockfile /tmp/saqima-check.lock --baseline /tmp/saqima-check.lock

echo "==> server config file smoke test"
rm -rf /tmp/saqima-check-config
mkdir -p /tmp/saqima-check-config
cat > /tmp/saqima-check-config/server.toml <<EOF
bind = "127.0.0.1:18776"
db = "/tmp/saqima-check-config/manager.db"
cas = "/tmp/saqima-check-config/cas"
suspect_grace_secs = 60
max_cache_bytes = 1048576
download_strategy = "source_only"
EOF
"$SAQ_BIN" server --config /tmp/saqima-check-config/server.toml \
  > /tmp/saqima-check-config/server.log 2>&1 &
CONFIG_PID=$!
cleanup_config() {
  kill "$CONFIG_PID" 2>/dev/null || true
  wait "$CONFIG_PID" 2>/dev/null || true
}
trap cleanup_config EXIT
for _ in $(seq 1 100); do
  if curl -sf http://127.0.0.1:18776/health > /dev/null; then
    break
  fi
  sleep 0.1
done
curl -sf http://127.0.0.1:18776/health > /dev/null
cleanup_config
trap - EXIT

echo "==> client protocol and offline fallback smoke test"
cargo run --quiet -p saqima-cli -- build examples/hello.sqi --optimization release \
  --server http://127.0.0.1:1 --root /tmp/saqima-check-offline-cache \
  --output /tmp/saqima-check-offline-bin > /tmp/saqima-check-offline.log 2>&1
test -x /tmp/saqima-check-offline-bin
set +e
/tmp/saqima-check-offline-bin
OFFLINE_STATUS=$?
set -e
test "$OFFLINE_STATUS" -eq 42

rm -rf /tmp/saqima-check-client
mkdir -p /tmp/saqima-check-client
"$SAQ_BIN" server --bind 127.0.0.1:18779 \
  --db /tmp/saqima-check-client/manager.db \
  --cas /tmp/saqima-check-client/cas \
  --maintenance-interval 0 \
  > /tmp/saqima-check-client/server.log 2>&1 &
CLIENT_SERVER_PID=$!
cleanup_client_server() {
  kill "$CLIENT_SERVER_PID" 2>/dev/null || true
  wait "$CLIENT_SERVER_PID" 2>/dev/null || true
}
trap cleanup_client_server EXIT
for _ in $(seq 1 100); do
  if curl -sf http://127.0.0.1:18779/health > /dev/null; then
    break
  fi
  sleep 0.1
done
"$SAQ_BIN" build examples/hello.sqi --optimization release \
  --server http://127.0.0.1:18779 \
  --root /tmp/saqima-check-client/build-a \
  --output /tmp/saqima-check-client/a > /tmp/saqima-check-client/first.log 2>&1
"$SAQ_BIN" build examples/hello.sqi --optimization release \
  --server http://127.0.0.1:18779 \
  --root /tmp/saqima-check-client/build-b \
  --output /tmp/saqima-check-client/b > /tmp/saqima-check-client/second.log 2>&1
grep -q "server cache: hit" /tmp/saqima-check-client/second.log
curl -sf http://127.0.0.1:18779/v1/module-references \
  | grep -q 'example.hello'
set +e
/tmp/saqima-check-client/b
CLIENT_CACHE_STATUS=$?
set -e
test "$CLIENT_CACHE_STATUS" -eq 42

"$SAQ_BIN" client register --server http://127.0.0.1:18779 \
  --kind local-docker --sandbox docker \
  --mount "$PWD:$PWD" --path "$PWD" > /tmp/saqima-check-client/register.json
CLIENT_ID=$(python3 -c 'import json;print(json.load(open("/tmp/saqima-check-client/register.json"))["client_id"])')
"$SAQ_BIN" client heartbeat --server http://127.0.0.1:18779 \
  --client-id "$CLIENT_ID" > /dev/null
DUMMY_BINARY=$(printf 'b%.0s' $(seq 1 64))
"$SAQ_BIN" client package-add --server http://127.0.0.1:18779 \
  --client-id "$CLIENT_ID" --package math --version 1.0.0 \
  --source registry+math --target host --optimization release \
  --compiler-version saqc-check --abi-version 1 \
  --binary-hash "$DUMMY_BINARY" > /dev/null
"$SAQ_BIN" client package-list --server http://127.0.0.1:18779 \
  --client-id "$CLIENT_ID" | grep -q "math 1.0.0"
"$SAQ_BIN" client package-prepare --server http://127.0.0.1:18779 \
  --client-id "$CLIENT_ID" --package math --version 1.0.0 \
  --download-strategy source_only \
  --target host --optimization release --payload '{"module":"demo"}' \
  | grep -q '"state": "queued"'
"$SAQ_BIN" client module-add --server http://127.0.0.1:18779 \
  --client-id "$CLIENT_ID" --module demo.hello \
  --content-hash "$(printf 'a%.0s' $(seq 1 64))" > /dev/null
"$SAQ_BIN" client module-list --server http://127.0.0.1:18779 \
  | grep -q "demo.hello"
curl -sf http://127.0.0.1:18779/v1/monitor | grep -q '"status"'
curl -sf 'http://127.0.0.1:18779/v1/logs?limit=5&q=packages' \
  | grep -q '"message"'
"$SAQ_BIN" client remove --server http://127.0.0.1:18779 \
  --client-id "$CLIENT_ID" | grep -q "removed: true"
cleanup_client_server
trap - EXIT

echo "==> worker scheduler and sandbox smoke test"
rm -rf /tmp/saqima-check-sched
mkdir -p /tmp/saqima-check-sched
"$SAQ_BIN" server --bind 127.0.0.1:18777 \
  --db /tmp/saqima-check-sched/manager.db \
  --cas /tmp/saqima-check-sched/cas \
  --worker-token sched-secret \
  > /tmp/saqima-check-sched/server.log 2>&1 &
SERVER_PID=$!
cleanup_scheduler() {
  kill "$SERVER_PID" 2>/dev/null || true
  wait "$SERVER_PID" 2>/dev/null || true
}
trap cleanup_scheduler EXIT
for _ in $(seq 1 100); do
  if curl -sf http://127.0.0.1:18777/health > /dev/null; then
    break
  fi
  sleep 0.1
done
curl -sf http://127.0.0.1:18777/health > /dev/null

"$SAQ_BIN" build examples/hello.sqi --optimization release --remote \
  --server http://127.0.0.1:18777 \
  --root /tmp/saqima-check-sched/client-cache \
  --output /tmp/saqima-check-sched/remote-bin \
  --require-capability sched --min-cpus 2 --min-memory-mb 1024 \
  --require-sandbox > /tmp/saqima-check-sched/build.log 2>&1 &
BUILD_PID=$!
for _ in $(seq 1 100); do
  if grep -q "remote action: queued" /tmp/saqima-check-sched/build.log; then
    break
  fi
  sleep 0.1
done
grep -q "remote action: queued" /tmp/saqima-check-sched/build.log
ACTION_KEY=$(grep -oE 'queued \([a-f0-9]+' /tmp/saqima-check-sched/build.log | head -1 | cut -d'(' -f2)
test -n "$ACTION_KEY"

if "$SAQ_BIN" worker --server http://127.0.0.1:18777 \
  --endpoint http://anonymous --capability sched --once \
  > /tmp/saqima-check-sched/anonymous.log 2>&1; then
  echo "anonymous worker unexpectedly registered"
  exit 1
fi
grep -q "401" /tmp/saqima-check-sched/anonymous.log

"$SAQ_BIN" worker --server http://127.0.0.1:18777 \
  --endpoint http://worker-mismatch --capability wrong --cpus 8 --memory-mb 8192 \
  --sandbox --sandbox-root /tmp/saqima-check-sched/sandboxes --once \
  --token sched-secret \
  > /tmp/saqima-check-sched/mismatch.log 2>&1
grep -q "worker blocked: $ACTION_KEY" /tmp/saqima-check-sched/mismatch.log
grep -q "missing capabilities: sched" /tmp/saqima-check-sched/mismatch.log
curl -sf "http://127.0.0.1:18777/v1/actions/$ACTION_KEY" | grep -q '"state":"queued"'

"$SAQ_BIN" worker --server http://127.0.0.1:18777 \
  --endpoint http://worker-match --capability sched --cpus 4 --memory-mb 4096 \
  --sandbox --sandbox-root /tmp/saqima-check-sched/sandboxes --once \
  --token sched-secret \
  > /tmp/saqima-check-sched/match.log 2>&1
grep -q "worker complete: $ACTION_KEY" /tmp/saqima-check-sched/match.log
wait "$BUILD_PID"
test -x /tmp/saqima-check-sched/remote-bin
set +e
/tmp/saqima-check-sched/remote-bin
REMOTE_STATUS=$?
set -e
test "$REMOTE_STATUS" -eq 42
test -z "$(find /tmp/saqima-check-sched/sandboxes -mindepth 1 -maxdepth 1 -type d)"
kill "$SERVER_PID" 2>/dev/null || true
wait "$SERVER_PID" 2>/dev/null || true
SERVER_PID=""
trap - EXIT

echo "==> package signing, vendoring and persistent cache smoke test"
rm -rf /tmp/saqima-check-package
mkdir -p /tmp/saqima-check-package
mkdir -p /tmp/saqima-check-package/math/src
cat > /tmp/saqima-check-package/math/saqima.toml <<'EOF'
[package]
name = "math"
version = "1.2.0"

[dependencies]
core = "^1.0"
EOF
cat > /tmp/saqima-check-package/math/src/lib.sqi <<'EOF'
module math;
pub fn add(a: i32, b: i32) -> i32 { a + b }
EOF
cargo run --quiet -p saqima-cli -- package bundle \
  --manifest /tmp/saqima-check-package/math/saqima.toml \
  --registry examples/registry.toml \
  --output /tmp/saqima-check-package/bundled.toml
cargo run --quiet -p saqima-cli -- package keygen \
  --output /tmp/saqima-check-package/publisher.key \
  --public-output /tmp/saqima-check-package/publisher.pub
cargo run --quiet -p saqima-cli -- package sign \
  --registry /tmp/saqima-check-package/bundled.toml \
  --key /tmp/saqima-check-package/publisher.key \
  --publisher alice \
  --output /tmp/saqima-check-package/registry.signed.toml
cat > /tmp/saqima-check-package/publishers.toml <<EOF
[publishers]
alice = "$(cat /tmp/saqima-check-package/publisher.pub)"
EOF
cargo run --quiet -p saqima-cli -- package verify \
  --registry /tmp/saqima-check-package/registry.signed.toml \
  --trust /tmp/saqima-check-package/publishers.toml
if cargo run --quiet -p saqima-cli -- package verify \
  --registry examples/registry.toml \
  --trust /tmp/saqima-check-package/publishers.toml \
  > /tmp/saqima-check-package/unsigned-verify.log 2>&1; then
  echo "unsigned registry unexpectedly passed verification"
  exit 1
fi
sed 's/publisher = "alice"/publisher = "mallory"/' \
  /tmp/saqima-check-package/registry.signed.toml \
  > /tmp/saqima-check-package/registry.tampered.toml
if cargo run --quiet -p saqima-cli -- package verify \
  --registry /tmp/saqima-check-package/registry.tampered.toml \
  --trust /tmp/saqima-check-package/publishers.toml \
  > /tmp/saqima-check-package/tampered-verify.log 2>&1; then
  echo "tampered registry unexpectedly passed verification"
  exit 1
fi
grep -q "signature verification failed" /tmp/saqima-check-package/tampered-verify.log

cargo run --quiet -p saqima-cli -- package resolve examples/saqima.toml \
  --registry /tmp/saqima-check-package/registry.signed.toml \
  --cache-dir /tmp/saqima-check-package/cache \
  --output /tmp/saqima-check-package/saqima.lock --require-signature \
  > /tmp/saqima-check-package/resolve-first.log 2>&1
grep -q "package cache: miss" /tmp/saqima-check-package/resolve-first.log
cargo run --quiet -p saqima-cli -- package resolve examples/saqima.toml \
  --registry /tmp/saqima-check-package/registry.signed.toml \
  --cache-dir /tmp/saqima-check-package/cache \
  --output /tmp/saqima-check-package/saqima.lock --require-signature \
  > /tmp/saqima-check-package/resolve-second.log 2>&1
grep -q "package cache: hit" /tmp/saqima-check-package/resolve-second.log

cargo run --quiet -p saqima-cli -- package graph examples/saqima.toml \
  --lockfile /tmp/saqima-check-package/saqima.lock \
  --cache-dir /tmp/saqima-check-package/cache \
  > /tmp/saqima-check-package/graph-first.log 2>&1
cargo run --quiet -p saqima-cli -- package graph examples/saqima.toml \
  --lockfile /tmp/saqima-check-package/saqima.lock \
  --cache-dir /tmp/saqima-check-package/cache \
  > /tmp/saqima-check-package/graph-second.log 2>&1
grep -q "package graph cache: hit" /tmp/saqima-check-package/graph-second.log

cargo run --quiet -p saqima-cli -- package vendor \
  --manifest examples/saqima.toml \
  --lockfile /tmp/saqima-check-package/saqima.lock \
  --registry /tmp/saqima-check-package/registry.signed.toml \
  --cache-dir /tmp/saqima-check-package/cache \
  --output /tmp/saqima-check-package/vendor
test -f /tmp/saqima-check-package/vendor/index.toml
test -f /tmp/saqima-check-package/vendor/saqima.lock
test -f /tmp/saqima-check-package/vendor/vendor.json
test -f /tmp/saqima-check-package/vendor/packages/math-1.2.0/files/src/lib.sqi
grep -q "pub fn add" \
  /tmp/saqima-check-package/vendor/packages/math-1.2.0/files/src/lib.sqi
cargo run --quiet -p saqima-cli -- package resolve examples/saqima.toml \
  --offline --vendor /tmp/saqima-check-package/vendor \
  --cache-dir /tmp/saqima-check-package/cache \
  --output /tmp/saqima-check-package/offline.lock --require-signature
cargo run --quiet -p saqima-cli -- package cache-stats \
  --cache-dir /tmp/saqima-check-package/cache

echo "==> offline vendor project build smoke test"
rm -rf /tmp/saqima-check-offline-build
mkdir -p /tmp/saqima-check-offline-build/src
cat > /tmp/saqima-check-offline-build/saqima.toml <<'EOF'
[package]
name = "offline-app"
version = "0.1.0"

[dependencies]
math = "^1.0"
EOF
cat > /tmp/saqima-check-offline-build/src/main.sqi <<'EOF'
module app.main;
import math;
fn main() -> i32 { add(40, 2) }
EOF
"$SAQ_BIN" build /tmp/saqima-check-offline-build --offline --optimization release \
  --vendor /tmp/saqima-check-package/vendor \
  --output /tmp/saqima-check-offline-build/bin \
  > /tmp/saqima-check-offline-build/build.log 2>&1
grep -q "offline vendor" /tmp/saqima-check-offline-build/build.log
set +e
/tmp/saqima-check-offline-build/bin
OFFLINE_BUILD_STATUS=$?
set -e
test "$OFFLINE_BUILD_STATUS" -eq 42

echo "==> registry blob transport smoke test"
rm -rf /tmp/saqima-check-registry
mkdir -p /tmp/saqima-check-registry
"$SAQ_BIN" registry --index examples/registry.toml \
  --bind 127.0.0.1:18778 \
  > /tmp/saqima-check-registry/registry.log 2>&1 &
REGISTRY_PID=$!
cleanup_registry() {
  kill "$REGISTRY_PID" 2>/dev/null || true
  wait "$REGISTRY_PID" 2>/dev/null || true
}
trap cleanup_registry EXIT
for _ in $(seq 1 100); do
  if curl -sf http://127.0.0.1:18778/health > /dev/null; then
    break
  fi
  sleep 0.1
done
curl -sf http://127.0.0.1:18778/health > /dev/null
printf 'saqima-check-blob' > /tmp/saqima-check-registry/input
UPLOAD=$(cargo run --quiet -p saqima-cli -- package upload \
  --registry-url http://127.0.0.1:18778 \
  --file /tmp/saqima-check-registry/input)
BLOB_HASH=$(printf '%s' "$UPLOAD" | awk '{print $NF}')
test -n "$BLOB_HASH"
cargo run --quiet -p saqima-cli -- package download \
  --registry-url http://127.0.0.1:18778 \
  --hash "$BLOB_HASH" --output /tmp/saqima-check-registry/output
cmp /tmp/saqima-check-registry/input /tmp/saqima-check-registry/output
if cargo run --quiet -p saqima-cli -- package download \
  --registry-url http://127.0.0.1:18778 \
  --hash 0000000000000000000000000000000000000000000000000000000000000000 \
  --output /tmp/saqima-check-registry/missing \
  > /tmp/saqima-check-registry/missing.log 2>&1; then
  echo "missing blob unexpectedly downloaded"
  exit 1
fi
grep -q "404" /tmp/saqima-check-registry/missing.log
cleanup_registry
trap - EXIT

echo "==> action key smoke test"
cargo run -p saqima-cli -- action-key examples/hello.sqi --optimization release

echo "OK"
