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
    last_seen INTEGER NOT NULL
);

CREATE TABLE leases (
    client_id TEXT PRIMARY KEY REFERENCES clients(id) ON DELETE CASCADE,
    expires_at INTEGER NOT NULL,
    last_heartbeat INTEGER NOT NULL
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
    recompute_cost_ms INTEGER NOT NULL DEFAULT 0,
    UNIQUE(kind, content_hash)
);

CREATE TABLE artifact_deps (
    from_artifact TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
    to_artifact TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
    PRIMARY KEY(from_artifact, to_artifact)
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
    priority INTEGER NOT NULL DEFAULT 1,
    callback_url TEXT,
    callback_token TEXT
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

`schema_meta` records `schema_version = 9`; opening an earlier database adds the
new worker/action columns with their conservative defaults.

Indexes cover content hash, artifact state, root artifact/owner/expiry, reverse
dependency edges and action state.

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
GC candidate -> trash
grace expires -> purged (row + CAS object removed)
pin/access -> ready (restored before purge)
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
  "pending_actions": 0,
  "total_bytes": 1048576
}
```

### Register client

```http
POST /v1/clients
Content-Type: application/json

{
  "kind": "native",
  "endpoint": null,
  "root_path": "/Users/me/src/project"
}
```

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

### Actions

```http
POST /v1/actions          {"action_key":"...","priority":"interactive","callback_url":"https://agent.example/hook","callback_token":"secret","requirements":{"capabilities":["arm64"],"min_cpus":4,"min_memory_mb":4096,"sandbox":true}}
GET  /v1/actions/{key}
GET  /v1/actions?limit=50
POST /v1/actions/{key}/start     {"worker_id":"..."}  (legacy)
POST /v1/actions/{key}/heartbeat {"worker_id":"..."}
POST /v1/actions/{key}/complete  {"worker_id":"...","success":true,"content_hash":"...","kind":"binary"}
POST /v1/actions/{key}/complete
```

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
host load or available-memory rejection. Capability tags are lowercased,
trimmed, sorted and deduplicated; requirements are merged conservatively when
the same action is queued again.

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
validated; `source_hash`/`interface_hash` are optional. Deleting a client
removes all of its package references.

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
POST /v1/reconcile     -> {suspect_clients, released_clients, expired_leases, requeued_actions}
{"suspect_clients":0,"expired_leases":0}
```

Marks stale clients as `suspect` and releases expired lease roots.

### Dashboard and metrics

```http
GET /            # read-only HTML dashboard
GET /metrics     # Prometheus text format
```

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
| 404 | `client_not_found` | unknown client |
| 404 | `artifact_not_found` | unknown artifact |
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
