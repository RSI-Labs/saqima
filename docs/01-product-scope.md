# 01 — Product and Scope

## Vision

Saqima is a language and build infrastructure for **many agents, one codebase,
one shared cache**.

The language exists because existing languages force a bad trade at the module
boundary: either you get a stable C ABI and give up generics, async and
expressive types, or you get those features and give up cross-version binary
reuse. Saqima's thesis is that a **small frozen boundary ABI** plus a **large
unstable internal ABI** can have both, if the boundary is designed first.

The infrastructure exists because build caches are usually one-way: a client
asks "do you have it?", the server answers yes or no, but nobody owns the
question "should this artifact still exist?". With a thousand ephemeral agents,
that question becomes the difference between a useful cache and a full disk.

## Personas

### 1. The solo systems developer

Wants fast incremental builds, a good LSP, C interop, and no surprise cache
growth. Cares about debuggability and deterministic builds more than raw
throughput.

### 2. The AI-agent fleet operator

Runs 10–1000 coding agents against many worktrees of the same repository. Each
agent is ephemeral, bursty and untrusted-ish. The operator cares about:

- duplicate build elimination across agents;
- disk quotas and automatic cleanup;
- isolation between agents;
- an audit trail of who used what;
- fast cold start from a shared base commit.

### 3. The platform / build team

Owns the compiler, the cache, the package registry and CI. Cares about:

- stable artifact identities;
- ABI compatibility across compiler upgrades;
- observability and failure recovery;
- supply-chain security;
- cost attribution.

### 4. The language implementer

Needs a compiler that is a library, not a monolith: a query database that the
CLI, LSP and build coordinator can all call; small crates with explicit
dependencies; a test suite that can prove cache correctness.

## Jobs to be done

1. "Check this file and tell me what changed, in under 100 ms."
2. "Build this module without rebuilding the world."
3. "Reuse the object another agent already built."
4. "Tell me why this artifact is still on disk, and delete it if nobody needs it."
5. "Publish this package as source, interface, binary or all three."
6. "Run this build on a remote worker without giving it my filesystem."
7. "Show me the dependency graph, the build graph and the artifact graph."
8. "Survive a server restart, a network partition and a full disk."

## v1 scope

v1 is deliberately narrower than the draft.

### In scope

- One language edition, one compiler implementation, Linux/macOS on x86-64 and
  ARM64.
- Structs, enums, traits, generics, ownership, effects, async/await.
- LLVM code generation for the supported targets.
- Single-machine Global Manager with SQLite and a local CAS.
- Many agents on one machine: native, Docker and remote clients.
- Package manifest and lockfile; registry protocol design; source and binary
  package formats.
- LSP: diagnostics, navigation, completion, formatting.
- ABI v1: frozen boundary subset and conformance suite.
- Same-toolchain artifact sharing across repos and agents.

### Out of scope for v1

- Cross-compiler-version binary sharing for arbitrary modules. Only the frozen
  boundary subset is promised; everything else requires a matching compiler
  fingerprint.
- Windows as a first-class target (design for it, ship later).
- GPU/NPU backends.
- Full algebraic effect handlers with multi-shot continuations. v1 supports
  capability-style effects and one-shot handlers.
- Distributed consensus / multi-server HA. v1 has one server and a documented
  recovery procedure.
- A public package registry with monetary billing.
- Self-hosting the compiler.

## Product principles

1. **Correctness before hit rate.** A wrong cache is worse than a slow build.
2. **Local-first.** The server coordinates; it is not on the critical path for
   every compile.
3. **Boring formats.** JSON for v0 interfaces, SQLite for v0 state, BLAKE3 for
   identity. Optimize only after the semantics are stable.
4. **Everything is queryable.** No important state lives only in a log line.
5. **Agents are first-class but untrusted.** Every agent action is attributable
   and revocable.
6. **Delete only what can be rebuilt.** Source packages and local-only work are
   never garbage-collected by the artifact policy.

## Success metrics

### Compiler

- p50 `saq check` under 100 ms on a 10k-line project.
- p50 single-file rebuild under 1 s.
- Diagnostic latency under 50 ms for an edit in the LSP.
- No semantic difference between incremental and clean builds.

### Cache

- Hit rate above 80% on unchanged dependency graphs.
- Duplicate build rate below 1% across 100 concurrent agents.
- Zero stale artifacts in the correctness suite.
- Storage converges under quota within one GC cycle.
- Artifact bytes saved vs. per-agent caches: > 60% at 10 agents.

### ABI

- Frozen boundary subset passes the conformance matrix across at least two
  compiler versions.
- No silent layout change: every ABI-breaking change is detected by the loader.
- Cross-module async works through the handle protocol, not through compiler
  layout sharing.

### Operations

- Server restart loses no durable state.
- A network partition never deletes a cache entry.
- A full disk triggers emergency GC before failing a build.
- Every artifact has a traceable root: lease, pin or repo.

## Risks

| Risk | Impact | Mitigation |
|---|---|---|
| Stable ABI with generics/async is under-designed | project-defining | freeze the boundary first; keep internal ABI unstable |
| Scope explosion (language + compiler + LSP + package manager + distributed cache) | never ships | phased roadmap; language-agnostic coordinator API; cut UI early |
| Cache key misses an input | silent wrong binaries | complete input closure, hermetic sandbox, miss-reason telemetry |
| Reference graph drifts | disk full or data loss | reconcile from manifests, leases, never delete sole source |
| LLVM build/install friction | contributors blocked | textual LLVM IR + system `clang`; deterministic stub remains for cache-only tests |
| Multi-tenant cache poisoning | security incident | signing, sandboxing, trust tiers |
| Agent workload is burstier than expected | poor hit rate | prewarm on checkout, worktree-aware keys, measure |

## What "done" looks like for v1

A user can:

1. Install `saq`.
2. Create a `saqima.toml`.
3. Write a program using structs, enums, traits, generics, ownership and async.
4. Run `saq check`, `saq build`, `saq test`.
5. Start a Global Manager.
6. Run ten agents on ten worktrees and observe one build per unique action.
7. Set a 50 GB cache quota and watch GC keep the disk under it.
8. Kill the server, restart it, and lose no durable state.
9. Open the project in an editor and get diagnostics and navigation from the
   same compiler.
