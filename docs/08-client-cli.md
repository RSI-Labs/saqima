# 08 — Client and CLI

## Client modes

The draft's three modes are really two questions:

1. Can the server read the client's filesystem?
2. Can the server reach the client?

| Mode | Filesystem access | Transport | Typical case |
|---|---|---|---|
| **native** | yes, same machine | loopback HTTP / Unix socket | developer laptop |
| **local docker** | via explicit mounts | host network / bridge | sandboxed agent |
| **remote** | no | outbound HTTP/2 or WebSocket | remote CI / agent fleet |

The mode is a capability negotiation, not a hard-coded enum in the protocol.
The client declares:

```text
ClientCapabilities
  same_host: bool
  mounted_paths: [(host_path, client_path)]
  inbound_endpoint: optional
  outbound_only: bool
  sandbox: none | docker | nsjail | seatbelt
```

This avoids the draft's requirement that a remote client expose an inbound
port. Remote clients are outbound-only by default.

## Registration

```http
POST /v1/clients
Content-Type: application/json

{
  "kind": "native",
  "endpoint": null,
  "root_path": "/Users/me/src/project"
}
```

Response:

```json
{
  "client_id": "5e1d...",
  "lease_expires_at": 1770000000
}
```

The client must register before publishing artifacts or roots. A client can
register multiple repos; each repo has its own root path and manifest.

## Heartbeat and lease

- Default lease TTL: 1 hour.
- Heartbeat interval: TTL / 3.
- Missed heartbeat: client becomes `suspect`.
- Lease expiry: roots released; artifacts become collectable after the normal
  grace period.
- A client can explicitly delete itself to release roots immediately.

The lease is the client's promise: "I am still using these roots." It is not a
promise that the artifacts are still on disk; the server verifies that through
the artifact index and, for native clients, filesystem reconciliation.

## Local cache and offline mode

The client maintains a local CAS (`.saqima/cache`). It is a cache, not a source
of truth.

Offline behavior:

1. resolve dependencies from the lockfile;
2. check the local CAS for every required digest;
3. if all present, build offline;
4. if a digest is missing, fail with a clear "offline and missing artifact"
   error, unless the user allows compilation from source.

The lockfile must contain enough digests to reproduce the dependency graph
without querying mutable registry metadata.

## CLI

The v0 CLI is `saq`. Formatter, linter, test-runner and docs libraries also
ship as the standalone `saqfmt`, `saqlint`, `saqtest`, `saqdoc` and `saqdbg` binaries.

```text
saq check <path> [--json] [--query-db <db>] [--functions]
saq ir <path> [--json] [--functions]
saq build <path> [--optimization] [--thin-lto] [--debug-format dwarf|split-dwarf|pdb] [--panic unwind|abort] [--allocator system|tracking] [--allocator-fail-after N] [--backend llvm|stub] [--output]
                 [--emit-ir] [--run] [--server URL] [--remote] [--root DIR]
                 [--query-db <db>] [--offline] [--lockfile <lock>]
                 [--vendor <dir>] [--package-cache <dir>] [--require-signature]
                 [--require-capability TAG]...
                 [--min-cpus N] [--min-memory-mb N] [--require-sandbox]
saq worker --server URL [--kind KIND] [--endpoint URL]
                       [--capability TAG]... [--cpus N] [--memory-mb N]
                       [--sandbox] [--sandbox-root DIR] [--keep-sandbox]
                       [--cpu-limit-secs N] [--token TOKEN] [--host NAME]
                       [--once] [--poll-ms N]
saq run <path> [--optimization] [--thin-lto] [--panic unwind|abort] [--allocator system|tracking] [--allocator-fail-after N] [--query-db <db>] [-- program args]
saq lto-index <project> [--optimization] [--root DIR] [--output FILE]
                       [--server URL]
saq lto-link <index.json> [--root DIR] [--output FILE] [--server URL]
saq interface <path> [--artifact <file>] [--binary]
                  [--sign-key <key>] [--publisher <name>]
saq interface-check <artifact.smi> <source> [--json] [--require-signature]
saq abi <path> [--check] [--manifest-output <file>]
saq abi-check <manifest.json> [--available-dependency NAME]... [--json]
saq header <path> [--output <file>]
saq header-import <header> [--output <file>] [--module <name>] [--strict] [-I <dir>] [-D <name>[=<value>]]
saq hash <path>
saq fmt <path> [--check|--write]
saq lint <path> [--json] [--deny] [--allow RULE]
saq test <path> [--filter TEXT] [--jobs N] [--cache-root DIR] [--no-cache]
                [--optimization debug|release] [--list] [--json]
saq doc <path> [--html] [--output PATH] [--hash]
saq dbg <path> [--break FN] [--run] [--batch] [--output PATH] [--root DIR] [-- args]
saq cache put <file>
saq cache get <hash> <output>
saq cache path <hash>
saq query stats [--db <db>]
saq query evict [--db <db>] [--max-entries N] [--max-bytes N]
saq query prune <kind> [--db <db>]
saq query clear [--db <db>]
saq server [--config server.toml] [--bind] [--db] [--cas] [--lease-ttl]
                  [--gc-grace] [--worker-token TOKEN] [--max-actions-per-host N]
                  [--enforce-pressure] [--no-enforce-pressure]
                  [--suspect-grace SECS] [--max-cache-bytes N]
                  [--max-artifact-bytes N] [--maintenance-interval SECS]
                  [--no-pins] [--no-trash]
                  [--log-file PATH] [--max-log-bytes N]
saq client register [--server] [--path] [--kind] [--endpoint]
saq client serve [--listen] [--path] [--token] [--client-id]
                    [--same-host] [--outbound-only] [--sandbox KIND]
                    [--mount HOST_PATH:CLIENT_PATH]...
saq client heartbeat [--server] [--client-id] [--watch] [--interval SECS]
saq client remove [--server] [--client-id]
saq client package-add --client-id ID --package NAME --version V
                       [--source S] [--source-hash H] [--interface-hash H]
                       [--binary-hash H] [--target TRIPLE]
                       [--optimization PROFILE] [--compiler-version F]
                       [--abi-version N] [--action-key KEY]
saq client package-prepare --client-id ID --package NAME --version V
                       [--payload ACTION_SPEC] [--target TRIPLE]
                       [--optimization PROFILE] [--priority P]
saq client package-remove --client-id ID --package NAME --version V
saq client package-list [--client-id ID] [--json]
saq client module-add --client-id ID --module NAME --content-hash H
                       [--interface-hash H] [--binary-hash H]
saq client module-remove --client-id ID --module NAME
saq client module-list [--client-id ID] [--json]
saq registry [--index registry.toml] [--bind 127.0.0.1:7879]
                  [--allow-unsigned-packages] [--no-pin-first-use]
                  [--pin PUBLISHER=KEY]... [--revoke-publisher NAME]...
                  [--revoke-key KEY]... [--registry-admin-token TOKEN]
saq lsp
saq package check <manifest>
saq package resolve <manifest> [--registry <registry.toml>] [--offline]
                  [--vendor <dir>] [--cache-dir <dir>] [--output <lock>]
                  [--require-signature]
saq package graph <manifest> --lockfile <lock> [--baseline <lock>]
                  [--cache-dir <dir>] [--json]
saq package bundle --manifest <manifest> [--registry <index>] --output <file>
saq package keygen --output <key> [--public-output <pub>]
saq package sign --registry <index> --key <key> --publisher <name> --output <index>
saq package verify --registry <index> [--trust <publishers.toml>] [--allow-unsigned]
saq package vendor --manifest <manifest> --lockfile <lock> --registry <index>
                  --output <dir> [--cache-dir <dir>] [--allow-unsigned]
                  [--registry-url <url>]
saq package cache-stats [--cache-dir <dir>]
saq package artifacts --registry <index> --package <name> --version <v>
                  [--target <triple>] [--optimization <profile>] [--json]
saq package upload --registry-url <url> --file <path>
saq package download --registry-url <url> --hash <blake3> --output <path>
saq package pin --registry-url <url> --publisher <name> --public-key <hex>
                  [--admin-token <token>]
saq package revoke --registry-url <url> --publisher <name>
                  [--public-key <hex>] [--admin-token <token>]
saq action-key <path> [--action] [--optimization]
saq version
```

In v0, `check` performs parsing, interface extraction, type/effect checking and
the NLL move/borrow/storage pass (see [`19-checker.md`](19-checker.md)).
`build` lowers typed HIR to LLVM IR and invokes `clang`; `--backend stub` keeps
the deterministic stub path for cache experiments. Async functions are executed
as resumable state machines in v0; synchronous callers use an inline poll
bridge and async callers propagate `Pending`. `--server`
enables shared action lookup and publication through the Global Manager.
Remote builds accept `--callback-url` to receive a completion/failure webhook.
Remote builds accept `--priority` (`background`, `foreground`, `interactive`);
the manager orders claims by priority then age. Worker control-plane endpoints
accept an optional bearer token
(`--worker-token` on the server, `--token` or `SAQIMA_WORKER_TOKEN` on the
worker). Without a configured server token the manager runs in open development
mode.

`--remote` queues an `ActionSpec` v2 on the manager and waits for a worker to
publish the binary. `--require-capability`, `--min-cpus`, `--min-memory-mb` and
`--require-sandbox` become scheduler admission requirements; a worker that does
not satisfy them is returned a blocked-action diagnostic and the action stays
queued. `saq worker` declares `--cpus`, `--memory-mb`, capabilities and
`--sandbox`, claims matching actions, compiles or rejects them, publishes the
result and completes the lease. `--sandbox` runs each action through
`saqima-worker` in a child process with isolated `work`/`home`/`tmp`
directories, an environment allowlist, `RLIMIT_CPU` (and `RLIMIT_AS` on Linux),
and a captured log. Failed sandboxes are retained under `--sandbox-root`
(default `.saqima/worker-sandbox`). Without `--remote`, a server miss is still
built locally and then published to the shared cache.

`build --server` is best-effort for local builds: if the manager is down,
registration/cache lookup/publish failures produce a warning and the build
continues from the local action cache. `--remote` stays strict because the
requested execution mode requires the manager. A successful server hit is
verified against its digest, inserted into the local CAS, and leased. Builds
also report the module's source/interface/binary hashes, and local builds
publish the source and interface objects with dependency edges from the binary
so the manager can reproduce and retain the whole build. The CLI
also runs a background heartbeat thread for the lifetime of the build so a
build longer than the one-hour lease is not released as suspect.

`client heartbeat --watch` renews a lease in the foreground; the interval
defaults to 30 s. `client remove` explicitly releases the registration, its
roots, package references and module references. Package references can carry
the exact binary target, optimization profile, compiler fingerprint and ABI
version, and the manager exposes `/v1/packages/{name}/{version}/artifacts` to
show which objects are present before requesting a build.

`build --offline`/`run --offline` stage the project plus its locked dependency
sources into a temporary workspace and compile with no registry access:

```bash
saq build ./app --offline --vendor vendor
saq build ./app --offline --lockfile saqima.lock \
  --package-cache .saqima/package-cache
```

A vendor bundle is verified (and optionally requires signatures). Without a
vendor, every locked package must have cached metadata and embedded source
files; otherwise the build fails with an explicit "offline and missing ..."
error. `saq package resolve` now stores package metadata in the persistent
cache, so a previously resolved project can be rebuilt offline.

Client registration negotiates capabilities instead of relying on a single
hard-coded mode: `same_host` means the manager may read absolute paths,
`mounted_paths` map container paths to host paths for local-Docker clients,
`outbound_only` forbids an inbound endpoint, and `sandbox` selects
`none|docker|nsjail|seatbelt`. The manager scans the host side of Docker mounts
during reconciliation.

Remote clients can run `saq client serve` to expose `GET /health` and
`GET /v1/inventory`. The inventory includes scanned `modules[]` and the
`packages[]` from `saqima.lock`; `--token` makes the inventory require
`Authorization: Bearer <token>`, matching the manager's
`client_inventory_token`. Register the printed endpoint with
`saq client register --kind remote --endpoint http://...`.

When `<path>` is a directory, `check`/`build`/`run` use the project compiler:
modules are loaded, ordered, checked and linked together (see
[`22-project-compiler.md`](22-project-compiler.md)). Project checks accept
`--query-db`, which enables module/function incremental reuse and prints:

```text
project reuse: modules reused=2 checked=1 functions reused=3 checked=1
```

`--functions` additionally prints the project function graph and the reused /
checked function lists.

### Output conventions

- Human output goes to stdout; diagnostics go to stderr in a future revision.
- `--json` prints a stable machine-readable object.
- Exit code 0: success.
- Exit code 1: user error (parse/type error, missing file, invalid manifest).
- Exit code 2: internal error (future).
- Exit code 3: cache/network unavailable but build could proceed locally
  (future).

### Examples

```bash
saq check examples/hello.sqi
saq fmt examples/features.sqi
saq fmt --check examples/features.sqi
saq lint examples/features.sqi
saq lint --json --deny examples/features.sqi
saq test examples/tests.sqi --cache-root /tmp/saqima-test-cache
saq test examples/tests.sqi --filter arithmetic --list
saq doc examples/doc.sqi --output /tmp/saqima-doc.json
saq doc examples/doc.sqi --html --output /tmp/saqima-doc.html
saq doc examples/doc.sqi --hash
saq header examples/ffi.sqi --output /tmp/ffi.h
saq header-import /tmp/libc_ffi.h --output ffi_libc.sqi --module ffi_libc
saq header-import /tmp/api.h -I /tmp/headers -D FEATURE=1 --strict
saq dbg examples/hello.sqi --batch --break saq_example_hello_add --run
saq build examples/project --optimization release --thin-lto
saq lto-index examples/project --optimization release \
  --root /tmp/lto-root --output /tmp/lto-index.json
saq lto-link /tmp/lto-index.json --root /tmp/lto-root --output /tmp/lto-bin
saq lto-index examples/project --optimization release \
  --root /tmp/lto-root --output /tmp/lto-index.json \
  --server http://127.0.0.1:7878
saq lto-link /tmp/lto-index.json --root /tmp/lto-root \
  --output /tmp/lto-bin --server http://127.0.0.1:7878
saq build examples/hello.sqi --optimization release --run
saq build examples/project --optimization release --run
saq check examples/project
saq check examples/project --query-db /tmp/project-query.db --functions
saq build examples/project --query-db /tmp/project-query.db
saq interface examples/hello.sqi --artifact /tmp/hello.smi
saq interface-check /tmp/hello.smi /tmp/consumer.sqi
saq abi examples/hello.sqi --check --manifest-output /tmp/abi.json
saq abi-check /tmp/abi.json
saq abi-check /tmp/abi.json --available-dependency std::io
saq check examples/hello.sqi --json
saq check examples/hello.sqi --query-db /tmp/saqima-query.db
saq check examples/hello.sqi --query-db /tmp/saqima-query.db --functions
# prints canonical function reuse and function-body skip/check counts
saq ir examples/hello.sqi
saq ir examples/hello.sqi --functions
saq build examples/hello.sqi --query-db /tmp/saqima-query.db
saq query stats --db /tmp/saqima-query.db
saq action-key examples/hello.sqi --optimization release
saq cache put examples/hello.sqi
saq package check examples/saqima.toml
saq package resolve examples/saqima.toml --registry examples/registry.toml
saq package bundle --manifest examples/saqima.toml --output /tmp/package.json
saq package keygen --output /tmp/publisher.key --public-output /tmp/publisher.pub
saq package sign --registry examples/registry.toml --key /tmp/publisher.key \
  --publisher alice --output /tmp/registry.signed.toml
saq package verify --registry /tmp/registry.signed.toml \
  --trust /tmp/publishers.toml
saq package pin --registry-url http://127.0.0.1:7879 \
  --publisher alice --public-key 503a9c8b...b2d9
saq package vendor --manifest examples/saqima.toml --lockfile saqima.lock \
  --registry /tmp/registry.signed.toml --output /tmp/vendor
saq package resolve examples/saqima.toml --offline --vendor /tmp/vendor \
  --require-signature
saq build examples/hello.sqi --server http://127.0.0.1:7878 --run
saq build examples/hello.sqi --server http://127.0.0.1:7878 --remote \
  --output /tmp/hello-remote --require-capability arm64 \
  --min-cpus 4 --min-memory-mb 4096 --require-sandbox
saq worker --server http://127.0.0.1:7878 --kind remote \
  --endpoint http://127.0.0.1:7879 --capability arm64 \
  --cpus 8 --memory-mb 8192 --sandbox
```

`publishers.toml` pins a publisher name to a key instead of trusting the key
embedded in the registry:

```toml
[publishers]
alice = "<64-hex-ed25519-public-key>"
```

`package verify` fails closed when signatures are required and no trust store is
provided. Use `--allow-unsigned` only for development indexes.

## Configuration

Project configuration lives in `saqima.toml` (see
[`09-package-manager.md`](09-package-manager.md)).

Client configuration can live in:

- environment variables (`SAQ_SERVER`, `SAQ_CACHE_DIR`, `SAQ_LOG`);
- a user config file (`~/.config/saqima/client.toml`);
- CLI flags (highest priority).

Never put credentials in the project manifest.

## Agent integration

An agent should:

1. register a repo with a lease;
2. ask for the action key of the module/function it wants;
3. check artifact availability;
4. build only if missing;
5. publish results;
6. keep the lease alive while the workspace exists;
7. release the client on cleanup.

The client API is a library (`saqima-client`), so an agent can embed it without
shelling out to the CLI. The CLI is a thin layer over the same library.

## Security

- The client never sends the full environment; only an allowlist hash.
- Secrets are never written to the manifest or cache metadata.
- v0 expects remote deployments to terminate TLS in front of the manager and
  uses the optional worker bearer token; built-in TLS/mutual client auth is
  explicitly deferred.
- The client verifies every downloaded object against its digest.
- The client refuses to publish an object whose hash does not match the key.

## Implementation status

| Feature | v0 |
|---|---|
| HTTP register/heartbeat | implemented |
| shared action lookup + publish | implemented |
| local CAS + local action cache | implemented (downloads verified by digest) |
| `build --server` shared cache + local fallback | implemented |
| CLI commands | implemented (register/heartbeat watch/remove/package/module) |
| heartbeat loop | implemented (`client heartbeat --watch`; builds keep their lease alive) |
| offline lockfile/vendor build | implemented (stages locked dependency sources) |
| capability negotiation and Docker mounts | implemented |
| remote client inventory server (`/v1/inventory`, bearer token) | implemented |
| TLS/auth | deferred (terminate TLS at the proxy; optional worker/inventory bearer tokens) |
| agent SDK | deferred (use the JSON API or `saqima-client` library) |
