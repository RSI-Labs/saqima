# 07 — Global Manager

## Responsibilities

The Global Manager owns:

- client registration and leases;
- the repository/package/module graph;
- the artifact index and reference graph;
- pins, trash and cost-aware GC;
- the build action queue and single-flight;
- worker registry and dispatch;
- quotas, observability and audit.

It does **not** own:

- source code (the repo/VCS owns it);
- the compiler (workers run it);
- package publishing policy (the registry owns it);
- user secrets.

## Three lifecycles

This is the most important correction to the original draft.

### Source packages

- Durable, possibly the only copy.
- Retained by repo roots and explicit pins.
- Never deleted by artifact GC.
- Backed up or mirrored if local-only.

### Build artifacts

- Rebuildable from source + toolchain.
- Retained by reachability from roots.
- Evicted by cost-aware policy.
- Trashed, then purged after a grace period.

### Client registrations

- Ephemeral.
- Lease-based.
- Heartbeat-renewed.
- Expire to `suspect`, then release roots.

One refcount policy cannot serve all three. Mixing them causes either data loss
or a cache that never shrinks.

## Reference graph

```text
Client 1──* Repo 1──* Package 1──* Module 1──* Artifact
                                                │
                                                ├── ArtifactDependency (DAG)
                                                └── Root (lease | pin | repo)
```

### Roots

A root is a reason to keep an artifact alive.

```text
Root
  id
  kind: lease | pin | repo
  owner_id: client id, user id or repo id
  artifact_id
  created_at
  expires_at   (0 = never)
```

Reachability:

```sql
WITH RECURSIVE reachable(id) AS (
    SELECT artifact_id FROM roots
    WHERE expires_at = 0 OR expires_at > now
    UNION
    SELECT d.to_artifact
    FROM artifact_deps d
    JOIN reachable r ON d.from_artifact = r.id
)
SELECT * FROM artifacts
WHERE state = 'ready' AND id NOT IN (SELECT id FROM reachable);
```

This is implemented in `saqima-db::gc_candidates`.

## Reconciliation, not reporting

Clients can crash, be killed, lose the network or disappear. Reports are hints.
The server reconciles:

```text
desired state: manifests + lockfiles + repo scans
observed state: filesystem, CAS, client heartbeats
difference: actions, roots, warnings
```

### Client lifecycle

```text
register -> active
heartbeat -> active
missed heartbeats -> suspect
lease expires -> roots released, client offline
explicit delete -> roots released immediately
```

A single failed request must never delete a cache. The remote-client rule from
the draft ("if the client cannot be reached, delete all its modules") is
replaced by:

1. lease expiry (hours/days, configurable);
2. a grace period;
3. release of roots, not deletion of artifacts;
4. artifact GC only after it becomes unreachable.

### Source of truth

- **Repo dependencies:** manifest + lockfile, verified by scanning.
- **Build artifacts:** CAS + action keys.
- **Client liveness:** leases.
- **Pins:** explicit roots owned by a user or client.

The server may accept client reports for low latency, but a periodic reconcile
is authoritative. `saqima-db` already stores the state needed for this loop.

## GC policy

### Safety constraints (hard)

1. Never evict an artifact reachable from an unexpired root.
2. Never evict a pinned artifact.
3. Never delete the only copy of non-reconstructible source.
4. Never evict an artifact currently being built or served.
5. Never purge a trash object before its grace period.

### Efficiency objective

For each candidate artifact:

```text
recompute_cost = EWMA(observed build time) * resource_weight
                 + network_fetch_cost
                 + rarity_penalty

reuse_probability = f(recent_access, repo count, artifact kind)

eviction_score = (reuse_probability * recompute_cost) / size_bytes
```

Evict the lowest score first. This is the "cost-aware" part of the thesis.

The v0 database orders candidates by `recompute_cost_ms ASC, last_used ASC,
size DESC` as a conservative first approximation. The full score is P4.

### Watermarks

- **soft limit:** start background GC;
- **high limit:** aggressive GC, reject large publishes;
- **hard limit:** emergency GC, reserve free space for the OS and swap.

Reserve at least 20 GB (configurable) on a developer workstation.

### Per-tenant quotas

A single agent must not fill the cache. Each client/repo gets:

- a byte quota;
- an artifact-count quota;
- a publish rate limit.

Quota accounting counts reachable bytes, not raw CAS bytes, so deduplication is
shared fairly.

### Trash and purge

```text
ready -> trash -> purged
```

- `trash` is reversible.
- Purge after a grace period (default 24 h).
- Purging deletes the DB row and the CAS object.
- A pin can rescue an artifact from trash before purge.

## Configuration

`saq server --config server.toml` loads TOML values over the defaults; explicit
CLI flags override the file. Example:

```toml
bind = "127.0.0.1:7878"
db = ".saqima/manager.db"
cas = ".saqima/cas"
lease_ttl_secs = 3600
gc_grace_secs = 86400
worker_lease_ttl_secs = 60
action_lease_ttl_secs = 60
suspect_grace_secs = 300
max_cache_bytes = 1073741824
log_file = ".saqima/manager.log"
max_log_bytes = 10485760
```

- `max_cache_bytes` makes `POST /v1/gc` purge trash until the CAS is within the
  limit. If no reclaimable trash remains the GC report still returns; operators
  can increase the limit or run repository GC.
- `log_file` routes tracing output to a file; `max_log_bytes` rotates the live
  file to `<name>.1` before the next write would exceed the limit.
- `--no-enforce-pressure` lets CLI override a config file that enabled pressure
  admission.

## Client package references

Each client reports the packages it uses:

```text
POST   /v1/clients/{id}/packages              {name,version,source?,source_hash?,interface_hash?}
GET    /v1/clients/{id}/packages
DELETE /v1/clients/{id}/packages/{name}/{version}
GET    /v1/package-references                 [{name,version,clients}]
POST   /v1/clients/{id}/modules               {module,content_hash?,interface_hash?,binary_hash?}
GET    /v1/clients/{id}/modules
DELETE /v1/clients/{id}/modules/{module}
GET    /v1/module-references                  [{module,clients}]
```

- The manager stores one row per `(client, name, version)` with optional
  content/interface hashes.
- `package-references` aggregates the number of clients using each package.
- Removing a reference is explicit; deleting/releasing a client removes all of
  its package rows together with its lease and pin roots. A pin owned by that
  client therefore disappears automatically.
- `POST /v1/reconcile` marks clients whose last heartbeat is older than the
  lease TTL as `suspect`, then releases clients that remain suspect past
  `--suspect-grace` (default 300 s): package rows, pins/roots and leases are
  removed and the client becomes `offline`.
- Module references store the module name plus content/interface/binary hashes
  and aggregate clients per module.
- Package/module references are metadata only: they do not yet trigger
  source/binary fetching or package-level GC.

## Scheduler

### Queue

- keyed by `ActionKey` digest;
- one in-flight build per key;
- waiters are reference-counted;
- priority classes: interactive (LSP), foreground (build), background (GC,
  prewarm);
- priority classes: `interactive`, `foreground` and `background`; claims are
  ordered by priority, then age. A deduplicated action keeps the highest
  priority requested by any waiter;
- resource-aware admission: the scheduler checks declared CPU, memory,
  capabilities and sandbox support, not just a max concurrency number;
- queued actions carry `ActionRequirements`; a worker only claims an action
  whose requirements it satisfies. Non-matching actions stay queued. The
  scheduler scans queued actions in age order and skips blocked ones, so one
  GPU action cannot head-of-line-block a CPU action.

### Workers

```text
Worker
  id
  endpoint
  capabilities: os, arch, sdk, gpu, labels
  capacity: cpus, memory_mb, sandbox
  state: idle | busy | draining | offline
  last_seen
```

- When the manager is started with `--worker-token` (or
  `SAQIMA_WORKER_TOKEN`), every worker control-plane endpoint requires
  `Authorization: Bearer <token>`: register, heartbeat, claim/claim-report,
  start/heartbeat/complete and the worker list. Tokens are compared in constant
  time. Without a configured token the manager keeps an explicit development
  open mode.
- Workers poll `/v1/workers/{id}/claim` (or `/claim-report` for admission
  diagnostics). The claim atomically moves the oldest *matching* queued action
  to `running` and records worker + action leases.
- `/claim-report` returns `{ action, blocked }`. Every queued action that did
  not match is listed with the exact rule that rejected it (for example
  `worker is missing capabilities: gpu`), and the action remains `queued` for
  a later worker.
- Admission compares normalized capability tags and declared `cpus` /
  `memory_mb`; `requirements.sandbox` only matches workers with
  `sandbox=true`. A worker declaration is validated on registration and on
  every local execution as defense in depth.
- A worker registers a `host` identity. `--max-actions-per-host N` limits
  concurrently running actions across every worker on that host; the claim
  returns a blocked diagnostic with the quota.
- Worker heartbeats carry live pressure (`load_percent` = load average × 100 and
  `available_memory_mb`). With `--enforce-pressure`, a claim is blocked when the
  host load reaches the worker CPU budget or the action's minimum memory
  exceeds available memory. Pressure scheduling is opt-in because build hosts
  often run other jobs.
- Requirements are merged conservatively when a deduplicated action is queued
  again: a later client cannot weaken them.
- Heartbeats extend both leases. A stale worker cannot complete after its
  action lease expires; reconcile returns the action to `queued` for another
  worker. Worker id checks act as the fencing token.
- Leased completion requires the worker to have published the artifact under
  the action key; completion without an artifact or from the wrong worker is
  rejected.
- Outputs are uploaded to CAS before the action is marked complete.
- A queued action may carry `callback_url` and optional `callback_token`. On
  success/failure the manager inserts a row into the `callback_outbox` and
  POSTs a JSON result (`action_key`, `state`, `worker_id`, `attempts`, `error`,
  `finished_at`, `priority`) with a 2 s timeout.
- `callback_token` is sent as `Authorization: Bearer <token>` and is omitted
  from action JSON responses.
- Failed deliveries remain pending with attempts/backoff (1s, 2s, 3s, 4s, then
  failed after 5 attempts). A server restart resumes pending deliveries from
  SQLite; callback failure never changes the stored action result.
- Retries are idempotent because the key is stable.

### Remote execution

The REAPI model is the reference:

1. client uploads inputs to CAS;
2. client submits an Action;
3. worker fetches inputs by digest;
4. worker executes in a sandbox (`saqima-worker`);
5. worker uploads outputs;
6. server records the result.

### Sandbox enforcement

`saq worker --sandbox` advertises sandbox support and executes every claimed
action through the `saqima-worker` boundary:

- a fresh directory tree per action (`<root>/<action>-<pid>-<nonce>/`);
- `work/`, `home/` and `tmp/` inside it, with `HOME`, `TMPDIR`, `TMP` and
  `TEMP` redirected there;
- environment allowlist only (`PATH`, `LANG`, `LC_ALL`, `TERM`) plus sandbox
  markers; credentials and unrelated variables are removed;
- `RLIMIT_CPU` (default 600 s), `RLIMIT_CORE=0`, and `RLIMIT_AS` on Linux;
- the action runs in a child process (`saq worker-exec`) with the declared
  resources, so a crash cannot poison the long-lived worker;
- logs are captured in `action.log`. Successful sandboxes are removed; failed
  sandboxes are retained and the path plus log tail is stored on the failed
  action.
- successful artifacts are published to CAS before completion, so a retained
  failed sandbox can never be mistaken for a result.

Hard filesystem/network isolation (namespaces, `sandbox-exec`, containers)
remains the operator's responsibility; the process/environment/directory
boundary is implemented in-tree.

No shared filesystem paths across trust boundaries. No inbound port on the
client.

## HTTP API (v0)

| Method | Path | Purpose |
|---|---|---|
| GET | `/health` | liveness and versions |
| GET | `/v1/stats` | counts and bytes |
| POST | `/v1/clients` | register and lease |
| POST | `/v1/clients/{id}/heartbeat` | renew lease |
| DELETE | `/v1/clients/{id}` | release roots |
| PUT | `/v1/artifacts/{hash}` | publish bytes |
| GET | `/v1/artifacts/{hash}` | fetch bytes |
| GET | `/v1/artifacts/{hash}/meta` | artifact metadata |
| GET | `/v1/artifacts/by-action/{key}` | shared lookup by ActionKey |
| POST | `/v1/roots` | add lease/pin/repo root |
| DELETE | `/v1/roots/{id}` | remove root |
| GET/POST | `/v1/actions` | list/queue build actions |
| POST | `/v1/actions/{key}/start` | legacy start without a lease |
| POST | `/v1/actions/{key}/heartbeat` | extend a running action lease |
| POST | `/v1/actions/{key}/complete` | complete/fail; leased completion requires a published artifact |
| GET/POST | `/v1/workers` | list/register workers |
| POST | `/v1/workers/{id}/heartbeat` | renew worker lease |
| POST | `/v1/workers/{id}/claim` | atomically claim the oldest matching queued action |
| POST | `/v1/workers/{id}/claim-report` | claim plus blocked-action admission diagnostics |
| — | all `/v1/workers*` and action lease endpoints | bearer token when `worker_token` is configured |
| POST | `/v1/reconcile` | stale-client and lease reconciliation |
| POST | `/v1/gc` | run GC / purge |
| GET | `/` | read-only HTML dashboard |
| GET | `/metrics` | Prometheus metrics |

The full schema and examples are in
[`15-data-model-api.md`](15-data-model-api.md).

## Web UI, logs and monitoring

The draft lists a web UI, a logging system and a monitoring system. The plan
delays all three until the core loop works:

- **v0:** JSON API + `saq stats` + structured logs.
- **v1:** minimal read-only web UI (clients, artifacts, GC, queue).
- **v2:** charts, alerts, audit search.

Logs are structured events (JSON or tracing spans), not a custom log database.
Metrics are Prometheus-compatible counters and histograms. Traces are
OpenTelemetry-compatible.

## Failure modes

| Failure | Behavior |
|---|---|
| Server down | clients build locally; queue publishes; retry with backoff |
| DB locked | short retries; SQLite WAL; single writer |
| CAS full | emergency GC; reject publishes with a clear error |
| Worker dies | action lease expires; retry elsewhere; partial outputs discarded |
| Client offline | suspect → roots released → artifact becomes collectable |
| Network partition | no deletion on a single failure; lease TTL decides |
| Clock skew | server time is authoritative for leases |
| DB corruption | restore backup; rescan CAS and manifests |

## High availability

v1 is single-node. The database is SQLite with WAL; backups are periodic
snapshots plus a WAL checkpoint. The CAS is a directory; backups are rsync or
snapshots.

A future multi-server design needs:

- Postgres or a distributed KV store;
- a distributed lock service with fencing;
- CAS replication;
- a leader for GC;
- consistent hashing for workers.

Do not pretend SQLite is HA. Document the recovery procedure instead.

## Implementation status

| Feature | v0 |
|---|---|
| clients + leases | implemented |
| artifact upsert + lookup | implemented |
| dependency edges | implemented |
| roots + reachability | implemented |
| pin/trash/purge | implemented |
| cost-ordered candidates | implemented |
| build action dedup + status endpoints | implemented |
| artifact lookup by action key | implemented |
| GC endpoint | implemented |
| suspect/offline reconciliation endpoint | implemented (periodic scanner planned) |
| worker registry + heartbeat | implemented |
| worker claim + action lease/heartbeat/complete | implemented |
| remote source action execution | implemented (polling worker, compiler fingerprint check) |
| resource-aware worker pool (CPU/RAM/capabilities/sandbox admission) | implemented |
| worker sandbox (`saqima-worker`: isolated dirs/env/limits/logs) | implemented |
| worker bearer-token authentication | implemented (optional; open without a token) |
| client package reference reporting | implemented (add/list/remove/aggregate) |
| per-host running-action quota | implemented (`--max-actions-per-host`) |
| live load/memory-pressure admission | implemented (opt-in `--enforce-pressure`) |
| read-only web dashboard | implemented |
| Prometheus metrics | implemented |
| structured tracing | partial (server startup; request spans planned) |
