# 13 — Testing and Conformance

## Principle

A cache bug is worse than a compiler bug: it silently returns the wrong binary.
Testing therefore prioritizes **identity and correctness** over features.

## Test pyramid

```text
                 /\
                /  \        agent-scale simulation (100/1000 agents)
               /----\       chaos: kill -9, partition, disk full
              /      \      ABI conformance matrix
             /--------\     cache correctness / reproducibility
            /          \    integration: CLI, server, CAS
           /------------\   unit + property + snapshot
```

### Unit tests

- Every crate has unit tests.
- Parser: snapshot tests for each construct, negative tests for diagnostics.
- Interface: private changes never change the hash; public changes always do.
- ActionKey: every semantic field changes the digest; order independence.
- CAS: roundtrip, dedup, atomicity, wrong-hash rejection.
- DB: leases, roots, reachability, cost ordering, trash/purge.

### Property tests

- Random token streams never panic the lexer/parser.
- Random action keys: adding a semantic input always changes the digest.
- Random DAGs: reachability from roots is monotonic under added edges.
- CAS: `put` then `get` returns identical bytes for random payloads.

### Snapshot tests

- `.smi` JSON for representative modules.
- Diagnostics for each error code.
- CLI JSON output.

## Cache correctness suite

This is the most important suite in the project.

### Random build graphs

Generate a DAG of modules with random public/private changes. For each edit:

1. compute the expected invalidated set from the interface/implementation
   hash rules;
2. run the incremental build;
3. assert the actual rebuilt set equals the expected set;
4. assert the output binary is identical to a clean build.

### Crash injection

- kill the server between CAS write and DB commit;
- kill a worker mid-object;
- crash the client after publish but before root creation;
- corrupt a CAS object;
- full disk during write.

Assertions:

- no partial object is visible;
- no artifact is served for a key it does not match;
- recovery converges to a consistent state;
- no reachable artifact is deleted.

### Reproducibility

- Build the same action twice in different directories and on different
  machines with the same toolchain.
- Compare bytes.
- If bytes differ, fail and report the first differing section.
- Debug info paths and timestamps are the usual culprits.

### GC correctness

- root protects a transitive dependency chain;
- expired root makes the chain collectable;
- pin protects an unreachable artifact;
- trash is reversible;
- purge removes bytes and DB rows;
- a client release removes only its roots;
- a lease expiry never deletes a pinned artifact.

## ABI conformance

The matrix:

| Dimension | Values |
|---|---|
| compiler | at least two versions |
| target | linux-x86_64, linux-aarch64, macos-aarch64, macos-x86_64 |
| optimization | debug, release |
| module build | independent, same workspace |
| language | C interop, native |

Each cell tests:

- primitive size/align;
- struct offsets/padding;
- enum discriminants;
- function calls with all stable types;
- ownership transfer and destruction;
- error status propagation;
- async poll/cancel/destroy;
- effect handler invocation;
- generic dictionary/shim;
- rejection of incompatible artifacts.

The test compiles a producer module and a consumer module separately, links
them, runs them, and compares the result to a reference.

## Chaos and operations tests

- server restart under load;
- network partition longer than a heartbeat interval;
- clock skew;
- DB lock contention;
- CAS directory permission errors;
- quota exceeded;
- worker draining during a build;
- 100 clients registering/releasing in a loop.

## Performance benchmarks

Track regressions in CI:

- lexer/parser throughput (MB/s);
- type check latency on a synthetic 10k-line project;
- incremental edit latency;
- single-file codegen time;
- link time;
- CAS put/get throughput;
- artifact dedup ratio;
- GC pause and reclaim rate;
- server request latency at 1/10/100 concurrent clients;
- memory usage per client.

Benchmarks are stored as JSON with a rolling baseline. A regression above 10%
fails the PR unless explicitly acknowledged.

## Agent-scale simulation

Simulate agents with:

- N worktrees of one repo;
- random edits to disjoint files;
- random build/check/test commands;
- random client disconnects;
- a shared Global Manager.

Measure:

- duplicate builds;
- cache hit rate;
- bytes stored per repo;
- p50/p95 build latency;
- GC behavior;
- server CPU/memory.

Target: 100 agents on one machine, design path to 1000.

## CI pipeline

```text
fmt -> clippy -> unit tests -> integration tests -> cache correctness
    -> reproducibility -> ABI matrix -> benchmarks -> chaos (nightly)
```

Release gates:

1. all tests pass;
2. no stale-artifact repro;
3. reproducibility passes on two machines;
4. ABI matrix passes for the frozen subset;
5. benchmark regression within budget;
6. security review for new boundary code.

## Current v0 evidence

```bash
cargo test --workspace
```

The workspace includes over one thousand tests across 28 crates plus the real-process
`scripts/e2e-10-clients.sh` multi-repository check, covering lexer, parser,
type/effect/ownership checking, generic structs/enums/methods and generic
receivers, trait-bound solving, multi-trait `&dyn A + B` dispatch/upcasting and header vtables,
associated-type projections, runtime effect
 handlers and vtable dispatch, thread-local handler isolation, stackful multi-shot effects with cross-function/module continuations, async state machines/poll/suspension,
async task spawn/join/cancel and threaded dispatch,
canonical IR hashing, per-function IR identities, persistent check/codegen memoization, project-wide module/function incremental caches, per-module project IR/object caching, remote worker claims/leases/remote builds, work-stealing executor/shutdown/async drop, C FFI declarations/calls with unsafe-block enforcement, explicit C export ownership/safety contracts with `.smi` round-trip, stable plugin descriptor/capability validation and runtime loading, compiler-generated `#[plugin]` descriptors and shared-library packaging, `.smi` associated-type/GAT metadata with projections and `dyn` bindings, Windows x64/ARM64 target platform conformance, Windows SEH unwind-table emission and x86_64 PE cross-link validation, C callback/function-pointer signatures and indirect calls, variadic C declarations/calls with default argument promotions and public `.smi` round-trip, generated C headers for FFI exports/declarations, ABI-safe C header import into Saqima modules with include resolution, macro expansion, conditional compilation and typedef resolution, C-exported Saqima definitions with unmangled wrappers, synchronous and async `requires`/`ensures` runtime contracts (first-poll entry, async return/tail ensures), generic and tuple struct invariants checked at construction/assignment with per-instantiation substitution, supertrait upcasting/expanded vtables, dyn associated bindings/GAT projections, canonical formatting/comment preservation, AST lint rules, LSP formatting/lint actions, definition/completion/rename/hover/signature help/semantic tokens, bounded GAT trait objects, incremental project linking, DWARF/dSYM/LLDB debug info with per-statement/per-await mapping, async pretty printers and WinDbg NatVis/JS helpers, persisted/distributed ThinLTO objects/index linking, trait coherence/orphan checks, trait-impl specialization with specificity-based static/vtable dispatch, LSP workspace index/references/cancellation, path-sensitive/field/generic structured-concurrency scopes/Send checking, user-defined async destructors, resource-aware worker admission/sandboxing, cooperative priority preemption, task-aware structured process scopes/cancellation, poll-based reactor readiness/timers, panic abort/unwind propagation including assertions, allocator system/tracking modes with fail-after injection and arenas, generic enum methods and reference receivers, enum struct-variant construction/patterns and generic unit-variant inference, expected-type propagation into call/enum-variant/match expressions, `?` propagation for `Result`/`Option` with explicit `into_error` conversion, `ok`/`err` conversions, resumable `catch` panic recovery with nested frames and sync/async statement-granularity `resume()`, awaits inside async bodies/handlers and frame cleanup on return/break/continue/`?`, async `Result` returns and nested enum payloads, non-blocking implicit-await `timer_sleep_ms` across workers (including a single worker), generic `Vec<T>`/iteration, `Queue<T>` with half-consumed front compaction, a common `Iterator` trait with map/filter pipelines, first-class function pointers and indirect calls, generic function values monomorphized at use sites (including async wrappers through the task state machine), 128-bit integer literals with range checking, capture-by-value closures lowered to records, NLL lifetimes for iterator/aggregate borrow views, explicit lifetime parameters/annotations, use-site lifetime arguments, higher-ranked function-pointer/where binders and declared outlives bounds, `Box<T>` owning indirection, path-sensitive and scope-complete synchronous drop glue (including break/continue and branch merges) and boxed recursive enums, recursive nested payload pattern matching, or-patterns and match guards (including awaited async guards), and real `std.collections`/`std.core`/`std.math`/`std.io`/`std.time` modules, `Process` effect checks, argv/env/cwd/stderr process APIs, Ed25519 package signing with durable publisher accounts/rotation/transparency, vendoring and persistent package cache, cross-version ABI admission/link/run, method-bearing disjoint impl keys, cross-version `.smi` gate/typechecking, binary `.smi` codec/signing, parallel `#[test]` discovery/run/caching, documentation extraction/JSON/HTML, package graph invalidation, generic-impl dynamic dispatch, per-function dependency hashing/skipped body checks, IR-native LLVM codegen/linking,
function-granular reuse, LRU/byte-budget eviction,
 enum struct/nested payload layouts, LLVM compilation and execution, project ordering/interface hashes/
cross-module imported methods, generics, generic layouts and private-helper
closure, interface hashing, ABI
compatibility, ActionKey sensitivity, action-cache hits,
CAS, SQLite reachability/GC, server endpoints and dashboard/metrics, client
cache, package resolution, LSP JSON-RPC and the runtime bridge.

### Language correctness regressions added 2026-12-04

- fail-closed restricted visibility, enum discriminants, import aliases/globs
  and unsupported modifiers;
- quoted attribute arguments with stable formatter/interface hashes;
- nested references (`&&T`, `&&value`) through parser, formatter and native
  code generation;
- nested tuple field selectors (`.0.1`) and one-element tuple patterns;
- generic-bound type arguments preserved by `saqfmt`;
- lifetime-qualified `self` parameters;
- order-independent transitive effect inference for private functions/methods,
  including `handle` masking and spawned-task isolation;
- checked float-to-integer casts (NaN, infinity, signed and unsigned bounds);
- non-moving `String` equality.

The details and per-fix test names are in
[`25-language-correctness-audit.md`](25-language-correctness-audit.md).

## Not yet implemented

- two-phase borrow edge cases and the full NLL conformance corpus;
- selective-import name filtering (currently rejected, not silently widened);
- `pub(crate)`/`pub(super)` visibility and explicit enum discriminants;
- the full cross-version ABI matrix;
- chaos suite;
- agent-scale simulator;
- benchmark CI.
