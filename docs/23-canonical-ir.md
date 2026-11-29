# 23 — Canonical IR

Status: **v9 implemented**. Crate: `saqima-ir`.

## Purpose

Canonical IR is the versioned, deterministic representation between the
checker and the backend. It is also a persisted query value, so a second
process can reuse a checked module without re-running type checking.

The IR is a projection of `saqima_typeck::TypedProgram`:

```text
TypedProgram
  -> CanonicalModule
       ir_version
       module
       structs / enums / externals / traits / effects (metadata)
       functions (CanonicalFunction: signature + text body)
       program: IrProgram (structured, span-free functions/locals/expressions)
```

Every map/set is ordered, so iteration and JSON serialization are canonical.
`IrProgram` is the executable IR consumed by the LLVM backend: it has stable
local IDs, full `Ty` annotations, trait/effect tables (including associated-type
declarations and impl bindings) and no source spans. The textual
`CanonicalFunction` bodies are a deterministic view for `saq ir`, hashing and
debugging.

## Example

`saq ir examples/hello.sqi` prints:

```text
saqima-ir v9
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

ir hash: 9fc3019cb54c2c0985274af68ef5531d23cdedd2fbda20940005aa5cbc2a0d00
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
`CANONICAL_IR_VERSION` (currently `9`). Source formatting, comments and
non-semantic whitespace do not affect IR. A body change does.

`CanonicalModule::from_typed` is deterministic; `to_json` / `from_json` and
`to_bytes` / `from_bytes` roundtrip the identity, including `program`.
Because `IrProgram` has no spans, formatting and file-position changes do not
change the structured hash; a semantic body change does.

## Function identity

Each `CanonicalFunction` also has a content hash over its own canonical JSON.
`CanonicalModule::function_hashes()` returns `name -> hash`, and the CLI prints
them:

```text
$ saq ir examples/hello.sqi --functions
add b2fcc8cf915014aa5ecbbb593c625d126a899b20479045495d19f564e9a20fc9
main 14fb5bdf0e6b9861a427278e2ab2cf0c16d471420051339d03f97698c225fb9c
```

Unchanged functions keep the same hash when another function changes, which is
the identity used by the function-granular query layer. Each function is stored
under its own content hash, so reverting a function or editing a sibling reuses
the existing canonical value. The checker's typed body cache is a separate
layer keyed by body hashes and per-function dependency maps; see
[`24-query-database.md`](24-query-database.md).

## Integration

- `CheckOutput.ir` carries the IR; `CheckOutput::ir_hash()` exposes its hash.
- `saq check` prints the canonical IR hash.
- `saq build` prints it next to the action key.
- `saq ir <path> [--json] [--functions]` prints the textual/JSON IR or the
  per-function hash table.
- The persisted query database stores `CheckOutput`, including the IR, keyed by
  source/compiler identity.
- The LLVM IR query is keyed by `(ir_hash, CodegenOptions)`, so a codegen cache
  hit survives a fresh CAS root and a whitespace-only source edit.
- The LLVM backend calls `emit_llvm_ir_from_canonical(&CanonicalModule, ..)` and
  reads `module.program`; it never reads typed HIR.

## What changes the hash

- public or private function bodies;
- local IDs, types, effects, async flag;
- struct/enum layouts and field/variant order;
- generic parameters and bounds;
- imported external signatures included in the projection;
- IR version.

## Current limitations

- `IrProgram` is a canonical typed tree, not SSA/low-level MIR. MIR lowering and
  dataflow artifacts are future work.
- The structured nodes share `Ty`, layout and signature types with
  `saqima-typeck`; a fully independent IR type system is future work.
- Function-level body reuse is implemented in the checker with per-function
  dependency maps; see [`24-query-database.md`](24-query-database.md).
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
- generic/effect metadata in the IR;
- per-function hashes stable across unrelated edits;
- function hash content-addressing;
- structured `IrProgram` JSON roundtrip;
- IR-native emission and execution;
- canonical multi-module linking;
- associated-type metadata in the structured program;
- C FFI declarations in `program.ffi_functions`;
- transitive supertrait closures in `program.trait_supertraits`;
- GAT parameters in `program.trait_assoc_type_params`, and generic associated
  type templates in `assoc_impls[*].templates`;
- `Ty::Dyn.bindings` values are `DynBinding { args, ty }`, preserving GAT
  arguments in canonical IR.
