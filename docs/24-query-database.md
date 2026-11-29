# 24 — Persistent Query Database

Status: **schema v15 implemented**. Crate: `saqima-query`.

## Why a separate database

A compiler query is a memoized computation, not a build artifact. It has a
complete semantic key and is invalidated by source, compiler fingerprint or
schema changes. Build artifacts are content-addressed CAS objects with roots and
leases. Keeping the two stores separate prevents a query-cache eviction from
deleting a build output and vice versa.

## Query key

```text
QueryKey
  kind          check | codegen | interface | ...
  module        module or fallback name
  input_hash    semantic input identity
  compiler      compiler fingerprint (includes target)
  schema        query schema version
```

The row key is `BLAKE3(canonical_json(QueryKey))`. Every semantic input is in
the key. A compiler upgrade, target change or schema bump is a miss by
construction.

The two kinds currently populated by the driver use different input identities:

| kind | input hash | meaning |
|---|---|---|
| `check` | source content | interface, ABI, typed HIR, canonical IR, diagnostics |
| `codegen` | `BLAKE3(ir_hash, CodegenOptions)` | textual LLVM IR |
| `function-body` | function body source hash | checked `TypedFunction` + per-function dependency map |
| `function` | `CanonicalFunction` hash | one canonical function body |
| `function-index` | `ContentHash::ZERO` (pointer row) | last module IR hash + name-to-hash map |
| `project-check` | source + direct dependency export/interface hashes | cached module interface, diagnostics, typed program and exports |

`codegen` is deliberately keyed by canonical IR rather than source: a
whitespace-only or comment-only edit misses `check` but hits `codegen`, because
the IR is unchanged. Including the full option set means an optimization level,
target or effect-runtime change is a different query.

## Schema

```sql
CREATE TABLE queries (
    key TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    module TEXT NOT NULL,
    input_hash TEXT NOT NULL,
    compiler TEXT NOT NULL,
    schema_version INTEGER NOT NULL,
    value BLOB NOT NULL,
    value_hash TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    last_used INTEGER NOT NULL,
    hits INTEGER NOT NULL DEFAULT 0,
    last_seq INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE meta (
    key TEXT PRIMARY KEY,
    value INTEGER NOT NULL
);
```

SQLite runs in WAL mode. The value hash is verified on every read; a corrupted
row is deleted and reported as a miss instead of returning wrong compiler
output.

`last_seq` is a monotonic counter stored in `meta`. SQLite's `now` has
one-second resolution, which is too coarse to define a deterministic LRU order
inside one build or test. Opening a database created before schema v15 deletes
rows whose `schema_version` no longer matches, because their key digests already
include the old schema version and can never be addressed again.

## Function-granular reuse

There are two layers: typed body checking and canonical IR values.

### Typed body cache

`TypeChecker` computes, after signature/type/trait/effect collection:

```text
body_hash    = BLAKE3(source slice of the FnDef)
dependencies = { world_key -> ContentHash observed at check time }
```

The source slice is used instead of AST spans, so an earlier edit that shifts
all later offsets does not invalidate unchanged bodies. A body is stored only
when it produced no diagnostics.

The driver persists each body as:

```text
key:   kind=function-body, module="demo.reuse#stable"
       input_hash=body_hash
       compiler="<driver fingerprint>;<saqima-typeck version>"
value: { function: TypedFunction, dependencies: map<world_key, hash> }
```

World keys include `type:Name`, `fn:module:name`, `method:module:Type::method`,
`trait:Name`, `effect:Name`, `trait-impl:Trait|Type` and
`effect-impl:Effect|Type`. Imported signatures and generic methods use the same
namespace.

On lookup the driver validates every recorded dependency against the current
world before returning the row; a mismatch is a miss and is counted as one. The
checker then validates the signature (name, params, return type, generics,
async/public flags), relocates every span to the current function position, and
inserts the body. A body-only edit reuses all other bodies. A signature change
re-checks the changed function and its callers, but not unrelated functions.

`FunctionReuse.bodies_skipped` and `bodies_checked` report the split.
`Compiler::body_cache_hits`, `body_cache_misses` and `body_cache_errors` expose
counters. A hit of the whole-module `check` query short-circuits earlier, so no
body is loaded and both sets are empty.

### Canonical function values

After a successful check, `Compiler::index_functions` splits the canonical
module into one row per function:

```text
key:   kind=function, module="demo.reuse#stable",
       input_hash=hash(CanonicalFunction), compiler=fingerprint
value: canonical JSON of that CanonicalFunction
```

Function rows are content-addressed and immutable. A module index row
(`function-index`, keyed by module and compiler) stores the last IR hash and the
name-to-hash map. It is used only to report removed functions and to detect an
unchanged module; it never invalidates function rows.

`FunctionReuse` also reports:

- `reused`: the canonical row existed and the decoded hash matched;
- `invalidated`: no reusable canonical row existed;
- `removed`: present in the previous index, absent now;
- `module_reused`: the module IR hash equals the previous index;
- `stored_bytes`: bytes written for invalidated canonical functions.

### Transcript

```text
$ saq check /tmp/reuse.sqi --query-db /tmp/fn.db --functions
function cache: reused=0 invalidated=3 removed=0 bytes=709
function bodies: skipped=0 checked=3
  checked typecheck: changing, main, stable
  invalidated changing
  invalidated main
  invalidated stable

$ saq check /tmp/reuse.sqi --query-db /tmp/fn.db --functions
function cache: reused=3 invalidated=0 removed=0 bytes=0
function bodies: skipped=0 checked=0
  reused changing
  reused main
  reused stable

# edit only `changing`: a * 2 -> a * 200 (spans after it shift)
$ saq check /tmp/reuse.sqi --query-db /tmp/fn.db --functions
function cache: reused=2 invalidated=1 removed=0 bytes=258
function bodies: skipped=2 checked=1
  skipped typecheck: main, stable
  checked typecheck: changing
  reused main
  reused stable
  invalidated changing

$ saq query stats --db /tmp/fn.db
queries: entries=11 bytes=14604 hits=10
  check: entries=2 bytes=11020 hits=1
  function: entries=4 bytes=967 hits=5
  function-body: entries=4 bytes=2297 hits=2
  function-index: entries=1 bytes=320 hits=2
```

The second check is a whole-module check-cache hit, so no body is loaded.
The third check is a check miss that still skips two of three bodies.

A signature change invalidates the changed function and its callers, not
unrelated functions:

```text
# base: i32 -> i64
$ saq check /tmp/deps.sqi --query-db /tmp/deps.db --functions
function cache: reused=1 invalidated=2 removed=0 bytes=507
function bodies: skipped=1 checked=2
  skipped typecheck: unrelated
  checked typecheck: base, caller

$ saq query stats --db /tmp/deps.db
queries: entries=12 bytes=14454 hits=4
  check: entries=2 bytes=10720 hits=0
  function: entries=5 bytes=1193 hits=1
  function-body: entries=4 bytes=2220 hits=2
  function-index: entries=1 bytes=321 hits=1
```

Reverting `changing` reuses both its typed body and canonical value without
writing, because both keys are content hashes. `Compiler::cached_function`
fetches and hash-verifies one canonical function for an IR-native backend or a
diff/outline view.

`Compiler::check_incremental` returns `(CheckOutput, Option<FunctionReuse>)`;
`LanguageServer::diagnostics_incremental` exposes the same report to editor
clients.

**Limitation:** dependency collection is conservative. It records every world
item the typed body mentions plus impls involving used traits/types, so an
unrelated impl edge can force a re-check. It never records unrelated functions
or types. Project-wide module/body invalidation is described below.

## Project check cache

`Project::check_incremental` uses the same database for project-wide
invalidation. A `project-check` row is keyed by:

```text
source_hash
{direct dependency -> BLAKE3(Externals)}
{direct dependency -> recursive InterfaceHash}
compiler fingerprint
```

The value is `{ interface, interface_hash, diagnostics, TypedProgram, Externals }`.
A hit skips the module's checker. A public signature, layout, trait impl or
exported generic body change alters the importer key; a private body change
does not. Cached programs never store the codegen body closure; it is rebuilt
after every pass.

Function bodies are cached separately under `function-body`. A module miss
re-enters the checker, but bodies whose recorded dependencies still match are
reused. `ProjectReuse` reports the split; the CLI prints it:

```text
$ saq check /tmp/proj-inc --query-db /tmp/proj-inc.db --functions
project reuse: modules reused=0 checked=3 functions reused=0 checked=4
  checked app::main
  checked lib::base
  checked lib::helper
  checked other::value
  graph app::main -> lib::base
  graph lib::base -> lib::helper

$ saq check /tmp/proj-inc --query-db /tmp/proj-inc.db --functions
project reuse: modules reused=3 checked=0 functions reused=4 checked=0

# edit only lib's private helper body
$ saq check /tmp/proj-inc --query-db /tmp/proj-inc.db --functions
project reuse: modules reused=2 checked=1 functions reused=3 checked=1
  reused app::main
  reused lib::base
  reused other::value
  checked lib::helper
```

The `project-check` rows dominate the database:

```text
queries: entries=9 bytes=9947 hits=6
  function-body: entries=5 bytes=1987 hits=1
  project-check: entries=4 bytes=7960 hits=5
```

A public signature change misses the importer module and re-checks only the
bodies that recorded the imported signature. A struct layout change re-checks
the bodies that recorded the type, so a stale cached program cannot hide a
missing-field error. The project action key used by `saq build` includes every
function fingerprint and checked program, so private body, trait and FFI edits also invalidate the executable.

Project codegen artifacts are not stored in SQLite. They live under
`<root>/project-modules`: `ir/<key>.ll` is keyed by canonical module +
`CodegenOptions`, and `obj/<key>.o` is keyed by emitted IR text +
`CodegenOptions`. This keeps query-cache eviction independent of build
artifacts. An importer whose IR is unchanged after a private dependency edit
reuses its object even when the IR key changes.

## Eviction and quotas

```rust
let evicted = database.enforce_quota(Some(10_000), Some(512 * 1024 * 1024))?;
```

`enforce_quota(max_entries, max_bytes)` deletes least-recently-used rows until
both limits hold. `None` disables a limit. `stats_by_kind()` reports entries,
bytes and hits per kind; `prune_kind(kind)` drops one kind. Eviction is explicit
(CLI or an embedding server), not a background thread, so a read never blocks on
maintenance.

```text
$ saq query stats --db /tmp/saqima-query.db
queries: entries=4 bytes=12610 hits=2
  check: entries=1 bytes=5972 hits=1
  codegen: entries=1 bytes=5186 hits=1
  function-body: entries=2 bytes=1452 hits=0

$ saq query evict --db /tmp/saqima-query.db --max-entries 2
evicted: 2
remaining: entries=2 bytes=11158
```

## Driver integration

`Compiler::check_source`:

1. computes the source hash;
2. builds a `check` query key with the compiler fingerprint;
3. reads the persisted `CheckOutput` (interface, ABI, typed HIR, canonical IR,
   diagnostics) from the database;
4. on hit, increments hit counters and returns without parsing/checking;
5. on miss, runs the frontend/checker/IR projection, serializes the result and
   upserts it.

`Compiler::emit_llvm_ir` uses the same database for codegen:

1. derives the canonical IR hash from the checked output;
2. hashes `(ir_hash, CodegenOptions)` into the `codegen` key;
3. on hit, returns the cached IR text and increments codegen hit counters;
4. on miss, emits IR, stores it and returns it.

`Compiler::query_hits`, `query_misses`, `query_errors`, `query_stats`,
`codegen_query_hits`, `codegen_query_misses` and `codegen_query_errors` expose
observability. Compiler clones share the database and counters.

The language server uses the same compiler:

```rust
LanguageServer::with_query_database(".../query.db")
```

so an editor restart can reuse diagnostics/IR instead of re-checking unchanged
buffers.

## CLI

```bash
saq check examples/hello.sqi --query-db /tmp/saqima-query.db
saq build examples/hello.sqi --query-db /tmp/saqima-query.db
saq run examples/hello.sqi --query-db /tmp/saqima-query.db
saq ir examples/hello.sqi --functions
saq check examples/hello.sqi --query-db /tmp/saqima-query.db --functions
saq query stats|evict|prune|clear --db /tmp/saqima-query.db
```

First check:

```text
query cache: hits=0 misses=1 entries=1
```

Second check:

```text
query cache: hits=1 misses=0 entries=1
```

A build with a fresh CAS root but the same query database reuses codegen:

```text
$ saq build examples/hello.sqi --root /tmp/root-a --query-db /tmp/q.db
codegen cache: miss (hits=0 misses=1)

$ saq build examples/hello.sqi --root /tmp/root-b --query-db /tmp/q.db
codegen cache: hit (hits=1 misses=0)
```

The cached IR text is passed directly to `clang` through
`compile_ir_text_to_executable`, so a codegen hit skips emission, not just
hashing.

`saq ir --functions` prints the per-function canonical hashes that will back
function-granular queries:

```text
$ saq ir examples/hello.sqi --functions
add b2fcc8cf915014aa5ecbbb593c625d126a899b20479045495d19f564e9a20fc9
main 14fb5bdf0e6b9861a427278e2ab2cf0c16d471420051339d03f97698c225fb9c
```

## Cross-process tests

`function_body_cache_skips_unchanged_bodies` checks that a longer edit in one
body skips the other two and relocates the reused `main` span.
`function_body_cache_reuses_bodies_when_an_unrelated_function_is_added` checks
that adding a function reuses existing bodies.
`signature_change_invalidates_only_dependent_bodies` and
`type_change_invalidates_only_users_of_the_type` check narrow invalidation.
`removing_a_trait_impl_invalidates_bound_callers` checks the impl-presence
dependency, and `associated_type_change_invalidates_projection_users` checks
that changing `type Item` re-checks bodies whose signatures use the projection.
`function_body_cache_does_not_hide_layout_errors` changes a struct layout
while keeping the function source identical, proving a stale body cannot hide a
missing field. `reused_body_relocates_borrow_diagnostics` prepends source text
and asserts a reused body's `SAQ1020` span moves by the same delta. Canonical-value tests cover
single-function invalidation, unchanged modules and reverts. The LSP test
`language_server_reports_only_the_changed_function` covers the editor path and
asserts both body and canonical reuse.

`codegen_ir_is_memoized_across_compilers` in the driver:

1. opens a database in a temporary directory;
2. checks and emits IR (miss);
3. emits again (hit);
4. drops the compiler, reopens the database, checks (hit) and emits (hit).

`codegen_cache_survives_whitespace_only_edits` proves the IR-keyed identity:
the check misses, the IR hash is unchanged, and codegen hits.
`query_database_memoizes_checks_across_compilers` covers check persistence and
source changes. The LSP test
`diagnostics_are_memoized_in_the_persistent_database` covers the same behavior
through `LanguageServer`.

`crates/saqima-query` additionally tests LRU order, byte budgets, no-op quotas,
per-kind stats, kind pruning and old-schema cleanup.

## Package dependency graph (separate from SQLite)

The package-level graph is built by `saqima-package` from a manifest and
lockfile; it is **not** stored in the compiler query database. This keeps package
resolution/reproducibility independent of local compiler cache policy.

```text
PackageNode
  name, version, source, source_hash, interface_hash
  own_hash, check_hash, build_hash
  dependencies
```

- `check_hash` covers own identity plus direct dependency interfaces, so a
  dependency source change with unchanged interface does not re-check
  dependents.
- `build_hash` covers recursive dependency builds, so any source change
  invalidates dependent build/link steps.
- `PackageGraph::compare(previous)` reports `reused`, `invalidated`, `rechecked`,
  `source_changed`, `interface_changed`, `added` and `removed`.
- `PackageGraph::content_hash()` is BLAKE3 over canonical JSON of the graph.

The CLI uses a lockfile baseline:

```text
saq package graph examples/saqima.toml --lockfile saqima.lock \
  --baseline old.lock
```

The persistent package cache (`saqima-package::PackageCache`) stores graph
identities in its own filesystem cache, independent of this compiler query
database. The v0 compiler query DB does not store package graph rows.

## Security and correctness

- A query value is validated against its stored BLAKE3 digest on every read.
- The key includes the schema version; incompatible rows are deleted on open.
- The compiler fingerprint includes the target triple; cross-target values do
  not collide.
- The database is local and untrusted values are not loaded across trust
  boundaries. Multi-tenant query sharing would require signing and namespaces.

## Current limitations

- Dependency collection is conservative, and a module with any export change
  re-enters its checker even when its bodies are reused.
- The project graph is per project; the package graph is separate (docs/09)
  and is not persisted in the query database.
- Project codegen caches per-module IR/objects, unchanged-module relocatable bundles and the final executable; the final static link still reads the bundle.
- A body is cached only when it produced no diagnostics. A body with a
  non-fatal warning is re-checked rather than replaying cached diagnostics.
- The backend consumes `CanonicalModule.program`; the cached artifact is still
  textual LLVM IR rather than a serialized object/MIR stage.
- The IR is stored inside `CheckOutput`; a separate `ir` kind is reserved for
  MIR/codegen artifacts.
- Function rows are keyed by module plus name, so moving a function between
  modules does not reuse its row even if the body is identical.
- The whole-module `check` cache remains: a same-source check returns before
  loading any body.
- Eviction is synchronous and caller-driven; there is no background compactor.
- No cross-process locking beyond SQLite WAL; concurrent writers serialize.

## Tests

`crates/saqima-query/src/lib.rs`:

- roundtrip and hit accounting;
- key sensitivity to kind/module/input/compiler;
- persistence across reopen;
- corrupted-value detection and row removal;
- clear/remove;
- LRU eviction, byte budgets, per-kind stats, kind pruning, schema cleanup.

Driver and LSP tests cover:
- only the changed body being re-checked;
- unchanged and reverted bodies being reused;
- signature changes re-checking the function and its callers only;
- type changes re-checking only users of that type;
- trait impl removal re-checking bound callers;
- unrelated function additions reusing existing bodies;
- span relocation after a length-changing edit;
- removed-function reporting;
- function value retrieval and hash verification.

Driver and LSP tests cover end-to-end check and codegen memoization.
