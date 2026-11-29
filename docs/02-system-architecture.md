# 02 — System Architecture

## Component map

```mermaid
flowchart TB
  subgraph Clients
    CLI[saq CLI]
    LSP[Language server]
    Agent[Agent / CI]
  end

  subgraph ControlPlane[Global Manager]
    API[HTTP API]
    Reconcile[Reconciler]
    Scheduler[Scheduler]
    GC[GC / cost model]
    DB[(SQLite)]
  end

  subgraph DataPlane[Artifact plane]
    CAS[(Local CAS)]
    RemoteCAS[(Remote CAS / registry)]
  end

  subgraph CompilerPlane[Compiler]
    QDB[Query database]
    Frontend[Lexer / parser / typeck / borrowck]
    IR[Canonical IR]
    LLVM[LLVM backend]
    Linker[Linker]
  end

  Workers[Local / remote workers]

  CLI --> API
  LSP --> QDB
  Agent --> API
  API --> DB
  API --> Reconcile
  Reconcile --> DB
  Scheduler --> DB
  Scheduler --> Workers
  Workers --> Frontend
  Frontend --> QDB
  QDB --> IR
  IR --> LLVM
  LLVM --> CAS
  Linker --> CAS
  CAS <--> RemoteCAS
  GC --> DB
  GC --> CAS
```

## Four planes

Saqima separates four planes so that a failure in one does not corrupt another.

| Plane | State | Mutability | Owner |
|---|---|---|---|
| **Source** | repositories, manifests, lockfiles | user-owned | client / VCS |
| **Interface** | `.smi` artifacts, interface hashes | immutable | compiler / registry |
| **Artifact** | objects, bitcode, binaries, debug info | immutable, rebuildable | CAS |
| **Control** | clients, leases, roots, build actions, workers | mutable, reconciled | Global Manager |

The original draft used "dependency" for all of these. The implementation
deliberately separates them because their lifecycles differ:

- Source can be irreplaceable. Never GC the only copy.
- Interfaces and binaries can be rebuilt, but are expensive.
- Client registrations are ephemeral and lease-based.

## Request flow: `saq build`

```mermaid
sequenceDiagram
  participant A as Agent/CLI
  participant C as Client SDK
  participant M as Global Manager
  participant S as Scheduler
  participant W as Worker
  participant K as CAS
  participant D as SQLite

  A->>C: build(request)
  C->>M: POST /v1/clients (register, lease)
  M->>D: upsert client + lease
  C->>C: resolve manifest/lockfile
  C->>C: build action graph
  C->>M: action keys lookup
  M->>D: check artifacts + in-flight actions
  alt cache hit
    M-->>C: artifact descriptors
    C->>K: fetch by hash
  else miss
    M->>S: enqueue action (single-flight)
    S->>W: dispatch
    W->>W: compile
    W->>K: publish immutable objects
    W->>M: complete action + artifacts
    M->>D: record artifacts, roots, edges
    M-->>C: result
  end
  C-->>A: build result
```

The client is allowed to compile locally and only use the server for cache
lookup and publication. The server is not in the hot path of every compiler
invocation.

## Deployment modes

### Native

Client and server on the same machine. The client talks to the server over
loopback HTTP (or a Unix socket in a later revision). The server may read the
repo path directly for reconciliation.

### Local Docker

The client runs in a container; the server runs on the host. The container
reaches the host through the Docker network. Paths are mapped explicitly; the
server never assumes the container path equals the host path.

### Remote

The client and server are on different machines. The client uses outbound
HTTP/2 or WebSocket connections. The server does **not** require an inbound
port on the client. Artifacts move through the CAS by digest, not by shared
filesystem paths.

## Trust boundaries

| Boundary | Threat | Control |
|---|---|---|
| Agent → server | forged references, cache poisoning | client identity, signed/verified artifacts, quotas |
| Server → worker | executing untrusted build scripts | sandbox, read-only inputs, no network, resource limits |
| Worker → CAS | publishing wrong bytes | hash verification on upload and download |
| Registry → client | supply-chain attack | signatures, checksums, provenance, lockfile pinning |
| Docker → host | path escape | explicit mounts, no host path trust |
| Remote → client | inbound request abuse | outbound connections only; capability tokens |

## Storage layout

```text
.saqima/
  manager.db            SQLite: clients, leases, artifacts, roots, actions
  cas/
    objects/aa/bb/<hex> immutable content-addressed bytes
    tmp/                atomic write staging
  cache/                optional client-local CAS
  logs/                 structured logs (rotation configured)
```

The manager database and CAS are independent. The database can be rebuilt from
the filesystem plus manifests; the CAS can be rebuilt from sources. Neither is
the sole source of truth.

## Core invariants

1. **Artifact immutability.** A published artifact is never overwritten. A new
   input produces a new key and a new object.
2. **Complete identity.** Every artifact key includes the full semantic input
   closure: compiler fingerprint, target, flags, dependencies, environment
   allowlist.
3. **Interface early cutoff.** A private implementation change must not
   invalidate downstream modules.
4. **Reachability safety.** A reachable, pinned or leased artifact is never
   evicted.
5. **No sole-copy deletion.** The GC never deletes the only copy of source that
   cannot be reconstructed.
6. **Lease-based liveness.** A client that stops heartbeating becomes suspect,
   then expires; it never deletes a cache on a single failed request.
7. **Atomic publication.** An artifact becomes visible only after its bytes are
   fully written and hashed.
8. **Failure isolation.** Server down, CAS down, or worker down degrades to
   local builds; it does not corrupt state.

## Failure modes

| Failure | Expected behavior |
|---|---|
| Server unreachable | client builds locally; queues publication; syncs later |
| Client loses network | lease expires after grace; roots released; cache not deleted immediately |
| Worker crashes mid-build | action lease expires; another worker retries; partial outputs are discarded |
| CAS object corrupt | hash verification fails; artifact is quarantined and rebuilt |
| Disk full | emergency GC; reject new publishes; never truncate an existing object |
| Database corrupt | restore from backup; rescan CAS and manifests; rebuild reference graph |
| Compiler upgrade | cache key changes; old artifacts remain until their roots expire |
| Clock skew | lease expiry uses server time; client timestamps are advisory |

## Why not just Bazel/sccache?

Bazel and sccache solve lookup, deduplication and remote execution. They do not
solve ownership:

- who is still using this cache entry?
- why is it retained?
- when is it safe to delete?
- how do we keep a durable copy of the only source that produced it?

Saqima keeps the proven parts (content addressing, action graphs, single-flight)
and adds the missing part: a reference graph with leases, pins, trash and
cost-aware eviction, reconciled from manifests and filesystem state.

## Why not put the language and the cache in one crate?

They change at different speeds and have different trust models. The coordinator
API is designed to be language-agnostic at the action level: an action has
inputs, outputs and a complete key. Saqima is the first native producer, but a
clang or rustc wrapper could submit actions with the same protocol. This keeps
the infrastructure testable before the language is complete.

## Implementation status

| Component | v0 status |
|---|---|
| Lexer/parser | implemented for the 0.1 subset |
| Interface `.smi` | JSON model + canonical hash |
| ABI descriptor | model + compatibility checks |
| ActionKey + action cache | implemented with complete input surface |
| CAS | local, atomic, BLAKE3 |
| SQLite graph | clients, leases, artifacts, deps, roots, GC, actions, workers |
| Server | artifacts, roots, GC, actions, workers, dashboard, metrics |
| Client | HTTP + shared action lookup + local cache |
| Compiler | parser + type/effect/ownership checking + typed HIR; project multi-module loader/linker |
| LLVM | textual LLVM IR + clang executable + deterministic stub |
| LSP | diagnostics, framing and JSON-RPC dispatch |
