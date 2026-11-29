# 18 — LLVM Backend

## Position in the pipeline

```text
typed HIR -> MIR -> canonical Saqima IR -> LLVM IR -> object -> linker
```

The LLVM backend is the **only** consumer of canonical Saqima IR. It does not
read the AST, the type checker or the query database directly. This keeps the
backend replaceable and makes the IR the stable optimization boundary.

The v0 crate `saqima-codegen-llvm` defines the backend trait, codegen options and
target fields, and contains a working textual LLVM IR backend plus a
deterministic stub used by cache tests. The remaining P2 work is canonical IR
serialization, full debug info, ThinLTO and the formal ABI lowering pass.

## Backend contract

```rust
pub trait CodegenBackend {
    fn emit(
        &self,
        unit: &CodegenUnit,
        options: &CodegenOptions,
    ) -> Result<CodegenOutput, CodegenError>;
}
```

The `CodegenUnit` is one module (or one partition of a module) with:

- functions (name, params, return type, body IR, async flag);
- globals and constants;
- referenced types and layouts;
- dependency symbols;
- debug metadata.

The backend returns an object file plus a deterministic hash. It never writes
directly into the CAS; the worker publishes the object after hashing.

## Type mapping

| Saqima | LLVM |
|---|---|
| `bool` | `i1` (stored as `i8` at ABI boundaries) |
| `i8`/`u8` | `i8` |
| `i16`/`u16` | `i16` |
| `i32`/`u32` | `i32` |
| `i64`/`u64` | `i64` |
| `i128`/`u128` | `i128` |
| `isize`/`usize` | target pointer-sized integer |
| `f16`/`f32`/`f64` | `half`/`float`/`double` (target dependent) |
| `char` | `i32` (Unicode scalar) |
| `&T`, `*T` | `ptr` (opaque pointers; no pointee type in LLVM 15+) |
| `[T; N]` | `[N x T]` |
| slice `[T]` | `{ ptr, usize }` |
| tuple/struct | LLVM struct, layout from the ABI layer |
| enum | tagged union: discriminant + payload struct |
| `fn(..)` | function pointer |
| `dyn Trait` | `{ ptr, ptr }` data + vtable |
| `!` | `void` or `unreachable` depending on context |
| `()` | `void` |

### Layout rules

- Internal ABI: compiler chooses layout, may reorder fields, may use niches.
- Stable ABI: `repr(C)`/`frozen` only; layout is computed by a shared layout
  engine and verified by ABI tests.
- The layout engine is a single source of truth used by the interface hash, the
  ABI descriptor, the backend and the debugger.

## Function lowering

1. Create the LLVM function with the calling convention from the ABI layer.
2. Allocate stack slots for MIR locals (or use SSA values when promoted).
3. Lower basic blocks and phi nodes.
4. Lower calls, including indirect calls and closures.
5. Lower drops in reverse declaration order.
6. Lower panics/traps according to the panic strategy.
7. Attach debug locations.

### Example

Source:

```rust
pub fn add(a: i32, b: i32) -> i32 {
    a + b
}
```

Canonical IR (conceptual):

```text
fn add(a: i32, b: i32) -> i32 {
  entry:
    %0 = add a, b
    return %0
}
```

LLVM IR:

```llvm
define i32 @saq_example_math_add(i32 %a, i32 %b) {
entry:
  %0 = add i32 %a, %b
  ret i32 %0
}
```

The real backend emits this through `inkwell`/`llvm-sys`, not by string
concatenation. A textual golden test is still useful for review.

## Control flow

- `if`/`else` -> conditional branches.
- `match` -> switch on the discriminant + per-arm blocks; exhaustive matches
  remove the default branch.
- loops -> basic blocks with phi nodes.
- `return`/`break`/`continue` -> branches.
- panics -> `unreachable` after the panic call.

## Aggregates and ownership

- Small `Copy` aggregates pass by value.
- Large aggregates pass by pointer (sret) at the ABI boundary.
- Moves are compile-time; the backend sees explicit copy/drop operations from
  MIR.
- Drop glue is generated from MIR, not from LLVM's lifetime intrinsics.
- Borrowed references are `ptr` plus provenance assumptions enforced by the
  frontend; the backend does not need a borrow checker.

## Generics

- Internal monomorphization: one LLVM function per concrete instance, with a
  mangled symbol that includes the crate disambiguator.
- Stable boundary dictionary passing: one LLVM function, with a dictionary
  pointer as an extra argument.
- Concrete shims: exported symbols with fixed types; no downstream
  instantiation.

Duplicate monomorphizations across modules use `linkonce_odr` or a shared
internalization pass. The symbol mangling scheme must be stable.

## Async

Internal:

- lower `async fn` to a state machine struct + `poll` function;
- the executor calls `poll` through the internal ABI.

Stable boundary:

- lower to an opaque handle + `poll`/`cancel`/`destroy` functions;
- the state machine is allocated by the defining module (boxed or arena);
- the caller only sees the handle and the vtable.

The backend must never expose the state machine type in a stable ABI symbol.

## Effects

- Capability checks lower to calls into the runtime's effect context.
- One-shot handlers lower to a handler table lookup + indirect call.
- Effect IDs are constants with a stable numeric value.
- Multi-shot continuations are not lowered in v1.

## Debug info

- DWARF on Linux/macOS, CodeView/PDB on Windows.
- Every MIR instruction carries a source span; the backend emits
  `DILocation`.
- Compile unit paths are remapped to a stable prefix.
- macOS: emit `.dSYM` via `dsymutil` and cache it as a separate artifact.
- Split DWARF is an option for large projects.

## Target machine

```text
TargetMachine
  triple
  CPU
  features
  relocation model
  code model
  optimization level
```

All of these are `ActionKey` inputs. A backend invocation with a different
target machine is a different action.

## Object emission and linking

- Emit relocatable object files (`.o`), not assembly.
- Use the platform linker (`ld64`/`ld`, `ld.lld`, `link.exe`).
- Static linking is the default for the stdlib in v1; dynamic linking is a
  later feature.
- Linker flags and version are part of the link action key.
- Incremental linking is a P3/P4 optimization; correctness first.

## Determinism checklist

- `SOURCE_DATE_EPOCH` fixed;
- debug paths remapped;
- no timestamps in archives;
- stable symbol ordering;
- deterministic `-frandom-seed`;
- no absolute build directory in the object;
- same LLVM version and target machine;
- reproducible `.dSYM` (strip UUIDs or normalize them).

## Testing

1. **IR golden tests**: source -> canonical IR -> expected LLVM IR text.
2. **Object tests**: emit an object, inspect symbols and sections.
3. **Link tests**: link two modules and run.
4. **ABI tests**: call across a stable boundary with every stable type.
5. **Debug tests**: break on a source line, inspect a local.
6. **Reproducibility**: build twice, compare bytes.
7. **Differential tests**: LLVM `-O0` vs interpreter for the executable subset.

## P2 milestones

| Milestone | Deliverable | Exit |
|---|---|---|
| P2a | canonical IR | serialized IR roundtrips; golden tests |
| P2b | LLVM hello world | `add` emits a valid object |
| P2c | control flow and aggregates | if/match/loops/structs work |
| P2d | calls and linking | two modules link and run |
| P2e | debug info | breakpoints and locals work |
| P2f | determinism | double-build byte equality |

## Risks

| Risk | Mitigation |
|---|---|
| LLVM version drift | pin `llvm-sys` version; feature-gate |
| `undef`/`poison` semantics leak | lower only defined operations; validate IR |
| debug info path leakage | remap paths; reproducibility tests |
| slow codegen | Cranelift fallback for debug/LSP builds later |
| cross-module inline vs stable ABI | internal LTO only; boundary stays opaque |
| macOS code signing | ad-hoc sign after linking; cache signatures |

## Status

- backend trait, options, target fields: implemented;
- deterministic stub backend: implemented and tested;
- textual LLVM IR lowering for scalars, structs, unit/scalar-payload enums,
  arrays and indexing, `for`/`while`/`loop`, methods, static traits, generics,
  matches, the `?` operator and print/exit: implemented and tested;
- object and executable emission through `clang -x ir`: implemented and tested;
- frontend → interface → ActionKey → LLVM IR → executable: wired through
  `saq build`, with local and server action caches;
- debug info, formal canonical IR serialization, ThinLTO and cross-version ABI
  lowering: pending.
