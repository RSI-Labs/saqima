# 03 — Compiler Architecture

## Pipeline

```text
.sqi source
   |
   v
lexer ──> tokens
   |
   v
parser ──> AST (lossless-enough, spans on every node)
   |
   v
name resolution ──> HIR names, module graph
   |
   v
type checking ──> typed HIR
   |
   v
effect checking ──> effect signatures and propagation
   |
   v
ownership / borrow checking ──> MIR
   |
   v
canonical Saqima IR (versioned)
   |
   +──> generic lowering (monomorphize or dictionary)
   +──> async lowering (state machine or handle)
   |
   v
ABI lowering (stable boundary or internal)
   |
   v
LLVM IR
   |
   v
object files
   |
   v
linker
```

## Project mode

`saqima_driver::Project` scans a directory for `.sqi` files, parses each module,
resolves imports by module path, topologically sorts the graph, computes
interface hashes bottom-up and checks each module with the public exports of its
direct dependencies. Each module is lowered to its own LLVM IR file and the IR
files are linked into one executable. See
[`22-project-compiler.md`](22-project-compiler.md).

## The compiler is a query database

The compiler is not a function `compile(source) -> binary`. It is a set of
queries over inputs. This is the same architecture that makes rust-analyzer's
LSP fast and Rust's incremental compilation possible.

```text
Input: file text, compiler fingerprint, target, features
Query: parse(file) -> AstId
Query: resolve(module) -> ModuleScope
Query: type_of(item) -> Type
Query: effects_of(function) -> EffectSet
Query: borrow_check(function) -> BorrowResult
Query: interface(module) -> ModuleInterface
Query: codegen(module, profile) -> Object
```

Each query has:

- a **key** derived from its inputs;
- a **value** that is memoized;
- a **durability** level (source, interface, build config);
- a **revision** used to invalidate stale results;
- **cancellation** support so the LSP can abandon a query when the user types.

### Why this matters for the cache

The query graph is the incremental compiler. The build cache is the same graph
persisted across processes. If a query is cheap and deterministic, it can be
recomputed; if it is expensive, it is stored in the CAS keyed by its query hash.

The five cache levels from the draft map directly to queries:

| Draft level | Query | Artifact |
|---|---|---|
| File | `parse(file)` | AST blob |
| Function | `typecheck/borrowcheck(function)` | diagnostic + MIR blob |
| Module Interface | `interface(module)` | `.smi` |
| Generic instance | `monomorphize(generic, args)` | object/bitcode |
| Build Action | `codegen(module, profile)` | object/binary |

## Interface hash vs implementation hash

This is the most important compiler-level design decision.

```text
InterfaceHash(module) = H(
  public types and layouts,
  public function signatures,
  effect signatures,
  trait impls visible to dependents,
  ABI metadata,
  dependency interface hashes,
  interface format version,
  module ABI version,
  language edition
)

ImplHash(module) = H(
  InterfaceHash(module),
  private items and bodies,
  private layout decisions,
  codegen flags,
  compiler fingerprint,
  target profile,
  dependency implementation hashes
)
```

- Dependents key their type checking on `InterfaceHash`.
- Code generation keys on `ImplHash`.
- A private body change changes `ImplHash` but not `InterfaceHash`.
- A public signature change changes both.

The v0 code implements this split in `saqima-interface`, `saqima-build`, `saqima-ir` and `saqima-query`.

### Early cutoff

If module B depends on A and A's private body changes:

1. A re-typechecks and re-codegens.
2. A's `InterfaceHash` is unchanged.
3. B does not re-typecheck.
4. B may still need to relink if it statically links A, but it does not recompile.

If A adds a public function, B's type checking is invalidated only if B imports
the changed interface; even then, B's own `InterfaceHash` may remain unchanged.

## Crate map

| Crate | Responsibility | v0 |
|---|---|---|
| `saqima-common` | hashes, spans, diagnostics, versions | done |
| `saqima-lexer` | tokens | done |
| `saqima-ast` | syntax tree | done |
| `saqima-parser` | parser | done |
| `saqima-interface` | `.smi` model, interface hash, versioned artifact decoder/gate | done |
| `saqima-format` | canonical formatter + `saqfmt` binary | done (AST + comment trivia) |
| `saqima-lint` | AST linter + `saqlint` binary | done (4 rules + parse errors) |
| `saqima-test` | `#[test]` discovery, parallel build/run, hermetic cache, `saqtest` | done |
| `saqima-doc` | public-interface docs, JSON/HTML, `saqdoc` | done |
| `saqima-dbg` | debug builds, dSYM + LLDB, `saqdbg` | done |
| `saqima-package` | manifest/lockfile resolver, cross-package graph, Ed25519 signing, persistent cache, vendoring | done |
| `saqima-worker` | worker sandbox: isolated dirs/env, CPU/memory limits, log retention | done |
| `saqima-abi` | versioned ABI descriptors, minor-range admission, cross-compiler stable-boundary checks | done (fixtures + link/run) |
| `saqima-driver` | check/interface/ABI/action-key driver, project module/function incremental cache | done |
| `saqima-build` | action keys, actions, queue | done |
| `saqima-codegen-llvm` | typed HIR → LLVM IR → clang executable; deterministic stub | done for the executable subset |
| `saqima-typeck` | name resolution, type/effect checking, NLL ownership/lifetimes | done for the 0.1 subset |
| future `saqima-hir` | dedicated typed HIR/MIR layer | planned; `saqima-typeck::TypedProgram` is the current HIR |
| `saqima-ir` | canonical IR v9 with structured `IrProgram`, hashing and per-function hashes | done; IR-native backend consumes it |
| `saqima-query` | persistent SQLite query database | schema v15: check, function-body deps, project-check module cache, canonical functions, IR-keyed codegen, LRU/byte quotas |

## LLVM backend plan

The backend is a separate crate behind a feature flag so the workspace builds on
machines without LLVM.

### Stages

1. **Canonical IR → LLVM IR.** One module per codegen unit. Types are lowered
   according to the ABI layer (stable boundary vs internal).
2. **Target machine.** Use `TargetMachine` with the triple, CPU, features and
   relocation model from the `ActionKey`.
3. **Optimization.** `O0`/`O1` for debug and LSP-triggered builds; `O2`/`O3`
   for release; `Os`/`Oz` for size. The optimization level is part of the cache
   key.
4. **Object emission.** Emit relocatable objects, not assembly, so the linker
   and debug info pipeline is standard.
5. **Debug info.** DWARF on Linux, DWARF + `.dSYM` on macOS, PDB/CodeView on
   Windows. Debug info paths must be remapped to be reproducible.
6. **Determinism.** Set `SOURCE_DATE_EPOCH`, use deterministic archives, avoid
   timestamps and absolute paths, and pass a stable random seed.
7. **ThinLTO.** Optional and off by default at the stable boundary. `--thin-lto`
   emits bitcode objects with summaries and links with `-flto=thin`; the
   object/link caches carry the compiler version. ThinLTO is not used across a
   stable ABI boundary.

### Real backend and stub backend

`typed::emit_llvm_ir` lowers typed HIR to textual LLVM IR; `clang -x ir` turns
it into an object or executable. The `StubBackend` remains for cache and
incremental tests that need a deterministic producer without invoking `clang`.
The stub emits a container with a magic header and canonical JSON and is never
used for execution.

### LLVM pitfalls to design around

- LLVM's `undef`/`poison` semantics must not leak into language semantics.
- Debug info contains absolute paths; use `-fdebug-prefix-map` equivalents.
- `dsymutil` is slow and not incremental; cache `.dSYM` separately.
- macOS arm64 requires at least an ad-hoc code signature.
- `-frandom-seed` and archive ordering affect reproducibility.

## Cross-module optimization trade-off

Stable ABI + cross-module inlining + fine-grained incrementality: pick two.

- Inlining across a stable boundary requires shipping function bodies or IR,
  which makes the boundary compiler-version-specific.
- Monomorphizing upstream generics requires the upstream body, with the same
  problem.
- The stable boundary therefore gives up cross-module inlining and uses
  dictionary passing or concrete shims. The internal build graph can still use
  ThinLTO with a matching compiler fingerprint.

## Diagnostics

Every diagnostic has:

- a stable code (`SAQ0001`, `SAQ0102`, ...);
- severity;
- primary span;
- related spans;
- message;
- optional notes and suggested fixes;
- a machine-readable JSON form.

The LSP and CLI consume the same diagnostic type. No tool parses human-readable
compiler output.

## Testing the compiler

- Unit tests per crate.
- Snapshot tests for parser and interface output.
- Property tests: parser roundtrip, hash stability, key sensitivity.
- Differential tests against a reference interpreter for the language subset.
- Incremental tests: edit one file, assert the set of recomputed queries.
- ABI layout tests: `size_of`, `align_of`, field offsets.
- Reproducibility tests: build twice, compare bytes.

## Milestones

1. **P1a:** name resolution, module graph, basic types.
2. **P1b:** type inference, structs/enums, traits, generics.
3. **P1c:** ownership/borrow checking, MIR.
4. **P2a:** canonical IR serialization.
5. **P2b:** LLVM object emission for a hello-world.
6. **P2c:** linking, debug info, reproducibility.
7. **P3a:** query database with memoization and cancellation.
8. **P3b:** interface/implementation hash-driven incremental builds.
