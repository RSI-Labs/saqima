# 14 — Roadmap

## Sequencing principle

Build the **narrowest end-to-end loop** that proves the thesis, then widen it.

The thesis has three claims:

1. a module boundary can be stable;
2. a compiler can be fine-grained incremental;
3. a cache can be reference-aware and cost-aware.

P0 proves the plumbing. P1–P3 prove claim 2. P4 proves claim 3. P6 proves claim 1.
Do not attempt all three at once.

## P0 — Walking skeleton (done)

**Goal:** every component exists, compiles and has tests.

Delivered:

- Rust workspace with 28 crates;
- lexer, parser, AST for the 0.1 subset;
- name/type/effect/ownership checking, methods, static traits and generics;
- project-level multi-module loading, ordering, interfaces and linking;
- `.smi` model and interface hash;
- ABI descriptor and compatibility checks;
- complete `ActionKey`, local action cache and single-flight queue;
- local CAS;
- SQLite reference graph with leases, roots, reachability and GC;
- Global Manager HTTP server, dashboard, metrics, actions and workers;
- client with shared action lookup and `saq` CLI;
- typed HIR → LLVM IR → clang executable, with local and server cache hits;
- package manifest/lockfile/resolver;
- runtime `block_on` and LSP JSON-RPC diagnostics;
- this documentation set.

**Exit criterion:** `cargo test --workspace` passes; `saq check`, `saq action-key`,
`saq package check`, and the CAS roundtrip work.

**Risk:** the skeleton can create false confidence. P1 must replace placeholders,
not build around them.

## P1 — Language core (estimated 4–6 months)

**Goal:** a program can be parsed, resolved, type-checked and borrow-checked.
No codegen yet.

### P1a — Name resolution (4–6 weeks)

- module graph;
- imports/exports;
- symbol tables;
- visibility enforcement;
- stable symbol IDs.

**Exit:** every name in the test suite resolves or produces a precise diagnostic.

### P1b — Type system (8–10 weeks)

- primitive and composite types;
- structs/enums/tuples/arrays/slices/references;
- traits, coherence, orphan rule;
- generics and constraints;
- local type inference;
- pattern exhaustiveness.

**Exit:** a 5k-line subset program type-checks; negative tests cover each rule.

### P1c — Ownership (6–8 weeks)

- MIR with moves, borrows, drops;
- NLL borrow checker;
- lifetime elision and explicit lifetimes;
- `Drop` and deterministic destruction;
- `unsafe` boundary.

**Exit:** the borrow-checker test suite passes; no false accepts on the
use-after-free corpus.

### P1d — Effects (4–6 weeks)

- effect declarations;
- effect inference for private functions;
- explicit public effect signatures;
- capability checking;
- one-shot handlers.

**Exit:** effect leakage is rejected; effect signatures enter the interface hash.

## P2 — Native codegen (estimated 4–6 months)

**Goal:** compile and link a hello-world, then a real program.

### P2a — Canonical IR (6–8 weeks)

- versioned serialization;
- types, functions, calls, control flow, memory operations;
- generic and async operations represented explicitly;
- stable textual form for tests.

### P2b — LLVM backend (8–10 weeks)

- `inkwell`/`llvm-sys` integration;
- target machine and object emission;
- debug info;
- deterministic flags;
- the stub backend remains for tests.

### P2c — Linking and runtime (4–6 weeks)

- linker invocation;
- stdlib subset;
- `main` entry point;
- panic strategy;
- macOS code signing.

**Exit:** `saq build examples/hello.sqi` produces a runnable binary on macOS
arm64 and Linux x86-64.

## P3 — Incremental compiler (estimated 3–5 months)

**Goal:** an edit triggers the minimal set of queries.

- query database with memoization, durability and cancellation;
- parse/interface/typeck/borrowck/codegen queries;
- interface/implementation hash split;
- early cutoff;
- persistent query cache;
- LSP integration.

**Exit:** the cache correctness suite's random-DAG test passes; incremental and
clean builds produce identical binaries.

## P4 — Multi-agent cache (estimated 3–5 months)

**Goal:** 100 agents share one cache on one machine.

- local daemon mode;
- client heartbeat loop;
- reconciliation from manifests and filesystem;
- worker pool and resource-aware scheduling;
- cost-aware GC with quotas and watermarks;
- miss-reason telemetry;
- compressed CAS and reflink;
- chaos tests.

**Exit:** 100 simulated agents, duplicate build rate < 1%, cache hit rate > 80%,
storage stays under quota.

## P5 — Packages and tools (estimated 6–9 months)

**Goal:** a usable developer experience.

- dependency resolver and lockfile;
- registry client and server;
- source/interface/binary packages;
- signatures and provenance;
- full LSP (workspace index and mid-request cancellation are implemented; completion resolve remains);
- richer LSP actions (formatter, linter, test runner and docs generator are implemented);
- test runner, docs and debugger integration (implemented as `saq test`, `saqdoc` and `saqdbg`);
- workspace support.

**Exit:** a new user can create a package, publish it, depend on it, and get IDE
support.

## P6 — Stable ABI (estimated 6–12 months)

**Goal:** cross-compiler-version sharing for the frozen boundary.

- freeze the stable boundary subset;
- stable interface metadata format;
- async handle ABI conformance;
- effect ABI conformance;
- generic dictionary/shim conformance;
- ABI comparison tooling;
- multi-version conformance matrix;
- migration policy.

**Exit:** two compiler versions produce boundary artifacts that link and run
together; the loader rejects every incompatible combination.

## Critical path

```text
P1 name resolution -> P1 typeck -> P1 borrowck
      -> P2 IR -> P2 LLVM -> P2 link
      -> P3 query DB -> P3 early cutoff
      -> P4 multi-agent
      -> P5 packages/tools
      -> P6 stable ABI
```

Effects (P1d) can run in parallel with typeck once the signature model is stable.
The LSP can start as soon as P1a lands; it does not need codegen.

## Team shape

Minimum viable team:

- 1 compiler lead (type system, borrowck, IR);
- 1 backend engineer (LLVM, linker, debug info);
- 1 infrastructure engineer (query DB, CAS, coordinator);
- 1 tools engineer (LSP, formatter, package manager);
- 0.5 technical writer / DX.

A solo developer should cut P5 and P6 from the first year and focus on
P1–P4.

## What to cut if time is short

1. Web UI (use the JSON API).
2. Live CPU/memory-pressure scheduling (declared resource admission already works).
3. Cross-version ABI (same-toolchain sharing captures most value).
4. LTO (correctness first).
5. Windows.
6. Multi-shot effects.
7. LSP completion/navigation/rename (CLI `saqfmt`/`saqlint` and LSP formatting/code actions already exist).
8. Registry (path/git dependencies first).

## v1 acceptance

- [x] `saq build` produces a native binary.
- [ ] `saq check` is incremental and under 100 ms p50.
- [ ] `saq test` runs tests in parallel.
- [x] the LSP provides diagnostics (navigation is a stub).
- [x] two clients share one server cache with no recompilation.
- [x] cache GC respects pins, leases and roots.
- [ ] the ABI conformance suite passes for the frozen subset.
- [ ] a server restart loses no durable state (SQLite is already durable; recovery is untested).
- [x] documentation covers install, first project, cache operations and recovery.

## Status snapshot

| Phase | Status |
|---|---|
| P0 | done |
| P1 | partial: name/type/effect checking, NLL lifetimes, traits (`dyn A + B`, upcasting), coherence/orphan rules, associated types, thread-local runtime effects, generics, async state machines, work-stealing task spawn/join/cancel/shutdown, structured scopes, Send checking and path-sensitive async destructors for task parameters/locals/results with field/generic glue; explicit lifetimes, aggregate continuation values and answer-type polymorphism pending |
| P2 | partial: canonical IR v9 → IR-native LLVM → clang executable, async state machines, work-stealing task runtime, DWARF/dSYM debug info, async helper source mapping/pretty printers, `saqdbg`, persisted/distributed ThinLTO; formal ABI lowering pending |
| P3 | partial: ActionKey, interface hash, local action cache, canonical IR, persistent check queries, function-granular value/body reuse, project-wide module/function dependency cache, cross-package graph invalidation, IR-keyed codegen cache, incremental project linking, LRU/byte-budget eviction and a persistent package metadata cache with signing/vendoring, durable publisher accounts/rotation and a transparency log |
| P4 | partial: leases, roots, GC, actions, worker claim/lease/heartbeat/complete, resource-aware admission (capabilities/CPU/memory/max_threads/sandbox), sandboxed worker execution with retained failure logs, worker auth, per-host quotas, opt-in live load/memory-pressure admission, action priorities, remote source build, digest verification, manager default optimization/compiler version, artifact target/optimization variants, package/module reference reconciliation, authenticated remote `/v1/inventory` querying/reconciliation, periodic maintenance GC, monitor/dashboard, client heartbeat watch and cooperative priority preemption; preemption of actions held by non-claiming clients remains pending; TLS/mutual auth and a packaged agent SDK are deferred (docs/17 section F) |
| P5 | partial: manifest/lockfile/resolver, registry, LSP diagnostics + formatting/code actions + definition/completion/rename/hover/signature help/semantic tokens + workspace index/references and mid-request cancellation, `saqfmt`, `saqlint`, `saq test`, `saqdoc` and `saqdbg`; completion resolve and multi-package workspace resolution remain deferred |
| P6 | partial: versioned `AbiHost`/minor-range admission, cross-compiler stable-boundary checks, async/effect/generic-dictionary contract checks, a versioned fixture matrix (+ CLI gate), and an old-artifact/current-module link+run test; cross-version associated-type/impl reconstruction, a produced binary exercising async/effect/dictionary symbols, and Windows target conformance pending |
