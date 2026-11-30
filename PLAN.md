# Saqima — Ecosystem Plan v0.1

This is the executive plan for the Saqima language ecosystem. It turns the
material in [`draft/`](draft/) into an implementable architecture, a Rust
workspace and a phased roadmap.

## 1. Goal

Build a language and toolchain that lets many agents share one build
infrastructure:

- a statically typed, C/Rust-shaped systems language;
- a compiler with a fine-grained incremental query database and an LLVM backend;
- a language server built on the same query database;
- a package manager with source, interface and binary artifacts;
- a Global Manager that owns a reference-aware CAS, leases, pins and
  cost-aware garbage collection;
- a client/CLI that works locally, in Docker and remotely.

The first implementation language is Rust. The first target is one machine with
many agents; remote workers polling the manager execute queued actions.

## 2. What this planning pass delivers

### Documentation

| Document | Purpose |
|---|---|
| [`docs/01-product-scope.md`](docs/01-product-scope.md) | personas, v1 scope, non-goals, success metrics |
| [`docs/02-system-architecture.md`](docs/02-system-architecture.md) | components, data flow, deployment and trust boundaries |
| [`docs/03-compiler.md`](docs/03-compiler.md) | compiler pipeline, query database, LLVM plan |
| [`docs/04-language-frontend.md`](docs/04-language-frontend.md) | lexer/parser/AST/type/effect/ownership plan |
| [`docs/05-abi.md`](docs/05-abi.md) | stable module ABI, interface, async, generics, effects |
| [`docs/06-build-cache.md`](docs/06-build-cache.md) | ActionKey, cache hierarchy, CAS, hermeticity |
| [`docs/07-global-manager.md`](docs/07-global-manager.md) | server, reference graph, leases, GC, scheduler |
| [`docs/08-client-cli.md`](docs/08-client-cli.md) | client modes, CLI, offline cache |
| [`docs/09-package-manager.md`](docs/09-package-manager.md) | manifest, lockfile, registry, supply chain |
| [`docs/10-runtime-stdlib.md`](docs/10-runtime-stdlib.md) | executor, effects, IO, threads, stdlib |
| [`docs/11-tooling.md`](docs/11-tooling.md) | LSP, formatter, linter, test, debug, agent API |
| [`docs/12-security-operations.md`](docs/12-security-operations.md) | threat model, sandboxing, quotas, HA |
| [`docs/13-testing-conformance.md`](docs/13-testing-conformance.md) | test pyramid, chaos, ABI conformance |
| [`docs/14-roadmap.md`](docs/14-roadmap.md) | phases, exit criteria, estimates |
| [`docs/15-data-model-api.md`](docs/15-data-model-api.md) | SQL schema, REST API, state machines |
| [`docs/16-open-decisions.md`](docs/16-open-decisions.md) | decisions still required |
| [`docs/17-draft-traceability.md`](docs/17-draft-traceability.md) | draft requirement → plan/crate/phase matrix |
| [`docs/18-llvm-backend.md`](docs/18-llvm-backend.md) | LLVM lowering, object emission, debug info, determinism |
| [`docs/19-checker.md`](docs/19-checker.md) | name/type/effect/borrow checker design |
| [`docs/20-verification.md`](docs/20-verification.md) | recorded v0 test and end-to-end evidence |
| [`docs/21-language-subset.md`](docs/21-language-subset.md) | exact executable language subset |
| [`docs/22-project-compiler.md`](docs/22-project-compiler.md) | project-level cross-module compilation |
| [`docs/23-canonical-ir.md`](docs/23-canonical-ir.md) | versioned canonical IR and hashing |
| [`docs/24-query-database.md`](docs/24-query-database.md) | persistent query database |
| [`docs/adr/`](docs/adr/) | architecture decision records |

### Rust workspace

The workspace compiles and its tests pass:

```bash
cargo test --workspace
```

The skeleton covers the whole loop:

```text
source -> lexer -> parser -> typeck/effects/ownership -> .smi + ABI
                                              |
                                              v
                                    canonical IR v9 -> LLVM IR -> clang
                                              |
                                              v
                                    ActionKey -> local action cache
                                              |
                                              v
                                    local/server CAS + SQLite
```

Implemented now:

- `saqima-lexer`, `saqima-parser`, `saqima-ast`;
- `saqima-typeck` with name resolution, type checking, effect checking and a
  NLL ownership/borrow checker with storage lifetimes;
- structs, enums, inherent methods, static trait dispatch, generics with
  monomorphization, loops, match, casts and print/exit builtins;
- `saqima-interface` with canonical interface hashing;
- `saqima-abi` with target/runtime/dependency compatibility checks;
- `saqima-build` with complete `ActionKey` hashing, a local action cache and a
  single-flight queue;
- `saqima-cas` with atomic content-addressed writes;
- `saqima-db` with clients, leases, artifacts, target/profile variants,
  dependency edges, roots, actions, workers, callbacks and GC;
- `saqima-server` with register/heartbeat/artifact/root/GC/action/worker/stats,
  package/module reference, artifact-variant/dependency, registry-fetching
  package-prepare, log-query, alert-webhook and monitor endpoints, periodic
  maintenance, an operable dashboard and Prometheus metrics;
- `saqima-client` with HTTP client, shared action lookup, digest verification,
  build lease heartbeats, capability/Docker-mount negotiation, package
  preparation and offline lockfile/vendor builds;
- `saqima-ir` canonical IR v9 with a structured, span-free `IrProgram`;
- `saqima-query` persistent SQLite query database;
- `saqima-codegen-llvm` lowering canonical IR to LLVM IR and executables via
  `clang`;
- `saqima-package` with manifest, lockfile and a deterministic semver resolver;
- `saqima-registry` with a self-hostable package registry HTTP service and client;
- `saqima-driver`, `saqima-cli` (build/run/check/lsp/abi/package resolve);
- `saqima-runtime` (`block_on`, capabilities), `saqima-lsp` JSON-RPC loop with formatting/code actions, `saqima-worker` sandbox/execution boundary, and `saqima-dbg`/`saqdbg` debug builds + LLDB integration.

Not implemented yet: explicit lifetime syntax, aggregate continuation values,
priority preemption and full cross-version trait/effect interface
conformance.

## 3. The architecture in one diagram

```mermaid
flowchart LR
  Agent[Agent / CLI / LSP] --> Client[Client SDK]
  Client --> Manager[Global Manager]
  Manager --> DB[(SQLite)]
  Manager --> CAS[(Content-Addressed Store)]
  Manager --> Scheduler[Scheduler]
  Scheduler --> Local[Local worker]
  Scheduler --> Remote[Remote worker]
  Local --> Compiler[Compiler]
  Remote --> Compiler
  Compiler --> IR[Canonical IR]
  IR --> LLVM[LLVM backend]
  LLVM --> Obj[Object files]
  Obj --> Linker[Linker]
  Compiler --> Client
```

## 4. Five decisions that shape the project

1. **Two ABI layers.** The internal ABI is unstable and fast; the stable
   boundary ABI is small, frozen and versioned. Async state machines, generic
   monomorphizations and private layouts never cross the stable boundary.
2. **Two hashes.** `InterfaceHash` invalidates dependents; `ImplHash` invalidates
   only the owning module's codegen. This is how private changes avoid
   downstream rebuilds.
3. **Three lifecycles.** Source packages are durable and pinned; build
   artifacts are rebuildable and evictable; client registrations are ephemeral
   and lease-based. One refcount policy cannot serve all three.
4. **Reconciliation, not reporting.** The client reports are hints. The server
   reconciles the reference graph from manifests, scans and leases. A single
   lost heartbeat must never delete a cache.
5. **Same-toolchain sharing first.** Full artifact sharing uses an identical
   compiler fingerprint. Cross-compiler-version sharing is restricted to the
   frozen stable boundary and admitted by explicit ABI/interface/artifact
   version ranges.

## 5. Phased roadmap

| Phase | Deliverable | Status |
|---|---|---|
| P0 | walking skeleton | done |
| P1 | language core | partial: name/type/effect checking, NLL lifetimes, static/dynamic traits (`dyn A + B`, upcasting), coherence/orphan rules, associated types, thread-local runtime effects, generics, async state machines, work-stealing tasks, structured scopes/Send checking and path-sensitive async destructors for task parameters/locals/results with field/generic glue; explicit lifetimes, aggregate continuation values and answer-type polymorphism pending |
| P2 | native codegen | partial: canonical IR v9 → IR-native LLVM → clang executable, work-stealing async runtime, DWARF/dSYM debug info, async helper source mapping/pretty printers, `saqdbg`, persisted/distributed ThinLTO; formal ABI lowering pending |
| P3 | incremental compiler | partial: ActionKey, interface split, canonical IR, persistent check queries, function-granular value/body reuse, project-wide module/function dependency cache, cross-package graph invalidation, IR-keyed codegen cache, incremental project linking, LRU/byte quotas and a persistent package metadata cache with signing/vendoring |
| P4 | multi-agent cache | partial: server/client, leases, roots, cost-aware GC with reuse/network/rarity scoring and soft/high/hard watermarks, per-client byte/artifact quotas, 100-agent dedup/cache-hit/quota simulation, actions, worker claim/lease/heartbeat/complete, resource-aware admission (capabilities/CPU/memory/sandbox), sandboxed worker execution with logs, remote source build, digest verification, artifact target/optimization variants, registry download strategy, client capability/Docker-mount negotiation, package/module reference reconciliation, periodic maintenance GC, operable monitor/dashboard with log query and alert webhook, and client heartbeat watch; preemption and live pressure scheduling remain pending |
| P5 | packages and tools | partial: manifest/lockfile/resolver, registry, LSP diagnostics + formatting/code actions + definition/completion/rename/hover/signature help/semantic tokens + workspace index/references and mid-request cancellation, canonical formatter, AST linter, test runner, docs generator and `saqdbg`; completion resolve pending |
| P6 | stable ABI | partial: versioned host/artifact descriptors, minor-range admission, cross-compiler stable-boundary checks, fixtures and an old-artifact/current-module link+run; full conformance matrix, cross-version associated-type/impl reconstruction and async/effect/generic ABI conformance pending |

Detailed exit criteria are in [`docs/14-roadmap.md`](docs/14-roadmap.md).

## 6. v1 success metrics

- p50 incremental check under 100 ms for a 10k-line project.
- p50 single-file rebuild under 1 s.
- cache hit rate above 80% for unchanged dependency graphs.
- zero stale-artifact incidents in the cache correctness suite.
- 100 concurrent simulated agents on one machine without duplicate builds.
- storage stays under a configured quota with a working emergency GC.
- ABI conformance matrix passes for the frozen boundary subset.

## 7. How to verify the current state

```bash
./scripts/check.sh
```

The script runs formatting, clippy with `-D warnings`, the full workspace test
suite, and the compiler/package/action-key smoke tests. The expected tail is
`OK`.

Package metadata now has Ed25519 signing/verification, a persistent metadata
cache and verified offline vendor bundles. The remaining package-layer work is
configurable vendor download strategy and durable publisher rotation.
