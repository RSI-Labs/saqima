# 05 — Stable Module ABI

## The central decision

Saqima has **two ABIs**:

| ABI | Stability | Used for | Allows |
|---|---|---|---|
| **Internal ABI** | unstable | within one build graph and one compiler fingerprint | monomorphization, cross-module inline, state-machine async, `repr(Saqima)` |
| **Stable ABI** | versioned and frozen | across repos, compiler versions and dynamic boundaries | `repr(C)` types, opaque handles, explicit vtables, async handles |

The stable ABI is deliberately small. Most code never touches it. The compiler
uses the internal ABI by default and lowers to the stable ABI only at declared
boundaries (`#[abi(stable)]`, `extern "saqima"`, plugin interfaces, package
binary exports).

This is the answer to the draft's "Stable Module ABI" thesis: stability is a
property of a **boundary**, not of every function.

## Four layers

| Layer | Responsibility |
|---|---|
| Language Interface | source-level types, signatures, effects, generics |
| Module ABI | calling conventions, data layout, ownership transfer |
| Runtime ABI | allocator, tasks, errors, effects, scheduler |
| Platform ABI | OS and CPU conventions |

A module can be compatible at one layer and incompatible at another. The
compatibility manifest records all four.

## Debug information is not ABI

Debug info is an internal, non-semantic artifact. It may contain absolute source
paths, function symbols and local variable names, and it changes when formatting
or a private helper changes. It MUST NOT be part of an interface hash, stable
module ABI digest or compatibility decision.

Debug builds attach a `DebugMap` derived from the checked program to
`CodegenOptions`; the map is part of the codegen/action cache key but not the
canonical IR identity. A consumer of a stable ABI can ignore DWARF entirely.
On macOS the linker/debugger artifact is a `dSYM` bundle next to the executable
(`<executable>.dSYM`), not a stable ABI file.

## The stable boundary subset

### Allowed

- fixed-width integers, `bool`, `f32`, `f64`, `char` (as `u32`);
- raw pointers and `usize`/`isize`;
- `#[repr(C)]` structs and unions with explicit field order;
- `#[repr(C)]` enums with explicit discriminants;
- `#[repr(frozen)]` Saqima structs whose layout is frozen by the interface;
- opaque handles (`*mut Opaque`) with lifecycle functions;
- slices as `(ptr, len)`;
- explicit vtables (data pointer + table pointer);
- `Result`-like status codes with out-parameters;
- async operation handles with `poll`/`cancel`/`destroy`.

### Forbidden at the boundary

- compiler-private layouts (`repr(Saqima)`);
- async state machines;
- closure environments;
- monomorphized generic symbols as required dependencies;
- implicit drop glue;
- unwinding across the boundary;
- trait objects whose vtable layout is compiler-defined (the internal
  `{ data, vtable }` fat pointer is not a stable-boundary representation);
- `String`/`Vec`/`HashMap` layouts that can change with the stdlib.

Rich types cross as opaque handles. A `String` crosses as `(ptr, len)` plus an
explicit destructor exported by the owning module, or as an opaque `SaqimaString`
handle.

## The `.smi` interface

Every compiled module produces an immutable `.smi` artifact.

```text
ModuleInterface
  format_version
  module
  language_edition
  module_abi_version
  runtime_abi_requirements
  dependencies[]        (path, optional interface hash)
  imports[]
  items[]
    Struct { name, layout, generics, fields }
    Enum { name, generics, variants }
    Function { name, signature, is_async, generics, params, ret, effects }
    Trait { name, generics, supertraits, assoc_types, methods }
    Effect { name, methods }
    Impl { trait_path, self_ty, methods }
    Const { name, ty }
    TypeAlias { name, ty }
```

v0 encodes this as canonical JSON. The binary encoding is a later change; the
identity is already stable because `interface_hash()` hashes the canonicalized
model, not the bytes.

### Interface hash

```text
InterfaceHash = BLAKE3(canonical_json(canonicalized(ModuleInterface)))
```

Canonicalization:

- sort items by kind and name;
- sort dependencies and imports;
- sort runtime requirements;
- preserve field order, variant order, parameter order and generic bounds.

The interface hash is the downstream invalidation key. The implementation hash
adds private bodies and codegen inputs.

## Function ABI descriptor

```text
FunctionAbi
  symbol
  convention        C | SaqimaInternal | SaqimaStable
  params[]          StableType
  ret               StableType
  ownership         Copy | Transfer | BorrowShared | BorrowMut | OpaqueHandle | RuntimeOwned
  error             None | StatusCode | ResultStorage | Trap
  is_async
```

Rules:

- `symbol` is stable and globally unique for exported functions.
- `convention = SaqimaStable` means the frozen calling convention.
- Ownership is explicit. A callee never frees memory it does not own.
- Errors are status codes plus out-parameters; no compiler-specific unwinder.

## Memory ABI

- Allocation and deallocation functions are part of the runtime ABI.
- A module must not free memory allocated by another module unless the
  allocation contract explicitly permits it.
- The default is allocate-and-destroy through the originating module's exported
  lifecycle functions.
- References crossing the boundary are borrowed for the duration of the call
  unless the contract says otherwise.
- Handles are runtime-owned or caller-owned; the vtable says which.

## Generic ABI

Three strategies, selected per boundary:

1. **Concrete exported shims.** The defining module exports the specific
   instantiations it supports. Downstream links to those symbols. This is the
   most stable and the least flexible.
2. **Dictionary passing.** The caller passes a type descriptor and witness
   table. The generic body is compiled once in the defining module. Stable, with
   indirection cost.
3. **Type erasure.** Opaque handles plus operations. Stable, but boxed.

Monomorphization is internal only. A public ABI must never require downstream
code to instantiate an upstream generic using compiler-private metadata.

## Async ABI

The state machine never crosses the boundary. The stable representation is an
operation handle.

```c
typedef struct SaqimaTask SaqimaTask;   // opaque

typedef enum {
    SAQIMA_PENDING = 0,
    SAQIMA_READY   = 1,
    SAQIMA_FAILED  = 2,
    SAQIMA_CANCELLED = 3
} SaqimaPoll;

typedef struct {
    SaqimaPoll (*poll)(SaqimaTask*, const SaqimaWaker*);
    void       (*cancel)(SaqimaTask*);
    void       (*destroy)(SaqimaTask*);
} SaqimaTaskVTable;

extern "C" SaqimaTask* saq_example_hello_fetch(SaqimaStr url);
```

`SaqimaWaker` is `{ data: *const void, vtable: *const SaqimaWakerVTable }`, with
`clone`, `wake`, `wake_by_ref` and `drop` operations. The layout is frozen and
versioned.

### Callback alternative

For FFI and cross-runtime boundaries, the simpler contract is:

```c
typedef void (*SaqimaCompletion)(
    void* ctx, SaqimaStatus status, SaqimaResult* result);

extern "C" SaqimaCancelHandle
saq_example_fetch_async(SaqimaStr url, SaqimaCompletion cb, void* ctx);
```

The defining module owns the task and invokes the callback. The caller does not
need to share a waker or executor. This is the recommended ABI for C interop.

### Runtime requirements

An async artifact declares its runtime capability, for example
`async-runtime-v1`. The loader refuses to run an artifact whose runtime
capability is not provided. This prevents the Rust ecosystem's "two runtimes,
incompatible wakers" failure mode.

The internal v0 executor is a work-stealing pool: local deques, stealing from
other workers, a global queue for tasks spawned outside a worker, and a global
shutdown. The task handle is opaque; moving a task between worker threads does
not change the async ABI.

## Effect ABI

Effects are capabilities plus handlers.

```text
EffectContext
  capabilities: set<EffectId>
  handlers: map<EffectId, HandlerRef>
  cancellation: CancellationToken
```

- Effect IDs are stable within a namespace and versioned.
- A handler is a versioned service interface (vtable + context).
- The ABI defines lookup, invocation, error propagation, cancellation, handler
  lifetime, reentrancy and thread-safety.
- Public function effect signatures are part of `InterfaceHash`.
- The v0 handler stack is **thread-local**: each OS thread/task starts with an
  empty stack. Handlers installed by a parent thread are not inherited.
- A spawned task must install the handlers it needs inside the task; `spawn`
  rejects functions whose declared effects are unhandled.
- Handler frames are scoped and popped by `handle`; cancellation joins the
  worker before destroying its state.
- v0 supports one-shot handlers plus stackful multi-shot continuations. A
  multi-shot `handle` body runs on its own fiber stack; an effect operation
  yields to the handler and `resume(value)` restores an immutable snapshot of
  the fiber (stack plus platform context) with `value` as the operation result.
- The snapshot is taken at the operation call site, so an effect can cross
  function and module boundaries inside one executable. Handlers may resume the
  same snapshot repeatedly.
- Operation parameters/results and the handle body are scalar values; aggregates
  and 128-bit integers are not yet in the continuation ABI. An operation has at
  most four parameters.
- The fiber/continuation context is compiler internal (`runtime/multishot.c`)
  and is not a stable cross-version continuation ABI. A versioned protocol for
  continuations that escape their handle or cross a dynamic boundary remains
  future work.

## FFI

v0 supports C ABI **declarations** and calls:

```rust
#[ffi(C)]
extern "C" fn abs(value: i32) -> i32;

fn main() -> i32 { abs(-42) }
```

The parser accepts `extern "C" fn name(...) -> T;` and `#[ffi(C)]`. The
checker validates the ABI and type surface before codegen:

- only `C` is accepted (`SAQ1029` for other ABIs);
- no generics, async, effects, `self` or mutable parameters;
- parameters and return values must be C ABI safe: 8/16/32/64-bit integers,
  `usize`/`isize`, `f32`/`f64`, raw pointers and references;
- `bool`, `char`, `String`, arrays, structs, enums and 128-bit integers are
  rejected (`SAQ1029`).

Codegen emits `declare <ret> @name(<params>)` and calls the raw unmangled C
symbol. The system linker (through clang) resolves libc and other linked
libraries; the `abs` test exercises this path. C ABI definitions with a Saqima
body are rejected for now: declare the function and provide it from C.

Not implemented yet: C header parsing, variadics, callbacks/function pointers,
custom `--link` libraries, C-exported Saqima definitions, ownership/safety
contracts and the `unsafe` boundary.

## Compatibility and versioning

Independent versions:

1. language edition;
2. module ABI;
3. runtime ABI;
4. interface format;
5. canonical IR;
6. artifact container;
7. compiler version;
8. standard library version.

An artifact manifest records:

```text
ArtifactManifest
  language_edition
  module_abi_version
  runtime_abi_requirements
  target_triple
  cpu_features
  sdk_version
  deployment_target
  interface_format_version
  canonical_ir_version
  compiler_fingerprint
  dependency_abi_hashes
  build_input_hash
  artifact_content_hash
```

The loader checks compatibility before execution. It rejects mismatches; it never
"best-effort" links them.

### v1 policy

- Same compiler fingerprint: full sharing.
- Different compiler fingerprint: only the frozen boundary subset is eligible.
- ABI major mismatch: reject.
- Target mismatch: reject.
- Missing runtime capability: reject.
- Missing dependency: reject.

Cross-compiler-version sharing is a P6 feature, not a v1 requirement. This is a
deliberate reduction of risk.

## Conformance

The ABI conformance suite must test:

- primitive sizes and alignments;
- struct offsets and padding;
- enum discriminants;
- calling conventions for each supported target;
- ownership transfer and destruction;
- status/error propagation;
- async poll/cancel/destroy;
- effect handler invocation;
- generic dictionary passing and concrete shims;
- C interop;
- compatibility rejection for every mismatch class.

Tests compile modules with multiple compiler versions, link all compatible
pairs, and run the result. Source-level compilation is not enough.

## Open issues

1. **Async drop.** Cancelled/completed task state machines are destroyed by the
   runtime, including outstanding tasks at executor shutdown. `impl Drop` with
   `async fn drop(&mut self)` is supported for owned async-function parameters;
   the generated drop state machine runs on `cancel`, `await` cleanup and
   executor shutdown. Initialization/move flags cover owned parameters,
   locals and results. The async-drop ABI is internal (not a stable boundary).
2. **Cross-version metadata.** The interface format must be stable before
   cross-version type checking is possible.
3. **Trait object layout.** Freeze it or require explicit vtables.
4. **Unwinding.** v1 uses abort at the stable boundary or catches into status.
5. **LTO.** Cross-module LTO is not compatible with a frozen boundary; it is an
   internal, same-fingerprint optimization. `--thin-lto` implements the internal
   bitcode/summary path; it must not be used across a stable boundary.
6. **Windows.** SEH and calling conventions need a separate target ABI chapter.
