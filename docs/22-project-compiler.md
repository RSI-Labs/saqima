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
optimization + compiler version, so an unchanged project is restored from the
local action cache without recompiling.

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
3. Generic enum payloads must be scalar/pointer types; struct or nested generic
   payloads are not lowered yet.
4. Generic type arguments must be inferable from annotations, constructor
   arguments or receivers; there is no higher-kinded or trait-bound solving.
5. The body closure is project-wide; a standalone module with hand-written
   externals would need the same closure provided explicitly.
6. There is no separate package/interface artifact on disk yet; the project
   compiler keeps interfaces in memory and feeds the build cache key.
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
- generic methods on generic receivers (`impl<T> Pair<T>`);
- private generic helper called from an imported generic method;
- building and executing a multi-module binary (exit 42);
- missing imports;
- dependency cycles;
- duplicate module names.

The full workspace test suite also runs the project smoke tests through
`scripts/check.sh`.
