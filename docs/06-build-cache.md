# 06 — Build Graph and Cache

## The rule

> Cache identity is the hash of the complete semantic input closure.

Not a path. Not an mtime. Not a compiler version string alone. If an input can
change the output, it must be in the key. If it cannot, it must not be in the
key (or the hit rate collapses).

The v0 implementation lives in `saqima-build`. The `ActionKey` type makes the
input surface explicit, canonicalizes it and hashes it with BLAKE3.

## Action graph

A build is a DAG of actions:

```text
source blob
   |
   v
parse(file) -> AST blob
   |
   v
interface(module) -> .smi
   |
   v
check(module, dependency interfaces) -> diagnostics + typed HIR
   |
   v
codegen(module, target, profile) -> object
   |
   v
link(objects, libraries) -> binary
```

Each node is an `Action`:

```text
BuildAction
  key: ActionKey
  inputs: [(name, content_hash)]
  outputs: [(name, artifact_kind)]
  priority
  timeout
```

Actions are content-addressed, immutable and single-flight.

## ActionKey

```text
ActionKey
  schema_version
  action_kind
  module
  source_hash
  compiler_fingerprint
  target_triple
  cpu_features[]
  sdk
  deployment_target
  optimization
  codegen_flags[]
  feature_flags[]
  env_hash
  module_abi_version
  interface_format_version
  runtime_abi_version
  dependency_interface_hashes[]   (sorted)
  dependency_implementation_hashes[] (sorted)
```

### Why each field is there

| Field | Why |
|---|---|
| schema_version | key layout changes invalidate old entries |
| action_kind | parse and codegen of the same source are different actions |
| module | symbol/name resolution and module identity |
| source_hash | the actual source bytes |
| compiler_fingerprint | codegen behavior changes between compiler builds |
| target_triple | calling convention, object format, OS |
| cpu_features | instruction selection and ABI-relevant features |
| sdk / deployment_target | macOS/Linux platform ABI and availability |
| optimization | codegen output varies |
| codegen_flags | panic strategy, sanitizers, debug info, relocation |
| feature_flags | conditional compilation |
| env_hash | only an allowlist, never the whole environment |
| ABI/interface/runtime versions | compatibility of the artifact format |
| dependency interface hashes | type checking invalidation |
| dependency implementation hashes | codegen invalidation (generics, inline, LTO) |

### Canonicalization

- sort and dedupe `cpu_features`, flags and dependency hashes;
- sort environment allowlist pairs;
- never include absolute paths, timestamps, process IDs or hostnames;
- require stable struct field order in the serialized form.

### What must not be in the key

- the absolute workspace path;
- the current time;
- the full process environment;
- output paths;
- secrets;
- retry counts or scheduling hints.

## Cache layers

| Layer | Key | Value | Invalidated by |
|---|---|---|---|
| L0 source | content hash | source bytes | new source |
| L1 parse | source hash + parser version | AST | parser/compiler change |
| L2 interface | public signature closure | `.smi` | public change |
| L3 check | interface hash + dependency interfaces | diagnostics + typed HIR | interface change |
| L4 codegen | impl hash + target + profile | object/bitcode | private body or codegen change |
| L5 link | object hashes + linker version/flags | binary | any linked object or linker change |

The L2/L4 split is the early-cutoff mechanism: a private body change stops at
L4.

Query results (check, function-granular canonical IR and IR-keyed codegen) are
stored in a separate persistent SQLite query database with LRU/byte-budget
eviction; see
[`24-query-database.md`](24-query-database.md). Query values are memoized
computations, not CAS artifacts.

## CAS layout

```text
<root>/
  objects/aa/bb/<blake3-hex>
  tmp/<hash>.<pid>.<counter>
```

Properties:

- writes go to `tmp`, then `rename` into place;
- a reader never sees a partial object;
- `put_verified(expected, bytes)` verifies the hash before publishing;
- identical bytes are deduplicated across all modules and repos;
- object metadata (kind, size, last use, recompute cost) lives in SQLite, not in
  the object.

### Storage efficiency

- zstd compression for large text/debug objects (later);
- APFS `clonefile` / Linux reflink for worktree checkouts and local caches;
- chunked CAS for very large artifacts (later);
- content dedup is automatic; path dedup is not.

## Hermeticity

A shared cache is only sound if the build does not read ambient state.

Required:

- declared inputs only;
- no network during codegen;
- no undeclared environment variables;
- normalized paths in debug info;
- deterministic archives and symbol ordering;
- `SOURCE_DATE_EPOCH` fixed;
- explicit locale and timezone;
- no random seeds except a keyed deterministic seed.

The sandbox enforces this. The cache key also includes an allowlist hash so that
a build that accidentally depends on an allowlisted variable changes its key.

## Single-flight

Identical action keys must produce one build, not N.

```text
submit(action):
  if action.key in queue:
      waiters[key] += 1
      return Deduplicated
  else:
      queue[key] = action
      waiters[key] = 1
      return New
```

Rules:

- a waiter receives the same result as the submitter;
- cancelling one waiter does not cancel the build if other waiters remain;
- the build is cancelled only when all waiters cancel;
- the queue lock is held for the map operation, not for the build;
- distributed locks use a fencing token / epoch so a crashed server cannot
  leave a permanent lock.

## Local-first execution

The default is:

1. client computes the action key;
2. client checks its local CAS;
3. client checks the server index;
4. if miss, client compiles locally;
5. client publishes the result to the server CAS;
6. server records the artifact and root.

Remote execution is opt-in. This avoids turning the server into a throughput
bottleneck and a single point of failure.

## Early cutoff in practice

Example:

```text
A: pub fn f(x: i32) -> i32 { x + 1 }   // body changes to x + 2
B: pub fn g(x: i32) -> i32 { A::f(x) }
C: pub fn h(x: i32) -> i32 { B::g(x) }
```

1. A's `ImplHash` changes; A re-codegens.
2. A's `InterfaceHash` is unchanged.
3. B does not re-typecheck.
4. If B statically links A, B relinks; it does not recompile.
5. C may not change at all if B's interface and implementation hash are stable.

If A adds `pub fn new_api()`, A's `InterfaceHash` changes; B and C re-typecheck
only if they depend on the changed interface.

## Cache miss reasons

Every miss must be classified and counted:

- `no_entry`: never built;
- `key_mismatch`: an input differs;
- `evicted`: was present, GC removed it;
- `corrupt`: hash verification failed;
- `in_flight`: another build is running;
- `unsupported_target`;
- `compiler_changed`.

This taxonomy is how you debug a hit-rate regression. Without it, "the cache is
slow" is unactionable.

## Metrics

- hit rate by action kind and by repo;
- miss reason distribution;
- deduplicated actions / total actions;
- bytes served from CAS vs rebuilt;
- p50/p95 action duration;
- queue wait time;
- CAS growth and GC reclaim rate;
- artifact reuse count.

## Remote execution boundary

`ActionSpec` v2 carries a scheduler requirements block in addition to the
compiler/module/source inputs. Requirements are placement metadata only; they
are not part of `ActionKey` and cannot change artifact bytes.

- The client queues an action with `requirements` (capabilities, min CPU,
  memory, sandbox).
- The server stores requirements with the queued action and only dispatches it
  to a worker whose registered capacity satisfies them.
- The worker rechecks its own declaration before execution.
- A sandboxed worker runs the action in a child process with isolated
  `work`/`home`/`tmp` directories, an environment allowlist, and OS CPU/memory
  limits. Inputs are written into the sandbox; the output artifact is read and
  published to CAS before completion.
- Failed sandboxes are retained with logs; successful sandboxes are removed.
- Cache lookup by ActionKey remains independent of the executing worker or
  sandbox, so a retry on another worker hits the same artifact.

## Security

- Every upload is hash-verified.
- Artifacts from untrusted clients go to a quarantine namespace until verified.
- A build action that reads undeclared inputs is rejected or marked
  non-cacheable.
- Keys must not contain secrets; environment allowlists are explicit.
- Cache poisoning is a key-completeness bug first and a cryptographic bug second.

## Implementation status

| Feature | v0 |
|---|---|
| ActionKey with full input surface | implemented |
| canonical sorting/dedup | implemented |
| single-flight queue | implemented |
| local CAS with atomic writes | implemented |
| local action cache (ActionKey → executable) | implemented |
| shared server action lookup by ActionKey | implemented |
| SQLite artifact/root storage | implemented |
| interface/impl hash split | interface done; impl hash fields exist but are not populated yet |
| query database | implemented |
| remote worker protocol | implemented (resource-aware claim, sandboxed worker) |
| remote worker sandbox (dirs/env/CPU limits/log retention) | implemented |
| compression/reflink | planned |
| miss-reason telemetry | partial (`cache: hit` / `cache: miss`); taxonomy planned |

## Tests

- key sensitivity: every semantic field changes the digest;
- key stability: order of dependency hashes and flags does not matter;
- single-flight: N submitters, one build;
- CAS: dedup, atomic write, wrong-hash rejection;
- early cutoff: private change does not change the interface hash;
- reproducibility: double build byte equality;
- chaos: kill a worker mid-build, verify no partial artifact is published.
