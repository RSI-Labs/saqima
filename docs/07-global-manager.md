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
recompute_cost = measured recompute_cost_ms
                 or kind/size default estimate

network_fetch_cost = recorded bytes-fetch estimate when the object came
                     from a registry (or 0 for local builds)

rarity_penalty = reverse_dependency_fan_in * 750 ms
                 + source/interface rarity bonus

reuse_probability = min(1, (access_count + 1) / (1 + age_hours * 0.05))

eviction_score = reuse_probability
                 * (recompute_cost + network_fetch_cost + rarity_penalty)
                 / max(size_bytes, 1)
```

Candidates are sorted by score ascending, then last-used time and id. This
keeps recently reused, expensive-to-rebuild and rare/transitively important
objects, while evicting cold, cheap, per-byte-large objects first.

`access_count` is incremented by cache reads and reference restores. Registry
fetches record `network_fetch_cost_ms` in the artifact row. Rarity uses the
reverse artifact-dependency fan-in computed at GC time.

### Watermarks

`max_cache_bytes` plus the soft/high/hard percentages define GC targets. Every
maintenance pass measures the CAS and selects the highest crossed target; GC
evicts only enough candidates to reach that target and purges eligible trash
immediately under pressure. The hard limit is an emergency target, not a
promise to delete reachable or pinned objects.

### Per-tenant quotas

Quota accounting is per client and counts **reachable** content bytes/artifacts
from roots, package/module references and artifact dependencies. Shared CAS
objects are counted once per tenant. Admission of a new root checks the
projected usage before inserting the root; exceeding either quota returns
`507 client_quota_exceeded`. Quotas do not evict another tenant's data.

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
- Purge after a grace period (default 24 h), measured from `trashed_at`, not
  from the last read.
- Purging deletes the DB row and the CAS object. The CAS object is removed only
  when no other artifact kind still references the same content hash.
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
default_optimization = "release"
# default_compiler_version = "saqc 0.1.0 (aarch64-apple-darwin)"
# client_inventory_token = "shared-inventory-secret"
max_cache_bytes = 1073741824
cache_soft_watermark_percent = 70
cache_high_watermark_percent = 85
cache_hard_watermark_percent = 95
per_client_byte_quota = 21474836480
per_client_artifact_quota = 5000
max_artifact_bytes = 536870912
download_strategy = "host_platform"   # source_only | host_platform | all
alert_webhook = "https://ops.example/saqima-alert"
maintenance_interval_secs = 60
pins_enabled = true
trash_enabled = true
log_file = ".saqima/manager.log"
max_log_bytes = 10485760
```

- `max_cache_bytes` makes `POST /v1/gc` purge trash until the CAS is within the
  limit. If no reclaimable trash remains the GC report still returns; operators
  can increase the limit or run repository GC.
- `log_file` routes tracing output to a file; `max_log_bytes` rotates the live
  file to `<name>.1` before the next write would exceed the limit.
- Both limits can be changed without a restart through `PUT /v1/config` or the
  dashboard's **Runtime limits** form. Omitted fields stay unchanged and `0`
  clears a limit (unlimited). The values are visible in `GET /v1/config`,
  `GET /v1/monitor` and the dashboard.
- `cache_soft/high/hard_watermark_percent` select the GC target as a
  percentage of `max_cache_bytes`. The background maintenance pass runs
  cost-aware eviction to the soft watermark, escalates at the high watermark
  and uses the hard watermark as the emergency target.
- `default_optimization` is the manager-wide profile used when a package
  reference or prepare request omits `optimization`. Package references also
  default an empty `target` to the manager host triple. The value is exposed
  in `GET /v1/config` and `/v1/monitor`; `--default-optimization` overrides the
  config file.
- `default_compiler_version` is the concrete fingerprint applied when a
  package reference, artifact variant or prepare request omits one. When unset
  the manager derives `saqc <version> (<host triple>)`; `--default-compiler-version`
  overrides it. The effective value is exposed in `GET /v1/config`.
- `client_inventory_token` is sent as `Authorization: Bearer` when the manager
  queries a remote client's `/v1/inventory` endpoint. Both sides must configure
  the same token; without it the endpoint stays in explicit development open
  mode.
- `per_client_byte_quota` and `per_client_artifact_quota` cap a tenant's
  reachable storage. Root/pin admission is rejected with 507
  `client_quota_exceeded` when the projected usage exceeds either quota; the
  current usage is available at `GET /v1/clients/{id}/usage`.
- `max_artifact_bytes` bounds a single published object and is enforced both by
  the HTTP body limit and the publish handler.
- `download_strategy` controls which registry artifacts the manager mirrors
  when preparing a package: `source_only`, `host_platform` (host binaries plus
  source/interface), or `all` (every declared target/profile). A per-request
  override is accepted by the package `prepare` endpoint.
- `alert_webhook` receives a JSON `{status,warnings,stats,cas_bytes,timestamp}`
  notification when monitor warnings appear or clear. Failed deliveries are
  retried on the next maintenance pass.
- `maintenance_interval_secs` runs reconciliation and GC in the background
  (`0` disables it). Each pass marks stale clients/workers, releases expired
  leases, requeues expired actions, rescans native repositories, trashes
  unreachable artifacts, and purges trash once the grace period elapses.
- `pins_enabled = false` stops existing pin roots from protecting artifacts, so
  pinned-but-unreferenced data becomes collectable without deleting the pin
  records.
- `trash_enabled = false` purges unreachable artifacts immediately instead of
  moving them through the trash window.
- `--no-enforce-pressure` lets CLI override a config file that enabled pressure
  admission.

## Client package references

Each client reports the packages it uses:

```text
POST   /v1/clients/{id}/packages              {name,version,source?,source_hash?,interface_hash?,binary_hash?,target?,optimization?,compiler_version?,abi_version?,action_key?}
GET    /v1/clients/{id}/packages
DELETE /v1/clients/{id}/packages/{name}/{version}
GET    /v1/package-references                 [{name,version,clients}]
GET    /v1/packages/{name}/{version}/artifacts[?target&optimization&compiler_version&abi_version]
POST   /v1/clients/{id}/packages/{name}/{version}/prepare
POST   /v1/clients/{id}/modules               {module,content_hash?,interface_hash?,binary_hash?}
GET    /v1/clients/{id}/modules
DELETE /v1/clients/{id}/modules/{module}
GET    /v1/module-references                  [{module,clients}]
```

- The manager stores one row per `(client, name, version)` with optional
  source/interface/binary hashes and the binary target, optimization, compiler
  fingerprint and ABI version.
- `package-references` aggregates the number of clients using each package.
  The artifact endpoint reports exactly which declared source/interface/binary
  digest is already in the CAS; the variant filter selects one client profile.
- `prepare` returns `200 ready` when the binary is already present. When it is
  missing, a client supplies a worker `ActionSpec` payload and the manager
  queues a deduplicated action (`202 queued`) whose key defaults to
  `package:<name>:<version>:<target>:<optimization>:<binary-hash>`. Target,
  optimization, compiler and ABI filters fall back to the variant reported with
  the client's package reference when the request omits them.
- Removing a reference is explicit; deleting/releasing a client removes all of
  its package rows together with its lease and pin roots. A pin owned by that
  client therefore disappears automatically.
- `POST /v1/reconcile` marks clients whose last heartbeat is older than the
  lease TTL as `suspect`, then releases clients that remain suspect past
  `--suspect-grace` (default 300 s): package rows, pins/roots and leases are
  removed and the client becomes `offline`. The grace starts at the moment the
  client becomes suspect, not at its last heartbeat.
- Native and local-Docker clients are rescanned from their repository root.
  Freshly deleted `.sqi` modules are removed from the reference graph, so their
  artifacts become collectable without waiting for client deletion.
- Module references store the module name plus content/interface/binary hashes
  and aggregate clients per module. Package/module references protect the
  matching artifact content hashes, including transitive artifact-dependency
  edges.
- Remote clients may serve an authenticated `GET /v1/inventory` payload with
  `modules[]` and `packages[]`. The manager queries it with the configured
  `client_inventory_token`, reconciles module/package references, and renews
  the lease. A 404 falls back to the legacy health probe; 401/403 is logged and
  does not renew the lease.
- Client registration accepts capability fields: `same_host`, `outbound_only`,
  `sandbox` (`none|docker|nsjail|seatbelt`) and `mounted_paths`
  (`host_path`/`client_path` pairs). Native clients are scanned at
  `root_path`; local-Docker clients are scanned through their explicit host
  mounts. Outbound-only clients must not advertise an inbound endpoint.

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
- true preemption: when no worker is idle and a queued action outranks a running
  one, the manager sets `preempt_requested`. The worker sees it on its action
  heartbeat, kills the `worker-exec` process group, and requeues the action via
  the preempt endpoint. The action keeps its priority and is retried later; the
  foreground action is claimed first;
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
- A worker holds a short result lease after publishing (default 600 s) so GC
  cannot reclaim the fresh artifact before a waiting client roots it.
  `SAQ_WORKER_RESULT_LEASE_SECS` overrides the duration for tests.
- Workers poll `/v1/workers/{id}/claim` (or `/claim-report` for admission
  diagnostics). The claim atomically moves the oldest *matching* queued action
  to `running` and records worker + action leases.
- `/claim-report` returns `{ action, blocked }`. Every queued action that did
  not match is listed with the exact rule that rejected it (for example
  `worker is missing capabilities: gpu`), and the action remains `queued` for
  a later worker.
- Admission compares normalized capability tags and declared `cpus` /
  `memory_mb`; `requirements.sandbox` only matches workers with
  `sandbox=true`. A non-zero `requirements.max_threads` also requires a worker
  with at least that many CPUs, and the worker propagates the cap through
  `SAQ_MAX_THREADS`, `RAYON_NUM_THREADS` and `OMP_NUM_THREADS` when it launches
  the compiler. A worker declaration is validated on registration and on every
  local execution as defense in depth.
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
| GET | `/v1/monitor` | health summary, pressure warnings and effective config |
| GET/PUT | `/v1/config` | read or update runtime cache/log-size limits |
| GET | `/v1/logs` | query the in-memory runtime log ring (`limit`, `q`, `level`) |
| POST | `/v1/clients` | register and lease |
| POST | `/v1/clients/{id}/heartbeat` | renew lease |
| GET | `/v1/clients/{id}/usage` | reachable bytes/artifacts and configured quotas |
| DELETE | `/v1/clients/{id}` | release roots and references |
| PUT | `/v1/artifacts/{hash}` | publish bytes, optionally with target/optimization/compiler metadata |
| GET | `/v1/artifacts/{hash}` | fetch bytes (verified against the digest by the client) |
| GET | `/v1/artifacts/{hash}/meta` | artifact metadata |
| GET | `/v1/artifacts/{hash}/variants` | target/optimization/compiler variants |
| GET | `/v1/artifacts` | list recent artifacts |
| GET | `/v1/artifacts/by-action/{key}` | shared lookup by ActionKey |
| GET | `/v1/artifact-variants/by-action/{key}` | select a variant by target/profile |
| POST | `/v1/artifact-deps` | record an artifact dependency edge |
| GET | `/v1/artifact-deps/{id}/deps` | direct dependencies |
| GET | `/v1/artifact-deps/{id}/dependents` | reverse dependency lookup |
| POST | `/v1/roots` | add lease/pin/repo root |
| DELETE | `/v1/roots/{id}` | remove root |
| GET/POST | `/v1/actions` | list/queue build actions |
| POST | `/v1/actions/{key}/start` | legacy start without a lease |
| POST | `/v1/actions/{key}/heartbeat` | extend a running action lease; returns `preempt_requested` |
| POST | `/v1/actions/{key}/preempt` | worker acknowledges preemption and requeues the action |
| POST | `/v1/actions/{key}/complete` | complete/fail; leased completion requires a published artifact and a live lease |
| GET/POST | `/v1/workers` | list/register workers |
| POST | `/v1/workers/{id}/heartbeat` | renew the worker lease and its running action leases |
| POST | `/v1/workers/{id}/claim` | atomically claim the oldest matching queued action |
| POST | `/v1/workers/{id}/claim-report` | claim plus blocked-action admission diagnostics |
| — | all `/v1/workers*` and action lease endpoints | bearer token when `worker_token` is configured |
| POST | `/v1/reconcile` | stale-client/worker and lease reconciliation |
| POST | `/v1/gc` | run GC / purge |
| GET | `/` | operable HTML dashboard |
| GET | `/metrics` | Prometheus metrics |

The full schema and examples are in
[`15-data-model-api.md`](15-data-model-api.md).

## Web UI, logs and monitoring

The manager has an operable read-only-plus-actions web dashboard:

- clients, artifacts, roots/trash, actions, workers, package/module references
  and recent runtime logs;
- action buttons for GC, reconcile, client deletion, pin/unpin, package
  add/remove and artifact fetch, using the same JSON API as agents;
- a **Runtime limits** form that updates `max_cache_bytes` and `max_log_bytes`
  through `PUT /v1/config` without restarting the manager.

Runtime logs are kept in a bounded in-memory ring and exposed through
`GET /v1/logs` with text/level filtering; tracing also writes structured
events to stdout or the rotating `log_file`. Monitor warnings from
`/v1/monitor` are delivered to `alert_webhook` when they appear or clear.
Metrics are Prometheus-compatible. Traces are OpenTelemetry-compatible.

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
| cost-aware candidates (reuse/network/rarity) | implemented |
| soft/high/hard cache watermarks | implemented |
| per-client byte/artifact quotas and usage endpoint | implemented (root admission enforcement) |
| 100-agent dedup/cache-hit/quota simulation | implemented in the server test suite |
| build action dedup + status endpoints | implemented |
| artifact lookup by action key | implemented |
| GC endpoint | implemented |
| suspect/offline reconciliation endpoint | implemented (also runs on `maintenance_interval_secs`) |
| worker registry + heartbeat | implemented |
| worker claim + action lease/heartbeat/complete | implemented |
| remote source action execution | implemented (polling worker, compiler fingerprint check) |
| resource-aware worker pool (CPU/RAM/capabilities/threads/sandbox admission) | implemented |
| default optimization profile for omitted package requests | implemented (`default_optimization` / `--default-optimization`) |
| worker sandbox (`saqima-worker`: isolated dirs/env/limits/logs) | implemented |
| worker bearer-token authentication | implemented (optional; open without a token) |
| remote client inventory (`/v1/inventory`) + authenticated reconciliation | implemented |
| client package reference reporting | implemented (add/list/remove/aggregate, binary variant metadata) |
| package artifact availability and preparation | implemented (read + registry fetch + build queue) |
| configurable package download strategy | implemented (`source_only`, `host_platform`, `all`) |
| client capability negotiation and Docker mounts | implemented |
| artifact target/optimization/compiler variants | implemented |
| artifact dependency edges and reverse lookup | implemented |
| native repository reconciliation incl. module removal | implemented |
| periodic maintenance (reconcile + GC) | implemented (`maintenance_interval_secs`) |
| pin/trash enable-disable | implemented (pin roots stop protecting when disabled) |
| per-host running-action quota | implemented (`--max-actions-per-host`) |
| live load/memory-pressure admission | implemented (opt-in `--enforce-pressure`) |
| operable web dashboard with GC/reconcile/pin/client actions | implemented |
| runtime cache/log limit updates via API and dashboard | implemented (`GET/PUT /v1/config`) |
| runtime log ring and `/v1/logs` query | implemented |
| alert webhook on monitor warning/recovery | implemented |
| Prometheus metrics and monitor endpoint | implemented |
| structured tracing | implemented (startup, per-request events and maintenance reports) |
