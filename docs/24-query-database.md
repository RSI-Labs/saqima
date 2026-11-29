# 24 — Persistent Query Database

Status: **v1 implemented**. Crate: `saqima-query`.

## Why a separate database

A compiler query is a memoized computation, not a build artifact. It has a
complete semantic key and is invalidated by source, compiler fingerprint or
schema changes. Build artifacts are content-addressed CAS objects with roots and
leases. Keeping the two stores separate prevents a query-cache eviction from
deleting a build output and vice versa.

## Query key

```text
QueryKey
  kind          check | interface | ir | codegen | ...
  module        module or fallback name
  input_hash    source/content identity
  compiler      compiler fingerprint (includes target)
  schema        query schema version
```

The row key is `BLAKE3(canonical_json(QueryKey))`. Every semantic input is in
the key. A compiler upgrade, target change or schema bump is a miss by
construction.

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
    hits INTEGER NOT NULL DEFAULT 0
);
```

SQLite runs in WAL mode. The value hash is verified on every read; a corrupted
row is deleted and reported as a miss instead of returning wrong compiler
output.

## Driver integration

`Compiler::check_source`:

1. computes the source hash;
2. builds a `check` query key with the compiler fingerprint;
3. reads the persisted `CheckOutput` (interface, ABI, typed HIR, canonical IR,
   diagnostics) from the database;
4. on hit, increments hit counters and returns without parsing/checking;
5. on miss, runs the frontend/checker/IR projection, serializes the result and
   upserts it.

`Compiler::query_hits`, `query_misses`, `query_errors` and `query_stats` expose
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
saq ir examples/hello.sqi
```

First check:

```text
query cache: hits=0 misses=1 entries=1
```

Second check:

```text
query cache: hits=1 misses=0 entries=1
```

A changed source increments misses and entries. The value is stored in the
same SQLite file and survives process exit.

## Cross-process test

`query_database_memoizes_checks_across_compilers` in the driver:

1. opens a database in a temporary directory;
2. checks a source twice (miss then hit);
3. drops the compiler, reopens the database, and checks again (hit);
4. changes the source and asserts a miss plus a new entry.

The LSP test `diagnostics_are_memoized_in_the_persistent_database` covers the
same behavior through `LanguageServer`.

## Security and correctness

- A query value is validated against its stored BLAKE3 digest on every read.
- The key includes the schema version; incompatible rows are ignored.
- The compiler fingerprint includes the target triple; cross-target values do
  not collide.
- The database is local and untrusted values are not loaded across trust
  boundaries. Multi-tenant query sharing would require signing and namespaces.

## Current limitations

- Only check/IR results are memoized; per-function and codegen query caching is
  the next granularity step.
- There is no eviction, size budget or LRU policy yet; `QueryStats` provides the
  data needed to add one.
- The IR is stored inside `CheckOutput`; a separate `ir` query kind is reserved
  for future MIR/codegen artifacts.
- No cross-process locking beyond SQLite WAL; concurrent writers serialize.

## Tests

`crates/saqima-query/src/lib.rs`:

- roundtrip and hit accounting;
- key sensitivity to kind/module/input/compiler;
- persistence across reopen;
- corrupted-value detection and row removal;
- clear/remove.

Driver and LSP tests cover end-to-end memoization and changes.
