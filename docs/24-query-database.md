# 24 — Persistent Query Database

Status: **schema v2 implemented**. Crate: `saqima-query`.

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
inside one build or test. Opening a database created before schema v2 adds the
column and deletes rows whose `schema_version` no longer matches, because their
key digests already include the old schema version and can never be addressed
again.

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
queries: entries=2 bytes=8676 hits=4
  check: entries=1 bytes=4172 hits=3
  codegen: entries=1 bytes=4504 hits=1

$ saq query evict --db /tmp/saqima-query.db --max-entries 1
evicted: 1
remaining: entries=1 bytes=4504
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
saq ir examples/hello.sqi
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

## Security and correctness

- A query value is validated against its stored BLAKE3 digest on every read.
- The key includes the schema version; incompatible rows are deleted on open.
- The compiler fingerprint includes the target triple; cross-target values do
  not collide.
- The database is local and untrusted values are not loaded across trust
  boundaries. Multi-tenant query sharing would require signing and namespaces.

## Current limitations

- Function-granular identity is available, but function-level query reuse is
  not wired yet; a module edit still re-checks the whole module.
- The LLVM backend consumes typed HIR, not `CanonicalModule` directly. The
  cached artifact is the emitted IR, not an IR-native codegen result.
- The IR is stored inside `CheckOutput`; a separate `ir` kind is reserved for
  MIR/codegen artifacts.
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

Driver and LSP tests cover end-to-end check and codegen memoization.
