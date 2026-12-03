# 18 — LLVM Backend

## Position in the pipeline

```text
typed HIR -> CanonicalModule { metadata + IrProgram } -> LLVM IR -> clang -> executable
```

`CanonicalModule` carries a structured, span-free `IrProgram` (functions, locals,
expressions, patterns, layouts, trait/effect tables). The LLVM emitter consumes
that program directly. It never reads `TypedProgram`, `TypedExpr` or typed HIR.

The v0 crate `saqima-codegen-llvm` defines the backend trait, codegen options and
target fields, and contains a working textual LLVM IR backend plus a
deterministic stub used by cache tests. `emit_llvm_ir(TypedProgram, ..)` remains
as a convenience wrapper: it projects to canonical IR and then calls
`emit_llvm_ir_from_canonical`; every production call path goes through the
IR-native entry.

## IR-native entry point

```rust
pub fn emit_llvm_ir_from_canonical(
    module: &CanonicalModule,
    options: &CodegenOptions,
) -> Result<String, CodegenError> {
    let mut emitter = Emitter::new(&module.program, options);
    emitter.emit_module()
}
```

`IrProgram` mirrors the executable typed subset but:

- has no source spans, so formatting and file position cannot change the IR;
- uses stable local IDs and canonical maps;
- is serialized as part of `CanonicalModule` and versioned by
  `CANONICAL_IR_VERSION`;
- is what the driver's codegen cache hashes and the backend lowers.

The wrapper for legacy callers is intentionally thin:

```rust
let canonical = CanonicalModule::from_typed(program);
emit_llvm_ir_from_canonical(&canonical, options)
```

## Backend contract

`CodegenBackend` is the object-backend boundary used by cache tests and future
LLVM library integration. The current textual LLVM path uses
`emit_llvm_ir_from_canonical`; both are driven by canonical IR.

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

### Function values and indirect calls

Plain function pointers are supported end to end:

- `fn(T) -> U` lowers to LLVM `ptr`;
- a function name in value position (`Expr::Path` resolving to a function)
  becomes an LLVM function constant (`@symbol`);
- calls whose callee is not a named function are typed as `IndirectCall` in HIR
  and IR, evaluated to a `ptr` value and lowered as
  `call <ret> <callee>(<args>)`;
- fields and struct payloads may hold function pointers (including generic
  structs such as `collections::Pipeline<T>`).

Generic function values are monomorphized at their use site: the expected
`fn(...)` type fixes the type arguments, the resolver queues a concrete body,
and the value is the address of that local specialization. Async function
values point at a generated `__saq_async_value_*` wrapper around the concrete
`_create/_poll/_result/_destroy` pair; the wrapper uses the existing blocking
bridge, so an indirect call returns the declared result type.

Closures lower to a private record plus a private function. For
`|x: i32| -> i32 { x + base }` capturing `base: i32`:

```text
%struct.__saq_closure_10 = type { ptr, i32 }
define i32 @saq_demo___saq_closure_10_call(i32 %cap0, i32 %x) { ... }
```

The record is initialized with the function constant and one field per
captured local (by value). Calling a closure bound with `let` stores the record
in a temporary, loads `code`, extracts the captured fields in order, appends the
call arguments and emits an indirect `call`. A non-capturing closure with an
expected `fn(...)` type is emitted as a function constant directly. Non-capture
closures can therefore feed `map`/`filter`; capturing closures cannot be used
where a `fn(...)` value is expected.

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

The current backend emits this text itself and passes it to `clang -x ir`.
`clang` performs validation, optimization and object/executable emission. An
`inkwell`/`llvm-sys` object backend remains an alternative path behind the same
canonical IR boundary.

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

### Task runtime

`spawn(work(args))` lowers to:

1. `work_create(args)` allocates the state machine;
2. `saq_task_spawn(state, work_poll, work_result, work_destroy)` allocates a task
   handle and starts a pthread;
3. the thread polls until ready or cancelled;
4. `await task` joins, calls the result function through the handle and destroys;
5. `cancel(task)` sets the cancel flag, joins, destroys the state and frees the
   handle.

The handle layout is internal (`pthread_t`, state, poll, result, destroy,
cancel, joined). The runtime definitions are emitted once per executable.
`CodegenOptions.task_runtime` mirrors `effect_runtime`; project builds enable it
only in the module containing `main`.

## C FFI

A C declaration in canonical IR is:

```text
ffi_functions:
  "abs" -> FnSig { params: [i32], ret: i32 }
```

Codegen emits a raw declaration, using the C ABI type mapping:

```llvm
declare i32 @abs(i32)
```

Calls are emitted as `call i32 @abs(i32 %arg)`. `symbol()` special-cases the
`__c` module sentinel to avoid Saqima name mangling. The checker has already
restricted the signature to ABI-safe scalars and pointers, so the backend does
not need to lower structs, enums, `String` or `bool` across the boundary.

The final clang/link step resolves the symbol against libc or any library the
caller links. The current CLI has no custom `-l`/framework flag, and C ABI
definitions with a Saqima body are rejected; declarations plus calls are the
supported v0 surface.

## Effects

- Capability checks lower to calls into the runtime's effect context.
- One-shot handlers lower to a handler table lookup + indirect call.
- Effect IDs are constants with a stable numeric value.
- A multi-shot handle body is emitted as an internal function
  `(env, hctx, vtable)` and runs on a fiber from `runtime/multishot.c`.
- Every operation emits `saq_multishot_matches(effect_id, depth)`; a match
  calls `saq_fiber_effect` and yields, otherwise the normal handler stack path
  runs. `resume` calls `saq_resume`. Snapshots are stack + `ucontext` (and the
  macOS `mcontext`) copies and are never mutated, so they can be resumed many
  times.
- An async `?` on `Err` stores the function's `Result` into the task result
  slot, sets the result flag, pops catch frames and finishes the poll instead
  of emitting a synchronous `ret`.
- Enum payload sizing uses `enum_payload_layout` recursively, so enums may be
  payloads of structs/enums and async state. `i128`/`u128` are 16-byte aligned;
  the emitted enum payload field is `[N x i8]`, `[N x i64]` or `[N x i128]`
  depending on the payload alignment, with the payload base at byte 8 when the
  alignment is at most 4 and at the alignment boundary otherwise.
- `match` emits a test block for every arm and a separate body block; the
  previous arm's mismatch branch targets the next test block. This keeps 3+
  variant matches correct in both synchronous and async lowering. Pattern
  checks and bindings recurse: nested enum tags, struct fields, integer/bool
  subpatterns and `..` are lowered to computed GEP offsets; a failed nested
  test branches to the next arm. Top-level struct patterns and `&Struct`
  scrutinees are supported.
- Or-patterns (`A | B`) test alternatives in order and branch to the arm body
  on the first match or to the next arm when all fail. Pattern checks bind
  while they run, so the matched alternative's bindings are stored along its
  success path; alternatives share the same locals.
- Match guards are evaluated after the pattern bindings: a true guard enters
  the arm body, a false guard branches to the next arm's test. A catch-all arm
  with a guard does not terminate the arm chain. In async functions the match
  scrutinee lives in a task-state slot, so guards may `await` and the remaining
  arms still see the scrutinee after a resume.
- Iterator views (`VecIter<T>`, `QueueIter<T>`, `Pipeline<T>`) carry an owner
  reference field in their struct layout; the borrow lifetime is compile-time
  only and disappears in LLVM IR.
- Higher-ranked binders (`for<'a> fn(...)`, `where for<'a> ...`) are erased
  with the rest of the lifetime information; the lowered function-pointer type
  is the same `ptr`.
- Struct invariants are emitted as runtime boolean checks after the struct
  fields are stored and after direct assignments; `self` is mapped to the
  constructed/assigned struct slot and a failed check calls the normal panic
  handler. For generic structs the invariant expression is substituted with the
  concrete `type_args` at each construction/assignment site before lowering.
  Tuple struct fields are stored/loaded by their numeric index; `self.0`
  lowers exactly like a named field.
- Async contracts: `requires` is emitted in the poll's initial-state block
  (before the first body statement), so it runs once per task; `ensures` is
  emitted at the async return path and after the function tail, using the same
  `contract_result` slot. The slot is excluded from async drop bits because it
  aliases the value later transferred to the task result.
- `#[ffi(C)] pub extern "C" fn` definitions emit an unmangled C wrapper
  `define <ret> @<name>(...)` that calls the internal mangled symbol; exported
  definitions use only C-safe scalar/pointer types and `main` cannot be
  exported.
- C callback/function-pointer parameters and returns lower as `ptr`. A Saqima
  function value passed to C is the address of its internal function (or an
  async/value wrapper); C-returned pointers flow through the ordinary
  `IndirectCall` lowering.
- Variadic C declarations emit `declare <ret> @name(fixed..., ...)`; calls use
  the explicit `(fixed..., ...)` function type. `i8`/`i16` are sign-extended to
  `i32`, `u8`/`u16` zero-extended to `i32`, and `f32` extended to `f64` for the
  variable arguments.
- Unsafe blocks and `unsafe fn` have no runtime representation; they are
  enforced entirely by the type checker and lowered as ordinary blocks.
- `Box<T>` lowers to `ptr`. `box_new` allocates `sizeof(T)`, stores the value
  and panics through the configured strategy on allocation failure;
  `box_get` loads through a `&Box<T>` slot, `box_take` loads then frees the
  allocation, and `box_free` frees it. Un-moved `Box` locals/fields use the
  drop-plan machinery: at scope exit/return codegen loads the pointer, drops
  the pointee when needed, then calls `saq_dealloc`. `box_get` results are
  tracked as aliases and excluded from automatic drop.
- Struct and enum layout use an active-key stack; an unboxed cycle fails with
  `direct recursive <kind> ...; wrap the field in Box<T>` instead of recursing
  until the compiler stack overflows.
- `timer_sleep_ms(ms)` is an implicit async suspension; `.await` is accepted
  but not required. Codegen counts bare calls as await sites, creates a timer
  with `saq_timer_after_ns`, stores its handle in the await child slot, calls
  `saq_task_park_timer` and returns `2` (parked). The timer thread wakes the
  task; the resume branch frees the timer and continues. Synchronous calls are
  rejected by the checker, and the backend has no blocking lower path.
- The runtime C file is compiled by clang and linked with the emitted IR once
  per executable. It is internal, not a stable ABI.

## Debug info

Debug builds (`-O0` / `saq build --optimization debug`) attach a
`DebugMap { file, functions: name -> line }` to `CodegenOptions`. The emitter
produces:

```text
!DICompileUnit / !DIFile / !DIBasicType / !DISubprogram
!DILocalVariable + #dbg_declare for every local
!DILocation for function entry and body lines
!llvm.dbg.cu and !llvm.module.flags
```

- Function entry/prologue use `DISubprogram.line`. A `DebugMap.statements`
  table gives each statement its own source line; the emitter attaches a
  `DILocation` to the instruction range of every statement.
- Async poll bodies use `DebugMap.awaits`: every non-task `await` gets its own
  source line, so a breakpoint lands on the await rather than only the function
  prologue. `create`/`destroy` helpers map to the declaration line to avoid
  colliding with await lines in the poll body.
- `#dbg_declare` debug records (LLVM 18+) replace the legacy intrinsic.
- Types are emitted for primitives, pointers/references, arrays, structs,
  enums, `dyn` objects, tasks and type parameters. Struct field/array element
  member metadata is intentionally shallow in v0.
- Debug metadata is emitted only when `debug_map` is present; `debug_info`
  without a map still emits unlocated IR.
- The debug map participates in codegen/object/link keys, not canonical IR.

macOS specifics:

- `clang -g` compiles module objects with DWARF; `ld64` stores a debug map.
- Unchanged modules are merged with `clang -r` before the final link so the
  linker keeps `OSO` stabs for them.
- Runtime C files are compiled with `-g0` so dsymutil does not require their
  temporary objects.
- `dsymutil <exe> -o <exe>.dSYM` runs while module objects still exist.
  The final executable keeps only a debug map; LLDB reads DWARF from the dSYM.
- Frame/local values are visible through `frame variable`; `dwarf` variable
  locations use frame-base offsets under `-O0`.

### Panic strategy

`CodegenOptions.panic_abort` (CLI `--panic abort|unwind`) changes the `panic`
lowering:

- unwind: calls `saq_panic`, caught by `saq_panic_guard`, `saq_panic_guard_void`
  or `task_poll_guarded`; exit code 101;
- abort: calls `saq_panic_abort`, which prints and aborts (SIGABRT).

### Allocator

`CodegenOptions.allocator` carries `AllocatorMode` (`System` or `Tracking`) and
an optional `fail_after` limit. The generated `@main` calls
`saq_allocator_configure(i32 mode, i64 fail_after)` before the entry function.
Allocation builtins lower to `saq_alloc`/`saq_dealloc`/`saq_realloc`, with raw
handles passed as `i64`; arena builtins call the `saq_arena_*` runtime table.
`ptr_store_i32`/`ptr_load_i32` lower through `inttoptr` to direct LLVM
`store`/`load` instructions. The indexed forms
`ptr_store_i32_at`/`ptr_load_i32_at` lower to an `inttoptr` base plus an
`inbounds getelementptr`, which gives LLVM usable array-bounds/addressing
information and enables vectorization. They are unsafe raw accesses; the
pointer must be non-null and properly aligned, like a Rust raw-pointer
dereference.

Small private leaf functions (no calls, no contracts, non-public, non-async,
and at most 512 IR nodes) are emitted with `alwaysinline`. This keeps hot
helpers such as hash rounds and buffer accessors visible to LLVM's loop
vectorizer instead of relying on source-level manual inlining. `release`
selects `-O3`; `o2` remains available for users who want the older profile.

### Generic vectors

`std.collections::Vec<T>` is a `{ u64 }` handle wrapper around the runtime's
`saq_vec` (element size, length, capacity, byte buffer). Builtins lower as:

- `vec_new()` allocates with the LLVM size of `T` and builds the wrapper struct;
- `vec_push`/`vec_set` copy the value through a stack slot;
- `vec_get`/`vec_pop` write into a zero-initialized `T` slot and load it;
- `for value in &vec` extracts the handle, reads `saq_vec_len`, and loads each
  element through `saq_vec_get_ptr`.

The runtime uses `saq_alloc`/`saq_realloc`/`saq_dealloc`, so tracking mode
accounts for the wrapper and backing buffer. Iteration is synchronous; async
`for` over `Vec<T>` is not lowered yet.

### Catch lowering

`catch { body } with message { handler }` is lowered inline in the current
function:

- a 512-byte, 16-aligned `jmp_buf` is allocated and `@setjmp` is called with
  the `returns_twice` attribute;
- the body branch calls `saq_panic_push_frame(buffer)` and runs the body;
  normal completion calls `saq_panic_pop_frame()` and stores the value;
- the handler branch (reached by `longjmp`) pops the frame, loads
  `saq_panic_message()`, stores it into the handler parameter slot and runs the
  handler;
- both branches store into one result slot and continue after the merge label.

Async catch uses task-state `catch_state`/`catch_result` locals:

- the poll prologue checks each catch phase; if phase `1` (body active), it
  allocates a fresh `jmp_buf`, calls `@setjmp`, branches to the catch handler on
  a nonzero return and otherwise pushes the frame;
- every async suspension/return pops the active catch frames before `ret`;
- catch entry does the same prologue inline, stores phase `1`, runs the body,
  and on normal completion pops, stores the result and sets phase `3`;
- the handler label pops the body frame, stores phase `2`, binds
  `saq_panic_message()`, and runs the handler (which may await);
- nested catches push multiple frames; a panic reaches the innermost handler.

Early exits emit frame pops using a static catch-depth counter:

- `return` and `?` pop every active catch frame before `ret`;
- `break`/`continue` pop frames inside the target loop; loops record the catch
  depth at entry, so a loop inside the catch keeps its frame;
- async returns and suspensions use the same total depth.

The runtime keeps a thread-local stack of up to 64 frames, so nested catches
and worker-task guards compose. `saq_panic_abort` ignores frames.

### Debug containers

`CodegenOptions.debug_format` (CLI `--debug-format`) selects the container:

| Format | Flags / output | Host |
|---|---|---|
| `dwarf` | `-g`; dSYM on macOS | all hosts |
| `split-dwarf` | `-g -gsplit-dwarf`; `.dwo` copied next to the executable | ELF hosts |
| `pdb` | `-g -gcodeview`; link `-Wl,/DEBUG -Wl,/PDB:<exe>.pdb` | Windows |

Unsupported combinations fail before invoking the linker:

```text
$ saq build ... --debug-format split-dwarf     # on Mach-O
Error: unsupported code generation: split DWARF requires an ELF target;
       the host toolchain cannot emit .dwo

$ saq build ... --debug-format pdb             # on non-Windows
Error: unsupported code generation: PDB debug information requires a
       Windows host/linker
```

The format is part of the action-key codegen flags and the project key, so
switching formats cannot restore a stale executable. Remote actions currently
accept only the default DWARF format.

`IrProgram` does not carry spans. `debug_map_from_program` walks the typed
program in the same pre-order the emitter uses and records statement lines and
async await lines; the emitter consumes those tables by index. Statement-level
locations cover statements, while sub-expression locations inside one statement
share that statement's line. A formal `saqdbg` wrapper is implemented in
`crates/saqima-dbg`.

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
- Project builds cache one relocatable object per module under
  `<root>/project-modules/obj/<key>.o` and the emitted IR under
  `<root>/project-modules/ir/<key>.ll`.
- The IR key covers the canonical module (including the project body closure)
  plus `CodegenOptions`; the object key covers the emitted IR text plus
  `CodegenOptions`. An importer whose IR is unchanged after a private
  dependency edit has the same object key, so clang links the cached object
  without recompiling it.
- `link_object_files` links cached objects plus the multi-shot runtime C file.
- The project linker caches the final executable by a link key over all module
  object hashes, `CodegenOptions` and compiler version. If nothing changed, the
  executable is copied from cache without invoking clang.
- If only some modules changed, unchanged objects are merged once into a
  cached relocatable bundle with `clang -r` (under
  `<root>/project-modules/bundles/<key>.o`). The final link receives that
  bundle plus only the changed module objects; repeated edits reuse the same
  bundle. The final static link still reads the bundle (native linkers cannot
  patch a static executable incrementally), but codegen and object compilation
  are limited to changed modules.
- Linker version/flags are not yet part of a separate key beyond
  `CodegenOptions` and the compiler version; bundles have no GC yet.

### ThinLTO

`--thin-lto` / `CodegenOptions.thin_lto` enables an optional internal ThinLTO
path:

- `compile_ir_text_to_object` adds `-flto=thin`; each cached object is an LLVM
  bitcode wrapper (on macOS `file` reports `LLVM bitcode, wrapper`) containing
  the module's ThinLTO summary.
- Runtime C files are compiled with `-flto=thin` too, so the final link has a
  complete bitcode graph.
- `link_object_files` and `link_llvm_ir` add `-flto=thin`; libLTO performs
  summary-based cross-module import/optimization and produces the native
  executable.
- ThinLTO objects are cached by the same object key as native objects; the
  `thin_lto` bit is serialized into `CodegenOptions` and therefore into IR,
  object, link and project action identities.
- On an incremental project build, unchanged objects are reused. Any changed
  module triggers a full ThinLTO link of all bitcode objects; the native
  `clang -r` bundle path is deliberately skipped because merging bitcode into
  a native relocatable object would lose the summaries. The link report uses
  `mode=thin-lto`; an unchanged object set still reuses the cached executable
  (`mode=reused`).
- Stable-boundary rules are unchanged: ThinLTO is internal, requires a matching
  compiler fingerprint, and is not part of the stable ABI.

#### Persisted ThinLTO index

Project builds persist a canonical JSON index next to the bitcode objects:

```text
<module-cache>/thinlto/<index-digest>.json
```

Each `ThinLtoModule` records:

```text
module           logical module name
object_hash      BLAKE3 digest of the bitcode bytes (CAS identity)
cache_key        local project-object-cache key
interface_hash   public interface identity
exports          fn/type names from the interface
dependencies     imported module paths
```

The index also records schema version, target, optimization, compiler
fingerprint/version, and a `digest` over the canonical index body. Loading
rejects an unsupported schema, unsorted/duplicate modules, zero object hashes,
and a digest that does not match the body. The index does not duplicate bitcode;
the summaries remain inside each LLVM bitcode wrapper.

#### Distributed link and import

```text
saq lto-index examples/project --optimization release   --root /tmp/lto-root --output /tmp/lto-index.json   [--server http://127.0.0.1:7878]

saq lto-link /tmp/lto-index.json --root /tmp/lto-root   --output /tmp/lto-bin [--server http://127.0.0.1:7878]
```

`lto-index` builds the project with ThinLTO, writes the index, and with
`--server` uploads every bitcode object and the index body to the Global Manager
CAS under their content digests. `lto-link`:

1. loads and validates the index;
2. resolves each module to its local object-cache path;
3. for missing objects, fetches them from the CAS by `object_hash`, verifies the
   BLAKE3 digest before writing, and then links;
4. rechecks target, optimization and compiler fingerprint against the current
   link environment.

Deleting `<root>/project-modules/obj` after `lto-index --server` and running
`lto-link --server` therefore reconstructs the bitcode graph on another
checkout, links it with `-flto=thin`, and produces the same executable.

Negative cases fail closed:

- a tampered index body changes `digest` and fails validation;
- an index entry with a modified `object_hash` fails validation;
- a missing object without `--server` fails with `is missing at ...`;
- an imported object whose bytes do not hash to `object_hash` is rejected
  before it is written or linked;
- target, optimization or compiler-fingerprint mismatches are rejected before
  clang runs;
- a schema-version mismatch or corrupt JSON is rejected on load.

Current limits: ThinLTO requires `-O1` or higher and is unavailable on the
debug/O0 path. The index is JSON, not a binary format. Every ThinLTO link still
passes all bitcode objects to libLTO; the index makes the object set portable
across machines but does not make the native link itself incremental. Remote
action execution still uses native object output, not ThinLTO.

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

1. **IR-native codegen**: `canonical_ir_emits_and_runs` builds a program only
   from `CanonicalModule`, emits LLVM IR and runs the executable.
2. **JSON roundtrip**: `canonical_ir_roundtrips_through_json` proves the
   structured program survives serialization and still lowers.
3. **Negative codegen**: `canonical_ir_rejects_error_nodes` proves an invalid
   canonical node fails closed instead of producing wrong code.
4. **Link tests**: `links_two_canonical_modules` links a library module and an
   application module, both emitted from canonical IR, and runs the result.
5. **Negative link**: `linking_without_an_external_declaration_fails` checks the
   missing-symbol failure path.
6. **Driver IR-only path**: `codegen_uses_canonical_ir_without_typed_hir` removes
   `CheckOutput.typed` and still emits from `CanonicalModule`.
7. **Existing backend corpus**: scalars, structs, enums, arrays, loops, methods,
   traits, generics, dyn, effects, async, `?` and builtins.
8. **Reproducibility** and **debug info** remain planned.

The IR-native tests live in `crates/saqima-codegen-llvm/src/typed.rs`.

## P2 milestones

| Milestone | Deliverable | Exit |
|---|---|---|
| P2a | canonical IR | serialized IR roundtrips; golden tests — done (v7) |
| P2b | LLVM hello world | `add` emits a valid object — done |
| P2c | control flow and aggregates | if/match/loops/structs work — done |
| P2d | calls and linking | two modules link and run — done |
| P2e | debug info | breakpoints, locals, async helper source mapping and `saqima-state` pretty printer — done |
| P2f | determinism | double-build byte equality — pending |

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
- canonical IR v9 with structured `IrProgram`: implemented, serialized and
  consumed directly by the LLVM emitter;
- IR-native lowering for scalars, structs, enums (including struct/generic
  payloads and byte-buffer layouts), arrays, control flow, methods, traits,
  generics, multi-trait dyn/supertrait upcasting, associated-type projections and trait-object bindings, effects,
  async state machines, work-stealing spawned tasks/cancellation, C FFI calls,
  matches, `?` and builtins: implemented and tested through the IR path;
- object/executable emission and multi-module linking through `clang -x ir`:
  implemented and tested;
- frontend → interface → ActionKey → canonical IR → LLVM IR → executable: wired
  through `saq build`, project builds and the codegen query cache;
- A fully independent IR type system and the full cross-version conformance
  matrix: pending. DWARF/dSYM debug info, `saqdbg`, persisted/distributed
  ThinLTO, and stable-boundary old/current artifact linking are implemented.
