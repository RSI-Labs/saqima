# 23 — Canonical IR

Status: **v1 implemented**. Crate: `saqima-ir`.

## Purpose

Canonical IR is the versioned, deterministic representation between the
checker and the backend. It is also a persisted query value, so a second
process can reuse a checked module without re-running type checking.

The v0 IR is a projection of `saqima_typeck::TypedProgram`:

```text
TypedProgram
  -> CanonicalModule
       ir_version
       module
       structs (BTreeMap)
       enums (BTreeMap)
       functions (BTreeMap, includes Type::method)
       externals (BTreeMap)
       traits (BTreeSet)
       effects (BTreeSet)
```

Every map/set is ordered, so iteration and JSON serialization are canonical.
Each function contains typed parameters, return type, effects, generic
parameters/bounds, locals and a fully-parenthesized textual body.

## Example

`saq ir examples/hello.sqi` prints:

```text
saqima-ir v1
module example.hello

struct Point {
  x: f64,
  y: f64,
}

pub fn add(a: i32, b: i32) -> i32 {
  let %v2 = (%v0 + %v1);
  %v2
}

fn main() -> i32 {
  example.hello::add(40, 2)
}

ir hash: 824e975734c9d4d4c66882351ac216a43c715bde9e4d5689865fb0cd0b6e7e04
```

The body text uses stable local IDs (`%v0`, `%v1`, ...), canonical type names
and fully parenthesized expressions. Struct-initializer fields are sorted by
name; function/struct/enum order comes from `BTreeMap`.

## Identity

```text
ir_bytes = canonical_json(CanonicalModule)
ir_hash  = BLAKE3(ir_bytes)
```

The version is part of the serialized value, so any format change must bump
`CANONICAL_IR_VERSION` (currently `1`). Source formatting, comments and
non-semantic whitespace do not affect IR. A body change does.

`CanonicalModule::from_typed` is deterministic; `to_json` / `from_json` and
`to_bytes` / `from_bytes` roundtrip the identity.

## Integration

- `CheckOutput.ir` carries the IR; `CheckOutput::ir_hash()` exposes its hash.
- `saq check` prints the canonical IR hash.
- `saq build` prints it next to the action key.
- `saq ir <path> [--json]` prints the textual or JSON IR.
- The persisted query database stores `CheckOutput`, including the IR, keyed by
  source/compiler identity.

## What changes the hash

- public or private function bodies;
- local IDs, types, effects, async flag;
- struct/enum layouts and field/variant order;
- generic parameters and bounds;
- imported external signatures included in the projection;
- IR version.

## Current limitations

- The LLVM backend still consumes typed HIR directly. Migrating the backend to
  consume `CanonicalModule` is the next step; the artifact and hash are stable
  in the meantime.
- The IR is not yet an SSA/low-level IR: it is a canonical typed tree with
  textual bodies. MIR lowering and dataflow artifacts are future work.
- JSON is the current encoding. A compact binary encoding can replace it
  without changing `ir_version` semantics if a version bump is made for the
  identity change.
- Canonical IR is internal ABI and must not cross a stable module boundary.

## Tests

`crates/saqima-ir/src/lib.rs` covers:

- version and deterministic bytes/hash;
- JSON roundtrip identity;
- body changes changing the hash;
- stable text and canonical bodies;
- generic/effect metadata in the IR.
