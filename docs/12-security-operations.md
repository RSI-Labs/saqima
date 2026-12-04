# 12 — Security and Operations

## Threat model

### Assets

- source code and local-only work;
- build artifacts and their integrity;
- package registry credentials;
- CI secrets and environment variables;
- developer disk space and CPU;
- the host filesystem.

### Adversaries

- a compromised or buggy agent;
- a malicious package;
- a compromised remote worker;
- a malicious client publishing to a shared cache;
- an attacker on the network;
- a curious tenant on a shared machine.

### Trust levels

| Level | Examples | Permissions |
|---|---|---|
| trusted | local developer, signed CI | publish, pin, GC |
| semi-trusted | agent sandbox | build, publish to its namespace, lease |
| untrusted | public registry package | no execution without sandbox |

The cache is partitioned by trust level. An untrusted artifact never enters the
trusted namespace without verification.

## Sandboxing

Builds execute arbitrary code (compiler, build scripts, proc macros, tests).
Every remote or semi-trusted build runs in a sandbox:

- read-only inputs;
- writable output directory only;
- no network (unless the action declares a network capability);
- CPU, memory and wall-clock limits;
- no access to the host keychain or credentials;
- explicit environment allowlist;
- process count limit.

Implemented in-tree (`saqima-worker` + `saq worker --sandbox`):

- per-action directory tree with writable `work/`, `home/` and `tmp/`;
- environment allowlist (`PATH`, `LANG`, `LC_ALL`, `TERM`) and sandbox markers;
- `RLIMIT_CPU` (default 600 s), `RLIMIT_CORE=0`, and `RLIMIT_AS` on Linux;
- action execution in a child process (`saq worker-exec`), so worker state is
  not shared with compiler crashes;
- captured `action.log`; failed sandboxes are retained with the log tail in the
  action error, successful ones are removed;
- artifacts are published to CAS before the action is marked complete.

Operator-level isolation still preferred for hostile tenants:

- Linux: namespaces + landlock/seccomp, or nsjail/bubblewrap;
- macOS: `sandbox-exec` profile or a lightweight VM;
- containers: Docker with `--network=none`, read-only mounts, `--pids-limit`,
  `--memory`.

The scheduler additionally enforces declared CPU/memory/capability/sandbox
requirements before dispatch (`/v1/workers/{id}/claim-report`). It is admission
control, not a substitute for OS isolation.

## Artifact integrity

- Every artifact is content-addressed with BLAKE3.
- Every upload is verified against its key.
- Every download is verified before use.
- A hash collision is not the threat; a missing key input is. Sandboxing and key
  audits address that.

## Worker authentication

A shared manager can require a bearer token for the worker control plane:

```text
saq server ... --worker-token secret        # or SAQIMA_WORKER_TOKEN
saq worker ... --token secret               # or SAQIMA_WORKER_TOKEN
```

- Protected: worker registration, worker heartbeat, claim/claim-report,
  action start/heartbeat/complete and the worker list.
- Tokens are compared in constant time.
- A missing or wrong token returns HTTP 401 before any database mutation.
- Without `--worker-token` the manager runs in an explicit open development
  mode; deployments must set a token or place the manager behind an
  authenticated proxy.
- Token rotation, per-worker credentials and mTLS are not implemented yet; a
  single shared token is the v0 boundary.

## Package signatures and vendoring

- Package metadata is signed with Ed25519 over canonical JSON including name,
  version, source, checksum, source/interface hashes, dependencies, publisher
  and public key.
- Private keys are PKCS#8 Ed25519 in a `0600` hex file.
- `saq registry` rejects unsigned or tampered publishes by default; the
  `--allow-unsigned-packages` flag is a development escape hatch.
- `saq package verify` rejects unsigned packages unless `--allow-unsigned` is
  explicit, always rejects invalid signatures, and requires a `--trust`
  publisher-key pin file when signatures are mandatory. Self-signed indexes are
  not accepted as their own root of trust.
- Vendored indexes are verified against the lockfile: exact package set,
  checksums, source hashes, signed metadata and a canonical lockfile hash.
- The persistent package cache embeds schema/key metadata and fails closed on
  corrupt or mismatched records.
- Current limitation: publisher keys are embedded in the signature
  (trust-on-first-use), not pinned to a registry account. Provenance
  (compiler fingerprint/target) and key revocation are not implemented.
- Vendor carries signed metadata, optional embedded source snapshots, declared
  binaries/objects and the lockfile. `--registry-url` downloads artifact blobs
  and verifies each BLAKE3 digest before writing; vendored artifact files are
  re-verified on load.
- Registry blob uploads are verified against the path digest. Package publish
  rejects metadata that declares a blob the registry does not have.
- Vendored source paths are validated as relative paths; `..`, absolute paths
  and backslashes are rejected before any file is written.

## Cache poisoning

The realistic attack is **key confusion**: an artifact built with an input that
was not hashed is served for a key that claims a different input. Mitigations:

- complete input closure;
- hermetic builds;
- input audit: fail a build that reads undeclared files/env;
- reproducibility checks: rebuild a sample and compare;
- trust tiers and signing;
- never share a cache between mutually untrusted tenants without a namespace.

## Secrets

- Never include the full environment in a key or a log.
- Use an allowlist; hash names and values only for declared inputs.
- Redact secrets in logs and diagnostics.
- Remote workers receive only declared inputs, never the client's environment.

## Quotas and disk pressure

Per client/repo:

- byte quota;
- artifact count quota;
- publish rate limit;
- maximum single artifact size.

Global watermarks:

```text
soft  = 70% of quota  -> background GC
high  = 85%           -> aggressive GC, reject large publishes
hard  = 95%           -> emergency GC, reserve free space
```

The reserve protects the OS, swap and the developer's other work. On a laptop,
reserve at least 20 GB.

## Backups and recovery

What must be backed up:

- the SQLite database (periodic snapshot + WAL checkpoint);
- source packages that exist only in the cache;
- pins and user configuration.

What can be rebuilt:

- build artifacts;
- interfaces (from source);
- indexes.

Recovery procedure:

1. restore the database;
2. verify CAS objects referenced by reachable roots;
3. rescan repos and manifests;
4. rebuild the reference graph;
5. run a full GC pass.

Document and test this procedure. A backup you have never restored is a
hypothesis.

## High availability

v1 is single-node. Be explicit about it:

- SQLite with WAL;
- one writer;
- local CAS;
- restart is fast;
- clients degrade to local builds when the server is down.

If the server is down for a long time, clients can continue to build and queue
publication. The cache is not on the critical path.

A future HA design needs a real distributed database, distributed locks with
fencing, CAS replication and a leader for GC. Do not claim HA before that
exists.

## Observability

- structured logs with request IDs and action keys;
- metrics: clients, leases, artifacts, bytes, hit rate, GC, queue depth,
  worker utilization;
- traces: client request → scheduler → worker → CAS;
- audit log: who pinned/deleted/published what.

## macOS specifics

The self-hosted developer machine is likely macOS. Plan for:

- APFS `clonefile` for cheap copies and worktrees;
- case-insensitive filesystems: canonicalize paths before hashing;
- Unicode normalization differences between HFS+ and APFS;
- arm64 code signatures: cached Mach-O binaries may need ad-hoc re-signing;
- quarantine xattrs on downloaded artifacts;
- `dsymutil` is slow: cache `.dSYM` separately;
- `kqueue` for the reactor;
- deployment target and SDK version are part of the cache key.

## Licensing and compliance

- Caching and sharing binaries of third-party packages can have license
  implications (GPL source availability, proprietary redistribution).
- The registry must record licenses and allow publishers to opt out of binary
  distribution.
- The cache should not become a redistribution loophole. This is a product
  policy decision, not just a technical one.

## Incident response

1. Identify the artifact/key/client.
2. Quarantine the artifact (move to a quarantine namespace, stop serving it).
3. Invalidate the key and any dependent artifacts.
4. Rebuild from trusted inputs.
5. Audit the source of the bad key (missing input, compromised client, poisoned
   registry).
6. Add a regression test to the cache correctness suite.
