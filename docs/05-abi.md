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

## Allocator ABI

The runtime allocator boundary is the hook table:

```c
typedef void *(*saq_alloc_hook)(size_t);
typedef void (*saq_free_hook)(void *);
typedef void *(*saq_realloc_hook)(void *, size_t);
void saq_allocator_set_hooks(saq_alloc_hook, saq_free_hook, saq_realloc_hook);
```

Allocations returned to Saqima code must be released by the same configured
allocator. The language passes opaque `u64` handles across the stable boundary;
the executable's runtime owns the pointer representation. Tracking mode adds
a private header before the payload and therefore MUST NOT be mixed with
system-mode frees across allocator boundaries. Arena handles are owned by their
creating module and are released with `arena_reset`/`arena_free`.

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

The interface model can be encoded as canonical JSON or as a deterministic
length-prefixed binary `.smi` (`SMI1` magic). The identity is stable because
`interface_hash()` hashes the canonicalized model, not the bytes. Binary
decoding bounds strings/collections, validates metadata/hash consistency and
rejects trailing/truncated bytes.

Artifacts may be signed with Ed25519 over the binary body (excluding the
signature block). `saq interface ... --binary --sign-key key --publisher alice`
writes a signed binary artifact; `interface-check --require-signature` verifies
it before compatibility/typechecking. The signature is attached after the body,
so JSON-encoded signatures verify over the same payload.

`InterfaceArtifact::verify_signature_with_store` additionally requires the
publisher to exist in a durable `PublisherStore`, the embedded key to be pinned
to that account, and the key not to be revoked. The embedded public key is only
a hint; account state is the trust decision.

### Versioned `.smi` artifact

The file artifact wraps the interface in an explicit decoder envelope:

```text
InterfaceArtifact
  schema_version
  format_version + format_minor
  module_abi_version + module_abi_minor
  language_edition
  producer_version
  runtime_abi_requirements
  interface_hash            BLAKE3 of the embedded interface
  interface                 ModuleInterface
```

`InterfaceArtifact::decode_json` rejects:

- unknown envelope schema;
- envelope/interface format, ABI, edition or runtime metadata mismatch;
- a stored interface hash that differs from the embedded interface.

`InterfaceArtifact::check_compatibility(InterfaceHost)` then rejects format or
module-ABI major mismatches, future minors, unsupported language editions and
missing runtime capabilities. Older minors are accepted. Decode/gate happens
before any consumer parses signatures.

CLI:

```text
saq interface <source> --artifact module.smi
saq interface-check module.smi consumer.sqi [--json]
```

`interface-check` typechecks the consumer against the decoded public
functions/structs/enums. No private AST or producing compiler state is read.

### Async, effect and generic-dictionary contracts

The stable boundary records three contracts beyond ordinary exports:

```text
async_operations[]
  operation, poll_symbol, cancel_symbol, destroy_symbol,
  runtime_requirement, completion_ownership

effect_operations[]
  effect, operation, symbol, convention, params, ret, runtime_requirement

generic_dictionaries[]
  shim, trait_path, layout_version, convention, methods, constraints
```

- An async operation requires complete `poll`/`cancel`/`destroy` symbols and a
  runtime capability the host provides. The state machine itself never crosses
  the boundary.
- An effect operation must use `c`/`saqima_stable` and carry its runtime
  requirement (`effects`). Cross-compiler artifacts may not expose an
  effect under `saqima_internal`.
- A generic dictionary/shim has an explicit layout revision
  (`GENERIC_DICTIONARY_LAYOUT_VERSION = 1`) and a stable shim symbol. The host
  accepts only the layout revision it implements; a newer layout is rejected
  rather than guessed. Cross-compiler artifacts may not use an internal
  dictionary convention.

The admission report exposes `async-handle-abi`, `effect-abi` and
`generic-dictionary-abi` rules alongside version/target/runtime checks. A
matrix test runs a versioned old-compiler fixture against the current host,
newer-minor hosts and a same-compiler host, and rejects future layout,
incomplete effect symbols, duplicate effect operations, internal dictionary
conventions, duplicate shims and missing effect runtime capabilities.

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
  param_ownership[] per-parameter contracts (empty for legacy descriptors)
  safety            optional caller-obligation text
  error             None | StatusCode | ResultStorage | Trap
  is_async
```

Rules:

- `symbol` is stable and globally unique for exported functions.
- `convention = SaqimaStable` means the frozen calling convention.
- Ownership is explicit. A callee never frees memory it does not own.
- `param_ownership` records one contract per C parameter for annotated
  exports; `safety` records the caller obligations for unsafe or
  pointer-bearing exports.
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

v0 supports C ABI **declarations**, calls and **exported definitions**:

```rust
#[ffi(C)]
extern "C" fn abs(value: i32) -> i32;       // imported from C

#[ffi(C)]
pub extern "C" fn add(a: i32, b: i32) -> i32 { a + b }  // exported to C
```

The parser accepts `extern "C" fn name(...) -> T;`, `#[ffi(C)]` and
`#[ffi(C)] pub extern "C" fn name(...) -> T { ... }`. The checker validates the
ABI and type surface before codegen:

- only `C` is accepted (`SAQ1029` for other ABIs);
- no generics, async, effects, `self` or mutable parameters;
- parameters and return values must be C ABI safe: 8/16/32/64-bit integers,
  `usize`/`isize`, `f32`/`f64`, raw pointers, references, `String`/`str`
  (passed as C `char*`), `fn(...)` callbacks and `()`;
- `bool`, `char`, arrays, structs, enums and 128-bit integers are rejected
  (`SAQ1029`).

For declarations, codegen emits `declare <ret> @name(<params>)` and calls the
raw unmangled C symbol. The system linker (through clang) resolves libc and
other linked libraries; the `abs` test exercises this path.

For definitions with a body, the Saqima body keeps its internal mangled symbol
(`saq_<module>_<name>`) and codegen emits an unmangled C wrapper named after the
function:

```text
define i32 @add(i32 %arg0, i32 %arg1) {
  %result = call i32 @saq_demo_add(i32 %arg0, i32 %arg1)
  ret i32 %result
}
```

Exported definitions must be `pub` and use the same C-safe type surface as
declarations; generics, async, effects, `self`/`mut` parameters and `main` are
rejected (`SAQ1029`). C symbol names are the Saqima function names, so exported
names must be unique across the final link. C callers link the module object and
the runtime directly; the compiler's own Saqima callers continue to use the
mangled symbol.

C callbacks use ordinary `fn(...) -> T` types in FFI positions. The callback
signature must itself use C-safe scalar/pointer types; codegen lowers the
function pointer as `ptr`. A C ABI function whose parameters or return type
contain a callback must be declared `unsafe` (`SAQ1029` otherwise), and calls to
such a declaration still require an `unsafe` block when it is imported. Saqima
function values with the matching `fn` type can be passed as callbacks, and a
C-returned function pointer can be called through an indirect call. The type
system does not track callback provenance, so invoking a C-returned pointer is
not automatically an unsafe operation.

Variadic C declarations use `...` after at least one fixed parameter:

```rust
#[ffi(C)]
unsafe extern "C" fn printf(format: String, ...) -> i32;
```

They must be `unsafe` (`SAQ1029`) and must be declarations without a body.
Public variadic declarations round-trip through `.smi`: the signature string
contains `extern "C"`, `unsafe` and `...`, the imported `FnSig` is bound to the
raw C symbol (`module = "__c"`), and the importing module enforces the same
extra-argument safety checks. Extra arguments may use the same C-safe types;
codegen promotes `i8`/`i16` to `i32`, `u8`/`u16` to `i32`, and `f32` to `f64`
before the call, and emits an LLVM call with the explicit varargs function type
(for example `call i32 (ptr, ...) @printf(...)`). Other varargs are passed
according to their Saqima type.

## C export ownership and safety contracts

Exported C definitions must state how parameters and results cross the
boundary. The contract uses two attributes:

```rust
#[ffi(C)]
#[ownership(text = borrow_shared, ret = copy)]
#[safety("text must be a valid NUL-terminated UTF-8 string")]
pub extern "C" fn length(text: String) -> i32 { /* ... */ }

#[ffi(C)]
#[ownership(buffer = transfer, ret = copy)]
#[safety("buffer must come from the matching allocator")]
pub unsafe extern "C" fn release(buffer: *mut u8) -> i32 { /* ... */ }
```

`#[ownership(...)]` accepts `name = kind` entries for parameters (by name or
`argN`) and `ret`/`return`/`result` for the result. Kinds are:

- `copy` - trivial scalar or function-pointer value;
- `transfer` - ownership moves to the callee/returning module;
- `borrow_shared` - callee may read but not free or mutate;
- `borrow_mut` - callee has exclusive mutable access;
- `opaque_handle` - pointer whose pointee layout is private;
- `runtime_owned` - ownership is managed by the runtime lifecycle functions.

Rules enforced by the checker (`SAQ1029`):

- every non-copy parameter and result of an exported definition needs an
  explicit contract (scalars and function pointers default to `copy`);
- `copy` is rejected for `String`, references and pointers;
- `borrow_shared` requires `String`/`str`, `*const` or `&`;
- `borrow_mut` requires `*mut` or `&mut`;
- `transfer` requires an owning `String` or raw pointer;
- every unsafe or pointer-bearing export needs a non-empty
  `#[safety("...")]` caller obligation;
- unknown names, duplicate entries, empty safety text, and contracts on
  non-C functions are errors;
- declarations may omit the contract for compatibility with generated C header
  bindings, but supplied contracts are validated.

The contract is carried on `TypedFunction`, canonical IR and `FunctionAbi`
(`ownership` is the result contract, `param_ownership` is the parameter list,
`safety` is the caller obligation). Interface signatures append the same
attributes, so binary `.smi` artifacts preserve the metadata and
`externals_from_interface` reconstructs the `FnSig` contract. `saq header` emits it as a comment and uses
`borrow_shared` to force `const` pointer types:

```c
/* ownership: arg0=borrow_shared; return=copy; safety: text must be a valid NUL-terminated UTF-8 string */
int32_t length(const char * arg0);
```

## C headers

`saq header <file-or-project> [--output <file>]` type-checks the module/project
and emits a C header containing:

- prototypes for `#[ffi(C)] pub extern "C" fn` exported definitions, using the
  unmangled C symbol names;
- prototypes for `extern "C"`/`#[ffi(C)]` declarations, including variadic
  `...` declarations;
- `typedef`s for callback/function-pointer signatures, deduplicated by
  signature;
- `#include <stdint.h>`/`<stddef.h>`, an include guard derived from the module
  name, and an `extern "C"`/`#endif` guard for C++.

C-safe scalars map to fixed-width integer types, floats to `float`/`double`,
`String`/`str` to `const char *`, references/pointers to `const void *`/`void *`,
and callbacks to generated `saq_callback_N` typedefs. Function parameters are
named `arg0`, `arg1`, ... in the generated header; callers use the C ABI
directly. The header is implementation-facing: callback provenance and panic
behavior still follow the limitations described above; ownership and safety
metadata is emitted for annotated functions.

## C header import

`saq header-import <header.h> [--output <bindings.sqi>] [--module <name>]
[--strict] [-I <dir>] [-D <name>[=<value>]]` preprocesses an ABI-safe C header
and emits a Saqima module of `pub unsafe extern "C"` declarations. The
generated module can be imported like any other Saqima module; calls still
require `unsafe`.

The preprocessor implements:

- quoted includes relative to the including file and `-I` search directories,
  angle includes through `-I` and built-in `stddef.h`/`stdint.h`/`stdbool.h`
  support, include guards, `#pragma once` and canonical-path cycle detection;
- object-like and function-like macros, `#undef`, `-D` predefined macros,
  basic `#` stringification and `##` token pasting, recursive expansion with a
  depth limit;
- nested `#if`/`#ifdef`/`#ifndef`/`#elif`/`#else`/`#endif` with integer and
  boolean expression evaluation and `defined(...)`;
- `#error`, `#warning` and `#pragma once` handling;
- `typedef` resolution for scalar aliases, pointer aliases, chained aliases,
  function-pointer typedefs, aggregate typedefs used through pointers, and
  array typedefs in parameter position.

The importer:

- recognizes function prototypes with C scalar types, pointers, C strings,
  inline callback/function-pointer parameters, typedef aliases and an optional
  `...` variadic tail;
- maps LP64 C types (`int`, `unsigned`, `long`, `size_t`, fixed-width integer
  typedefs, `float`, `double`) to Saqima integers/floats, and `const char *`
  to `String`;
- emits `arg0`, `arg1`, ... parameter names and marks every declaration
  `unsafe`;
- skips structs/enums/unions by value, static/inline definitions and
  unsupported types. With `--strict`, any skipped function-like declaration is
  an error instead.

The generated bindings are ordinary source, so the project resolver and
`.smi` pipeline treat them as a normal module (including public variadic
declarations and callback signatures). This is a header preprocessor, not a C
compiler: the built-in system header set is intentionally small (headers such
as `stdio.h` must be supplied through `-I`), C++ templates and full C grammar
are out of scope, and complex macro operators beyond basic stringification and
token pasting are not supported.

Not implemented yet: custom `--link` libraries.

## Plugin ABI

The stable plugin ABI is language-neutral and versioned independently from the
module ABI (`PLUGIN_ABI_VERSION = 1`). A plugin is a shared library exporting
one descriptor symbol:

```text
saq_plugin_descriptor
```

The descriptor is a `#[repr(C)]` `SaqPluginDescriptorV1`:

```text
magic                 0x53415149504C5547 ("SAQIPLUG")
struct_size           size_of(SaqPluginDescriptorV1)
abi_version           1
name                  NUL-terminated UTF-8
version               NUL-terminated UTF-8
capabilities[]        required host capabilities
exports[]             SaqPluginExportV1 { name, symbol, abi_version, reserved }
init(host) -> int     required in v1; non-zero aborts loading
shutdown()            called once on unload / failed init
```

`SaqPluginHostV1` carries the host ABI version, a host name and the granted
capability strings. The runtime loader:

1. `dlopen`s the library and resolves `saq_plugin_descriptor`;
2. checks the magic, descriptor size and ABI version (`UnsupportedAbiVersion`,
   `InvalidMagic`, `TruncatedDescriptor`);
3. validates names, versions, capability syntax, duplicate capabilities and
   exports, C identifier symbols and export ABI versions;
4. verifies that every required capability is granted
   (`MissingCapability`);
5. resolves every named export symbol (`MissingSymbol`);
6. calls `init(&host)`; a non-zero status calls `shutdown` and unloads
   (`InitFailed`);
7. calls `shutdown` exactly once on explicit shutdown or drop.

Capabilities use the same normalized vocabulary as effects and package
manifests. A plugin is never initialized before its capability requirements
have been checked. Export entries are named C symbols: ABI v1 deliberately
does not encode typed signatures in the descriptor, so callers use the C
calling convention and the module/plugin documentation for argument types.

The ABI is implemented in `saqima-abi::plugin`; `saqima-runtime::plugin`
provides `PluginHost`, `load_plugin` and `LoadedPlugin`. Tests build real C
shared libraries, load them, call exports, and cover wrong ABI versions,
missing capabilities, missing exports and failing init hooks.

### Compiler-generated plugin packaging

A Saqima module can become a plugin by annotating one C-exported init function:

```sqi
#[plugin(
    name = "demo.plugin",
    version = "1.2.3",
    capabilities = "network,effects",
    shutdown = "plugin_shutdown"
)]
#[ffi(C)]
pub extern "C" fn plugin_init() -> i32 { 0 }

#[ffi(C)]
pub extern "C" fn plugin_shutdown() { }

#[ffi(C)]
pub extern "C" fn add(a: i32, b: i32) -> i32 { a + b }
```

The checker requires `#[ffi(C)]`, `pub`, a body, no parameters, `i32` return
and no async/generic/effects. `name` and `version` are required; capabilities
are normalized/validated; `shutdown` must name a `pub extern "C" fn name()`
export in the same module. Only one plugin init is allowed per module.

Codegen emits:

- `@saq_plugin_descriptor` with the ABI magic, version, name/version strings,
  capability array, export table and init/shutdown pointers;
- `@saq_plugin_capabilities` and `@saq_plugin_exports` constant arrays;
- an init wrapper with the stable `int (*)(const SaqPluginHostV1 *)` signature
  that calls the Saqima C export;
- all other `#[ffi(C)]` exports in the plugin export table.

The main wrapper is omitted for plugin modules, so the resulting LLVM module
can be linked as a shared library and loaded through `saqima-runtime::plugin`.
The end-to-end codegen test builds such a `.dylib`/`.so` and loads it with the
stable loader.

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
  module_abi_version + module_abi_minor
  runtime_abi_requirements
  target_triple / endianness / pointer_width
  cpu_features
  sdk_version
  deployment_target
  interface_format_version + interface_format_minor
  artifact_format_version
  canonical_ir_version
  compiler_version
  compiler_fingerprint
  dependency_abi_hashes
  build_input_hash
  artifact_content_hash
```

The loader checks compatibility before execution. It rejects mismatches; it never
"best-effort" links them.

### Version policy

`AbiHost` declares the ranges the loader understands:

```text
module_abi_version + module_abi_minor
interface_format_version + interface_format_minor
artifact_format_version
language_editions[]
target (triple, endianness, pointer width, CPU features)
runtime capabilities
available dependencies
compiler fingerprint/version
```

`check_artifact_compatibility` applies these rules:

- module ABI **major** must match;
- artifact module ABI **minor** must be `<=` host minor (older minors are
  accepted, future minors are rejected);
- interface format major must match and minor must be `<=` host minor;
- artifact container format must not be newer than the host;
- language edition must be in the host's supported set;
- target triple, endianness, pointer width and required CPU features must match;
- runtime requirements (including async operation runtime requirements) and
  dependencies must be available;
- async operations require complete poll/cancel/destroy symbols;
- **cross-compiler artifacts must export only stable symbols**. If the compiler
  fingerprint differs, any `SaqimaInternal` export is rejected.

Same compiler fingerprint keeps full sharing. Different fingerprints are
eligible only for the frozen boundary. ABI major mismatch, future minor, target
mismatch, missing runtime/dependency, internal export across compilers, and
incomplete async handles are all rejected. The loader never "best-effort"
links.

`saq abi <source> --check [--manifest-output FILE]` emits the current descriptor
and checks it. `saq abi-check <manifest.json> [--available-dependency NAME]...`
checks a stored artifact against the current host and reports every rule.

### Cross-version conformance suite

Fixtures under `crates/saqima-abi/fixtures/` encode artifacts from an older
compiler (`compiler_version = "0.0.9"`):

| Fixture | Expected |
|---|---|
| `v1-stable.json` | accepted across compilers; exports `old_add` with C convention |
| `v1-internal.json` | rejected across compilers (`InternalAbi`) |
| `v1-minor1-future.json` | rejected (`AbiMinor`) |
| `v2-major.json` | rejected (`AbiVersion`) |

The driver suite compiles a current Saqima module that calls
`extern "C" old_add`, links it with an LLVM-IR fixture representing the older
compiler artifact, and runs the executable (exit 42). A second link with a
missing stable symbol is rejected by the linker. This is a real cross-version
boundary link/run test, not only descriptor comparison.

## Target platform conformance

`TargetInfo::platform_abi()` maps the target triple to a platform family:

```text
x86_64 linux/macos       SystemV
aarch64 linux/macos      Aapcs64
x86_64 windows           WindowsX64
aarch64 windows          WindowsArm64
other                    Unknown
```

Stable admission adds a `target-platform-abi` rule. Windows descriptors must
use 64-bit little-endian targets, a `*-windows-*` triple and a supported
architecture; artifact and host must resolve to the same platform ABI.
Codegen emits the requested target triple (`x86_64-pc-windows-msvc` or
`aarch64-pc-windows-msvc`) for the LLVM module and marks generated functions
`uwtable`. LLVM then emits `.pdata`/`.xdata` SEH unwind records for panic and
`catch` frames. The conformance test cross-links a COFF object into an
x86_64 PE with `lld-link` and verifies the PE machine/subsystem fields. For
actual execution, `compile_to_executable` with
`target = "x86_64-pc-windows-gnu"` uses a MinGW-compatible C compiler
(`SAQ_WINDOWS_CC`, default `x86_64-w64-mingw32-gcc`) to link IR plus
`runtime/windows_tasks.c`, and the tests run the PE under Wine (`SAQ_WINE`).
Windows conformance covers async executor tasks, process spawn/wait/kill with
stdio streaming, Winsock TCP loopback echo, UDP loopback, and SEH/panic
execution.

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

The suite includes versioned descriptors, cross-compiler acceptance/rejection
for every mismatch class, and an actual old-artifact/current-module link that
runs. Source-level compilation alone is not sufficient.

## Open issues

1. **Async drop.** Cancelled/completed task state machines are destroyed by the
   runtime, including outstanding tasks at executor shutdown. `impl Drop` with
   `async fn drop(&mut self)` is supported for owned async-function parameters;
   the generated drop state machine runs on `cancel`, `await` cleanup and
   executor shutdown. Initialization/move flags cover owned parameters,
   locals and results. The async-drop ABI is internal (not a stable boundary).
2. **Cross-version metadata.** Stable binary linking, ABI admission, a versioned
   `.smi` decoder/gate and consumer type checking for functions/structs/enums,
   trait method signatures, supertraits, associated-type names/GAT parameters,
   impl associated-type bindings, associated-type projections
   (`Self::Item`, `Self::Item<T>`), `dyn Trait<Item = ...>` bindings and effect
   operations are implemented. Interface format minor 1 carries impl associated
   type bindings; older minor-0 artifacts remain readable. A broader parser for
   arbitrary source type syntax is still intentionally narrower than the
   frontend.
3. **Trait object layout.** Freeze it or require explicit vtables.
4. **Unwinding.** v1 uses abort at the stable boundary or catches into status.
5. **LTO.** Cross-module LTO is not compatible with a frozen boundary; it is an
   internal, same-fingerprint optimization. `--thin-lto` implements the internal
   bitcode/summary path; it must not be used across a stable boundary.
6. **Windows.** The stable target conformance layer recognizes
   `x86_64-pc-windows-msvc`/`aarch64-pc-windows-msvc`, validates 64-bit
   little-endian target descriptors, distinguishes Windows x64/ARM64 platform
   ABIs and emits the Windows LLVM target triple. Windows-targeted functions
   are marked `uwtable`, producing `.pdata`/`.xdata` SEH unwind records; panic
   frames use the CRT `setjmp`/`longjmp` path. A cross-linked x86_64 PE passes
   machine/subsystem checks. Full Windows runtime/CRT porting and execution
   still require a Windows host or Wine runner.
