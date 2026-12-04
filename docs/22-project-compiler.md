# 22 — Project Compiler

The project compiler turns a directory of `.sqi` modules into one native
executable. It is the first cross-module path: imports are resolved, modules are
topologically ordered, public exports form an external symbol table, and each
module is checked and lowered separately before the LLVM IR files are linked.

## Layout

Any directory tree works. Directories named `target`, `.git`, `.saqima`, `draft`
and `node_modules` are skipped.

```text
examples/project/
  src/
    main.sqi          module app.main; import lib.math;
    lib/
      math.sqi        module lib.math;
```

`module a.b.c;` is addressed as `a.b.c`. `import a.b.c;` creates a dependency on
that module. Imports starting with `std.` are currently treated as external
standard-library names and are not resolved.

Only whole-module imports are executable. Selective item imports are rejected by
the project loader with an explicit diagnostic; import aliases and glob imports
are parser errors. This prevents the earlier behavior where
`import a.b::{first};` silently made every public item in `a.b` visible.

## Pipeline

```text
scan .sqi
  -> parse every module
  -> duplicate-module check
  -> import resolution
  -> topological sort / cycle detection
  -> interface hashes (dependencies first)
  -> external symbol table per module
  -> type/effect/ownership check per module
  -> LLVM IR per module
  -> clang link
```

### Interface hashes

Each module's `.smi` interface is computed bottom-up. Direct dependency
interface hashes are written into the interface's `dependencies` entries, then
the module's own interface hash is recomputed. This is the same identity that
feeds the build cache.

### External symbols

`saqima_typeck::collect_exports` exposes signatures, and
`exports_from_program` additionally exposes typed bodies:

- public structs and layouts, including generic definitions;
- public enums and payload layouts, including generic definitions;
- public free-function signatures, including their defining module;
- public methods (`Type::method`) with receiver signatures;
- public generic function bodies for cross-module monomorphization;
- public generic method bodies and generic receivers (`impl<T> Pair<T>`);
- the complete function/method body closure of the project for codegen;
- effect names.

A module receives the union of its **direct** dependencies' exports. An import
name collision is reported as `SAQ2001`. Local definitions cannot silently
shadow an imported name.

Cross-module calls support:

- free functions;
- public methods on imported structs, including `&self` / `&mut self`
  receivers;
- generic structs and enums (`Pair<T>`, `Choice<T>`), including field access,
  construction, pattern matching and per-instantiation layouts;
- public generic functions, whose typed bodies are monomorphized into the
  importing module;
- public generic methods on generic receivers (`impl<T> Pair<T>`), inferred
  from the receiver and arguments;
- trait-bound dispatch: a generic function `fn f<T: Trait>(v: T)` may call
  `v.method()`; the bound is checked at the call site, and the body is
  monomorphized to the concrete impl;
- dynamic dispatch: an imported function taking `&dyn Trait` or
  `&dyn A + B` can be called with a local type implementing every exported
  trait. The caller builds the header vtable; the callee performs the indirect
  lookup. Subset upcasting happens in the caller.
- associated types: exported `trait_assoc_types` and `assoc_impls` travel with
  the interface, so imported generic functions returning `T::Item` resolve the
  binding in the importing module.
- private generic/non-generic helpers called by imported generic bodies.

The project compiler exports the complete function/method body closure after
type checking. A monomorphized imported body can therefore call private generic
helpers (which are specialized locally) and private non-generic helpers (which
are declared and linked from the defining module). Type checking still only
exposes public names; the body closure is a codegen-only channel.

External struct/enum layouts are included in the importing module's LLVM type
definitions. External non-generic functions and methods are emitted as LLVM
declarations; imported generic specializations are emitted in the importing
module under an `imported_<module>_<function>__<types>` symbol.

### Trait bounds

Bounds are collected from `T: Trait + Trait2` and `where` clauses, stored in
`StructInfo`/`EnumInfo`/`FnSig`, and propagated through signatures. At a call
site:

1. type arguments are inferred from arguments and receivers;
2. every concrete type argument is checked against the declared bounds;
3. a type parameter argument is checked against the caller's own bounds;
4. trait impls registered in the module and its direct dependencies are visible.

`SAQ1018` reports a missing implementation. A generic impl such as
`impl<T> Display for Wrapper<T>` covers concrete instantiations for bound
checking; the method body is still monomorphized per call site.

Trait method calls on a type parameter (`value.method()` where `T: Trait`) are
resolved through the trait method signature. Codegen rewrites the call to the
concrete impl after monomorphization.

### Enum payload layout

An enum is laid out as:

```text
{ i32 tag, [4 x i8] padding, [payload_bytes x i8] }
```

The payload base is 8-byte aligned for payloads whose alignment is at most 4
and aligned to 8 or 16 bytes otherwise. Each variant has a computed field
layout: every field is aligned to its natural alignment and the variant size
is the maximum payload size. Struct payloads, nested enum payloads, multi-field
variants and 128-bit fields are stored with typed `store`/`load` at the
computed byte offsets. The emitted payload field uses an `i8`, `i64` or `i128`
chunk array to preserve the required alignment. Direct (unboxed) recursive
payloads are rejected at layout time with a diagnostic that suggests
`Box<T>`; boxed recursion is supported.

### Code generation and linking

Every module is lowered to its own `.ll` file. Only the module containing
`main` emits the C `main` wrapper. The IR files are linked with:

```bash
clang -x ir module1.ll module2.ll -o app -O2 -Wno-override-module
```

Symbol names are `saq_<module>_<function>`, so cross-module calls resolve at
link time.

## CLI

```bash
saq check examples/project
saq build examples/project --optimization release --run
saq run examples/project
```

`check` prints each module, its interface hash and its diagnostics. `build`
also uses a project action key made from module names + interface hashes +
the checked program + every function fingerprint + optimization + compiler version, so an unchanged
project is restored from the local action cache without recompiling and a
private body change cannot hit a stale executable.

## Incremental project checks

`Project::check_incremental` accepts a query database and caches:

- one `project-check` row per module, keyed by source plus the exported surface
  and recursive interface hash of direct dependencies;
- `function-body` rows for the module's typed bodies, keyed by body source and
  guarded by the checker's per-function dependency map.

The cached module stores the typed program but not the project-wide codegen
closure; the closure is rebuilt after each pass. Project codegen adds a
per-module IR/object cache under `<root>/project-modules`; unchanged modules
skip both LLVM emission and object compilation, and an importer whose IR is
unchanged after a private dependency edit reuses its cached object. The project
graph records
`module::function` nodes, source-span fingerprints and call edges, and drives
`ProjectReuse` (`modules_reused`, `modules_checked`, `functions_reused`,
`functions_checked`). A private body edit reuses importers and sibling bodies; a
public signature or struct layout edit re-enters importers and re-checks only
bodies that recorded the changed item.

### ThinLTO project builds

`Project::build_checked_cached` honors `CodegenOptions.thin_lto`. Each module
object becomes an LLVM bitcode wrapper with a ThinLTO summary; object and IR
cache keys include the option. When the project changes, all bitcode objects
are passed to `link_object_files` with `-flto=thin`; the native `clang -r`
unchanged-module bundle is skipped because it would discard summaries. An
unchanged object identity set still restores the cached executable. The reuse
report uses `link_mode = "thin-lto"` (or `"reused"`).

A persisted index is written to `<module-cache>/thinlto/<digest>.json` with each
module's bitcode content digest, local cache key, interface hash, exports and
dependencies. `saq lto-index` emits/uploads that index and its bitcode objects;
`saq lto-link` imports missing objects by digest from the Global Manager CAS and
links the result.

`--thin-lto` requires `-O1` or higher, is rejected for remote actions, and is
not combined with debug/O0 builds. The native ThinLTO link still consumes every
bitcode object, so it is not incremental at the native level.

## Error handling

| Error | Example |
|---|---|
| duplicate module | two files declare `module same;` |
| missing import | `import missing.module;` |
| dependency cycle | `a` imports `b`, `b` imports `a` |
| import conflict | two dependencies export the same function/type |
| type check failure | a module body has an error |
| link failure | no `main`, or an unresolved symbol |

All errors carry the module/path context; the CLI exits non-zero.

## Current limitations

1. Imports are flattened by module path, not by an explicit item list.
2. `std.*` imports are not type-checked against a stdlib.
3. Enum payloads use a byte buffer: struct, nested enum, generic and 128-bit
   payloads are supported; direct recursive payloads are rejected (use
   `Box<T>`).
4. Generic type arguments must be inferable from annotations, constructor
   arguments or receivers. Trait bounds are checked and propagate through
   generic signatures. Associated types, GAT projection and
   `dyn Trait<Item = ...>` bindings are supported; GATs cannot be used through
   a trait object.
5. The body closure is project-wide; a standalone module with hand-written
   externals would need the same closure provided explicitly.
6. There is no separate package/interface artifact on disk yet; project
   interfaces are persisted in the query database and feed the build cache key.
   Project codegen caches per-module IR, objects, unchanged-module relocatable
   bundles and the final executable. An unchanged project reuses the executable;
   a changed subset relinks the changed objects plus a cached unchanged bundle.
   The module cache has no GC yet (delete `<root>/project-modules` to reclaim
   it), and the final static link still reads the bundle. ThinLTO relinks all
   bitcode objects on any change; it does not use the native bundle path.
7. Project builds are local; the Global Manager shared-cache path is currently
   used by single-file builds.

These are the next steps for the package/module infrastructure, tracked in
[`14-roadmap.md`](14-roadmap.md).

## Tests

`saqima-driver/src/project.rs` has end-to-end tests for:

- loading and topologically ordering two modules;
- cross-module struct and function use;
- imported `&mut self` methods;
- imported generic functions, including a generic calling another generic;
- imported generic methods;
- generic structs with per-instantiation layouts;
- generic enums with payload matching;
- struct enum payloads and nested generic struct payloads;
- generic methods on generic receivers (`impl<T> Pair<T>`);
- trait bounds across modules, including a generic impl (`impl<T> ...`);
- dynamic dispatch across modules (`&dyn Trait` from an exported trait, both
  imported and locally defined implementors);
- effects across modules: the library declares and uses an effect, the app
  defines the handler and installs it with `handle`;
- async across modules: the library exports an async function and the app
  calls it through the synchronous bridge;
- private generic helper called from an imported generic method;
- building and executing a multi-module binary (exit 42);
- missing imports;
- dependency cycles;
- duplicate module names.

The full workspace test suite also runs the project smoke tests through
`scripts/check.sh`.
