# 15 — Data Model and API

This document describes the v0 SQLite schema and the HTTP API implemented in
`saqima-db` and `saqima-server`.

## Schema

```sql
CREATE TABLE schema_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE clients (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,              -- native | local_docker | remote
    endpoint TEXT,
    root_path TEXT NOT NULL,
    state TEXT NOT NULL,             -- active | suspect | offline
    created_at INTEGER NOT NULL,
    last_seen INTEGER NOT NULL,
    suspect_at INTEGER,              -- start of the suspect grace window
    same_host INTEGER NOT NULL DEFAULT 0,
    outbound_only INTEGER NOT NULL DEFAULT 0,
    sandbox TEXT NOT NULL DEFAULT 'none'
);

CREATE TABLE client_mounts (
    client_id TEXT NOT NULL REFERENCES clients(id) ON DELETE CASCADE,
    host_path TEXT NOT NULL,
    client_path TEXT NOT NULL,
    PRIMARY KEY(client_id, host_path, client_path)
);

CREATE TABLE leases (
    client_id TEXT PRIMARY KEY REFERENCES clients(id) ON DELETE CASCADE,
    expires_at INTEGER NOT NULL,
    last_heartbeat INTEGER NOT NULL
);

CREATE TABLE client_packages (
    client_id TEXT NOT NULL REFERENCES clients(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    version TEXT NOT NULL,
    source TEXT NOT NULL DEFAULT '',
    source_hash TEXT,
    interface_hash TEXT,
    binary_hash TEXT,
    target TEXT NOT NULL DEFAULT '',
    optimization TEXT NOT NULL DEFAULT '',
    compiler_version TEXT NOT NULL DEFAULT '',
    abi_version INTEGER NOT NULL DEFAULT 0,
    action_key TEXT,
    created_at INTEGER NOT NULL,
    PRIMARY KEY(client_id, name, version)
);

CREATE TABLE client_modules (
    client_id TEXT NOT NULL REFERENCES clients(id) ON DELETE CASCADE,
    module TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    interface_hash TEXT,
    binary_hash TEXT,
    created_at INTEGER NOT NULL,
    PRIMARY KEY(client_id, module)
);

CREATE TABLE repos (
    id TEXT PRIMARY KEY,
    client_id TEXT NOT NULL REFERENCES clients(id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    vcs_commit TEXT,
    manifest_hash TEXT
);

CREATE TABLE artifacts (
    id TEXT PRIMARY KEY,             -- "<kind>:<content_hash>"
    content_hash TEXT NOT NULL,
    kind TEXT NOT NULL,              -- source | interface | object | binary | ...
    size INTEGER NOT NULL,
    action_key TEXT,
    state TEXT NOT NULL,             -- ready | trash
    created_at INTEGER NOT NULL,
    last_used INTEGER NOT NULL,
    trashed_at INTEGER,              -- grace period starts here
    recompute_cost_ms INTEGER NOT NULL DEFAULT 0,
    access_count INTEGER NOT NULL DEFAULT 0,
    network_fetch_cost_ms INTEGER NOT NULL DEFAULT 0,
    UNIQUE(kind, content_hash)
);

CREATE TABLE artifact_deps (
    from_artifact TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
    to_artifact TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
    PRIMARY KEY(from_artifact, to_artifact)
);

CREATE TABLE artifact_variants (
    content_hash TEXT NOT NULL,
    kind TEXT NOT NULL,
    target TEXT NOT NULL DEFAULT '',
    optimization TEXT NOT NULL DEFAULT '',
    compiler_version TEXT NOT NULL DEFAULT '',
    abi_version INTEGER NOT NULL DEFAULT 0,
    interface_hash TEXT,
    source_hash TEXT,
    action_key TEXT,
    created_at INTEGER NOT NULL,
    last_used INTEGER NOT NULL,
    PRIMARY KEY(content_hash, kind, target, optimization, compiler_version, abi_version)
);

CREATE TABLE roots (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,              -- lease | pin | repo
    owner_id TEXT NOT NULL,
    artifact_id TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL      -- 0 = never
);

CREATE TABLE build_actions (
    action_key TEXT PRIMARY KEY,
    state TEXT NOT NULL,             -- queued | running | done | failed
    worker_id TEXT,
    created_at INTEGER NOT NULL,
    started_at INTEGER,
    finished_at INTEGER,
    waiters INTEGER NOT NULL DEFAULT 1,
    payload TEXT,                    -- opaque remote ActionSpec JSON
    lease_expires_at INTEGER,
    attempts INTEGER NOT NULL DEFAULT 0,
    error TEXT,
    required_capabilities TEXT NOT NULL DEFAULT '',
    min_cpus INTEGER NOT NULL DEFAULT 0,
    min_memory_mb INTEGER NOT NULL DEFAULT 0,
    require_sandbox INTEGER NOT NULL DEFAULT 0,
    max_threads INTEGER NOT NULL DEFAULT 0,
    priority INTEGER NOT NULL DEFAULT 1,
    callback_url TEXT,
    callback_token TEXT,
    preempt_requested INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE workers (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    endpoint TEXT NOT NULL,
    capabilities TEXT NOT NULL DEFAULT '',
    state TEXT NOT NULL DEFAULT 'idle',
    created_at INTEGER NOT NULL,
    last_seen INTEGER NOT NULL,
    lease_expires_at INTEGER,
    cpus INTEGER NOT NULL DEFAULT 1,
    memory_mb INTEGER NOT NULL DEFAULT 1024,
    sandbox INTEGER NOT NULL DEFAULT 0,
    host TEXT NOT NULL DEFAULT 'unknown',
    load_percent INTEGER NOT NULL DEFAULT 0,
    available_memory_mb INTEGER NOT NULL DEFAULT 0
);
```

`schema_meta` records `schema_version = 14`; opening an earlier database adds
the new client/package/artifact/worker/action columns and client mount table
with their conservative defaults.

Indexes cover content hash, action key, artifact state, root
artifact/owner/expiry, reverse dependency edges, artifact variants and action
state.

## State machines

### Client

```text
register -> active
heartbeat -> active
missed heartbeat -> suspect
lease expires -> offline (roots released)
explicit delete -> offline (roots released)
```

### Artifact

```text
put -> ready
GC candidate -> trash (trashed_at = now)
grace expires -> purged (row + CAS object removed)
pin/access -> ready (trashed_at cleared; restored before purge)
```

### Root

```text
lease: created with expires_at > 0
pin:   created with expires_at = 0
repo:  created with expires_at = 0, removed when the repo is deleted
```

### Build action

```text
queued -> running -> done
                  \-> failed -> retry -> queued
```

## Reachability query

```sql
WITH RECURSIVE reachable(id) AS (
    SELECT artifact_id FROM roots
    WHERE expires_at = 0 OR expires_at > :now
    UNION
    SELECT d.to_artifact
    FROM artifact_deps d
    JOIN reachable r ON d.from_artifact = r.id
)
SELECT * FROM artifacts
WHERE state = 'ready' AND id NOT IN (SELECT id FROM reachable)
ORDER BY recompute_cost_ms ASC, last_used ASC, size DESC;
```

## HTTP API

Base URL: `http://127.0.0.1:7878` by default.

When the server is started with `--worker-token`, worker control-plane calls
(worker register/list/heartbeat/claim/claim-report and action
start/heartbeat/complete) require `Authorization: Bearer <token>`. A missing or
invalid token returns `401 {"error":{"code":"unauthorized",...}}`.

### Health

```http
GET /health
```

```json
{
  "status": "ok",
  "service": "saqima-global-manager",
  "version": "0.1.0",
  "module_abi_version": 1,
  "runtime_abi_version": 1
}
```

### Stats

```http
GET /v1/stats
```

```json
{
  "clients": 3,
  "active_leases": 3,
  "artifacts": 42,
  "trash_artifacts": 2,
  "roots": 7,
  "pin_roots": 1,
  "pending_actions": 0,
  "total_bytes": 1048576,
  "workers": 2,
  "package_references": 5,
  "module_references": 12,
  "pending_callbacks": 0
}
```

### Register client

```http
POST /v1/clients
Content-Type: application/json

{
  "kind": "native",
  "endpoint": null,
  "root_path": "/Users/me/src/project",
  "same_host": true,
  "outbound_only": false,
  "sandbox": "none",
  "mounted_paths": []
}
```

For a local-Docker client, `kind` is `local_docker`, `sandbox` is `docker`, and
`mounted_paths` maps the manager-visible host path to the container path:

```json
{"kind":"local_docker","root_path":"/workspace","sandbox":"docker",
 "mounted_paths":[{"host_path":"/Users/me/project","client_path":"/workspace"}]}
```

`outbound_only` clients must not send an endpoint. The manager scans native
`root_path` or the host side of Docker mounts during reconciliation.

### Remote client inventory

A remote client may serve:

```http
GET /health
GET /v1/inventory
Authorization: Bearer <client_inventory_token>
```

```json
{
  "schema": 1,
  "root_path": "/remote/repo",
  "generated_at": 1770000000,
  "modules": [{"module": "lib.math", "content_hash": "blake3-hex"}],
  "packages": [{
    "name": "math", "version": "1.2.0", "source": "registry+https://...",
    "source_hash": "blake3-hex", "interface_hash": "blake3-hex",
    "target": "aarch64-apple-darwin", "optimization": "release",
    "compiler_version": "saqc 0.1.0 (aarch64-apple-darwin)", "abi_version": 1
  }]
}
```

The manager sends its configured `client_inventory_token` as a bearer token,
synchronizes the module/package sets (including removals), and renews the lease.
A 404 falls back to the legacy health probe; 401/403 is logged and does not
renew the lease.

`201 Created`:

```json
{
  "client_id": "5e1d...",
  "lease_expires_at": 1770000000
}
```

### Heartbeat

```http
POST /v1/clients/{id}/heartbeat
```

```json
{ "lease_expires_at": 1770003600 }
```

### Client usage and quotas

```http
GET /v1/clients/{id}/usage
```

```json
{"client_id":"...","usage":{"bytes":1048576,"artifacts":3},
 "quotas":{"bytes":21474836480,"artifacts":5000}}
```

Usage counts distinct reachable content from roots, client package/module
references and artifact dependencies. Adding a root that would exceed either
configured quota returns `507 client_quota_exceeded`.

### Remove client

```http
DELETE /v1/clients/{id}
```

```json
{ "roots_released": 3 }
```

### Publish artifact

```http
PUT /v1/artifacts/{hash}?kind=object&recompute_cost_ms=1200
Content-Type: application/octet-stream

<bytes>
```

The path hash must equal BLAKE3(body). `201 Created`:

```json
{
  "content_hash": "...",
  "size": 12345
}
```

### Fetch artifact

```http
GET /v1/artifacts/{hash}
```

Returns raw bytes.

### Artifact metadata

```http
GET /v1/artifacts/{hash}/meta
```

```json
{
  "id": "object:...",
  "content_hash": "...",
  "kind": "object",
  "size": 12345,
  "action_key": null,
  "state": "ready",
  "created_at": 1760000000,
  "last_used": 1760000000,
  "recompute_cost_ms": 1200
}
```

### Add root

```http
POST /v1/roots
Content-Type: application/json

{
  "kind": "pin",
  "owner_id": "user",
  "artifact_id": "object:...",
  "ttl_secs": null
}
```

`201 Created`:

```json
{
  "root_id": "…",
  "expires_at": 0
}
```

`pin` roots never expire. `lease` and `repo` roots use `ttl_secs` or the server
default.

### Remove root

```http
DELETE /v1/roots/{id}
```

```json
{ "removed": true }
```

### Artifact by action key

```http
GET /v1/artifacts/by-action/{action_key}?kind=binary
```

Returns the ready artifact produced by that action. This is how a second agent
with a different local cache gets a shared build.

A publish can also carry `target`, `optimization`, `compiler_version`,
`abi_version`, `interface_hash` and `source_hash`. Those fields create a
target/profile variant record for the object; an omitted compiler version uses
the manager's concrete `default_compiler_version`:

```http
GET /v1/artifacts/{hash}/variants
GET /v1/artifact-variants/by-action/{action_key}?kind=binary&target=...&optimization=...&compiler_version=...&abi_version=...
GET /v1/artifacts?limit=50
```

Artifact dependencies are explicit so reachability includes the sources and
interfaces a binary was built from:

```http
POST /v1/artifact-deps {"from_artifact":"binary:...","to_artifact":"source:..."}
GET  /v1/artifact-deps/{artifact_id}/deps
GET  /v1/artifact-deps/{artifact_id}/dependents
```

### Package artifacts and preparation

```http
GET  /v1/packages/{name}/{version}/artifacts?target=...&optimization=...
POST /v1/clients/{id}/packages/{name}/{version}/prepare
     {"registry_url":"https://registry.example","download_strategy":"host_platform",
      "payload":"<ActionSpec JSON>","target":"...","optimization":"...",
      "requirements":{...},"priority":"foreground"}
```

The read endpoint reports whether the declared source, interface and binary
digests are present and returns their variants. Omitted `target`/`optimization`
fall back to the package reference and then to the host triple and
`default_optimization`. `prepare` first tries the configured
`download_strategy` against a registry: `source_only`,
`host_platform` (host binaries plus source/interface) or `all`. It returns
`200 ready` when the binary is available, otherwise queues a deduplicated build
action and returns `202` when a payload is supplied. Responses include
`downloaded`, `selected` and any non-fatal `fetch_error`. The registry URL
defaults to a `registry+https://...` package source; the request may override
it.

### Actions

```http
POST /v1/actions          {"action_key":"...","priority":"interactive","callback_url":"https://agent.example/hook","callback_token":"secret","requirements":{"capabilities":["arm64"],"min_cpus":4,"min_memory_mb":4096,"max_threads":6,"sandbox":true}}
GET  /v1/actions/{key}
GET  /v1/actions?limit=50
POST /v1/actions/{key}/start     {"worker_id":"..."}  (legacy)
POST /v1/actions/{key}/heartbeat {"worker_id":"..."}
POST /v1/actions/{key}/complete  {"worker_id":"...","success":true,"content_hash":"...","kind":"binary"}
POST /v1/actions/{key}/complete
```

When no worker is idle and a queued action has higher priority than a running
action, the manager sets `preempt_requested`. The worker acknowledges via
`POST /v1/actions/{key}/preempt` with `{"worker_id":"..."}`; the row returns to
`queued`, keeps its priority, and the foreground action is claimed first.

Queueing the same action key twice returns `"outcome":"deduplicated"`; the
`waiters` count is visible on the action record. `callback_url` must be HTTP(S)
and at most 2048 characters. Completion POSTs
`{"action_key","state","worker_id","attempts","error","finished_at","priority"}`
to it with a 2 s timeout and up to three attempts; delivery failure does not
change the completion response. `callback_token`, when present, is sent as
`Authorization: Bearer <token>` and is not returned by action JSON. Deliveries
are persisted in `callback_outbox` with attempt/backoff state and resume after a
server restart.

### Workers

```http
POST /v1/workers          {"kind":"local","endpoint":"...","host":"build-1","capabilities":["arm64"],"cpus":8,"memory_mb":8192,"sandbox":true,"load_percent":25,"available_memory_mb":16000}
GET  /v1/workers
POST /v1/workers/{id}/heartbeat  {"load_percent":25,"available_memory_mb":16000}
POST /v1/workers/{id}/claim
POST /v1/workers/{id}/claim-report
```

`/claim-report` returns `{"action": <record|null>, "blocked": [{"action_key",
"reason"}]}`. Blocked actions remain `queued`. With `--max-actions-per-host`,
`blocked` also reports the host quota; with `--enforce-pressure`, it reports
host load or available-memory rejection. A non-zero `max_threads` requires a
worker with at least that many CPUs; the worker also exports the cap as
`SAQ_MAX_THREADS`, `RAYON_NUM_THREADS` and `OMP_NUM_THREADS` for its compiler
subprocess. Capability tags are lowercased, trimmed, sorted and deduplicated;
requirements are merged conservatively (including the largest `max_threads`)
when the same action is queued again.

### Artifact blobs

```http
PUT /v1/blobs/{blake3-hex}    raw bytes
GET /v1/blobs/{blake3-hex}
```

`PUT` verifies the body digest against the path and returns 400 on mismatch.
`GET` returns `application/octet-stream` or 404. Package metadata may declare
`artifacts[] { kind, target, abi, content_hash }`; publish requires every
declared blob to exist.

### Client package references

```http
POST   /v1/clients/{id}/packages
GET    /v1/clients/{id}/packages
DELETE /v1/clients/{id}/packages/{name}/{version}
GET    /v1/package-references
```

`POST` body: `{ "name": "...", "version": "...", "source": "...",
"source_hash": "blake3-hex", "interface_hash": "blake3-hex" }`. Hashes are
validated; `source_hash`/`interface_hash` are optional. An omitted `target`
defaults to the manager host triple, `optimization` to `default_optimization`,
and `compiler_version` to `default_compiler_version`. Deleting a client removes
all of its package references.

### Client module references

```http
POST   /v1/clients/{id}/modules
GET    /v1/clients/{id}/modules
DELETE /v1/clients/{id}/modules/{module}
GET    /v1/module-references
```

`POST` body: `{ "module": "lib.math", "content_hash": "blake3-hex",
"interface_hash": "...", "binary_hash": "..." }`. Hashes are validated.
Deleting a client removes all module references.

### Publisher keys

```http
GET  /v1/publishers
POST /v1/publishers/{name}/pin     {"public_key":"64-hex"}
POST /v1/publishers/{name}/revoke  {} | {"public_key":"64-hex"}
```

Pin/revoke endpoints require `Authorization: Bearer <token>` when the registry
was started with `--registry-admin-token`. Publish first pins the embedded key
unless `--no-pin-first-use` is set; a pinned-key mismatch or revoked
publisher/key is rejected with 400.

### Reconciliation

```http
POST /v1/reconcile     -> {suspect_clients, released_clients, expired_leases, requeued_actions, expired_workers}
{"suspect_clients":0,"expired_leases":0,"expired_workers":0}
```

Marks stale clients as `suspect`, releases clients after the suspect grace
window, releases expired lease roots, requeues expired actions and marks
expired workers offline. Native/local-Docker repositories are rescanned;
removed modules disappear from the reference graph.

### Dashboard, metrics and monitor

```http
GET /            # operable HTML dashboard with recent logs and runtime limits
GET /metrics     # Prometheus text format
GET /v1/monitor  # status, counts, CAS bytes, warnings and effective config
GET /v1/config   # effective runtime cache/log limits
GET /v1/logs?limit=100&q=gc&level=warn
```

`/v1/monitor` returns `status: "warning"` and a `warnings[]` array when the CAS
is over `max_cache_bytes`, callbacks are pending, or pins are disabled while
pin roots still exist. Warning transitions are POSTed to `alert_webhook` when
configured.

`/v1/logs` queries a bounded in-memory ring of request/event entries. Each
entry has `timestamp`, `level`, `message`, and optional `method`, `path`,
`status`, `elapsed_ms`. `q` searches message/path; `level` filters
`info|warn|error`.

### Runtime limits

```http
GET /v1/config
PUT /v1/config
Content-Type: application/json

{
  "max_cache_bytes": 1073741824,
  "max_log_bytes": 10485760
}
```

```json
{
  "bind": "127.0.0.1:7878",
  "default_optimization": "release",
  "default_compiler_version": "saqc 0.1.0 (aarch64-apple-darwin)",
  "client_inventory_token_configured": true,
  "max_cache_bytes": 1073741824,
  "max_log_bytes": 10485760,
  "cache_watermarks_percent": [70, 85, 95],
  "per_client_byte_quota": 21474836480,
  "per_client_artifact_quota": 5000,
  "download_strategy": "host_platform"
}
```

`PUT /v1/config` changes the cache and rotating-log limits immediately; the
dashboard exposes the same operation. Omitted fields are unchanged and `0`
clears a limit (unlimited). The updated cache limit drives the next manual or
maintenance GC pass, and the log limit is read by the rotating writer on its
next write.

### Run GC

```http
POST /v1/gc
Content-Type: application/json

{
  "apply": true,
  "purge_trash": true
}
```

```json
{
  "candidates": 4,
  "trashed": 4,
  "purged": 2,
  "reclaimed_bytes": 1048576,
  "purged_objects": 2
}
```

## Error format

```json
{
  "error": {
    "code": "hash_mismatch",
    "message": "path hash … does not match body hash …"
  }
}
```

Codes:

| HTTP | Code | Meaning |
|---|---|---|
| 400 | `invalid_hash` | malformed hex digest |
| 400 | `hash_mismatch` | body does not match path |
| 400 | `invalid_root_path` | empty root path |
| 400 | `invalid_artifact_dep` | dependency endpoint or artifact does not exist |
| 404 | `client_not_found` | unknown client |
| 404 | `artifact_not_found` | unknown artifact |
| 404 | `package_not_found` | no matching package reference |
| 409 | `binary_missing` | package has no binary hash to build |
| 409 | `missing_build_payload` | binary is absent and no ActionSpec was supplied |
| 507 | `artifact_too_large` | body exceeds `max_artifact_bytes` |
| 507 | `client_quota_exceeded` | projected tenant bytes/artifacts exceed quota |
| 500 | `internal` | database/CAS failure |

## Versioning and migrations

- The schema version lives in `schema_meta`.
- Migrations are forward-only and idempotent.
- A server refuses to start on a schema newer than it understands.
- API versions are in the path (`/v1`).
- Artifact/interface versions are in the payload, independently.

## Consistency

- SQLite WAL gives readers a consistent snapshot.
- Writes use transactions for multi-row invariants (client + lease, purge).
- CAS writes are atomic before the DB row is inserted.
- A crash between CAS write and DB insert leaves an orphan object; the
  reconciler can adopt or delete it.
- A crash between DB insert and root creation leaves an artifact that GC will
  collect; that is safe because artifacts are rebuildable.

## Future protocol

The v0 REST API is intentionally small. The long-term protocol maps to REAPI:

| Saqima | REAPI |
|---|---|
| `ActionKey` | Action digest |
| CAS | ContentAddressableStorage |
| build action | Execute |
| worker | Execution platform |
| artifact metadata | ActionResult |

Adopting the REAPI vocabulary later avoids inventing a distributed build
protocol from scratch. The reference graph and leases remain Saqima-specific
extensions.
