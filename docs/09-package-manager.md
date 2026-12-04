# 09 — Package Manager

## Scope

The package manager (`saqp`, currently `saq package`) handles:

- `saqima.toml` manifests;
- dependency resolution and lockfiles;
- source, interface and binary package formats;
- registry publication and retrieval;
- content-addressed verification;
- offline and vendored builds.

It does not handle artifact GC. That is the Global Manager's job.

## Manifest

```toml
[package]
name = "example"
version = "1.0.0"
edition = "1"
description = "optional"
license = "MIT OR Apache-2.0"

[dependencies]
math = "1.2.0"
network = { version = "2.0.0", features = ["tls"] }
local = { path = "../local" }
gitdep = { git = "https://example.com/repo", tag = "v1.2.3" }

[build]
optimization = "release"
target = "native"

[abi]
minimum = "1.0"
```

Rules:

- `package.name` is required and unique within a registry.
- `package.version` is strict semver.
- `edition` selects a language edition, not a compiler version.
- `dependencies` supports simple version strings and detailed tables.
- `build.optimization` is a cache-key input.
- `abi.minimum` declares the minimum module ABI the package can consume.

## Lockfile

`saqima.lock` records exact versions and content identities.

```toml
version = 1

[[package]]
name = "math"
version = "1.2.0"
source = "registry+https://packages.saqima.dev"
checksum = "blake3:..."
dependencies = { core = "1.0.0" }
```

Properties:

- sufficient to reproduce resolution without mutable registry metadata;
- every package has a checksum;
- git sources record the exact commit, not just a tag;
- path sources record a relative path and a source hash;
- the lockfile is committed to the repository.

## Package kinds

| Kind | Contains | Use |
|---|---|---|
| **source** | `.sqi` files, manifest | maximum portability, compile locally |
| **interface** | `.smi`, metadata | type checking without source |
| **binary** | object/binary + `.smi` + manifest | fastest, target-specific |
| **hybrid** | source + interface + selected binaries | default for registry |

A binary package must provide enough interface and ABI metadata for downstream
compilation and linking. It must never require compiler-private metadata for a
stable boundary.

## Resolution

v1 resolution algorithm:

1. Read the root manifest.
2. Build a dependency graph with version requirements.
3. Resolve versions using a deterministic SAT-like solver.
4. Unify features per package (Cargo-style feature unification).
5. Select target-specific dependencies for the active target.
6. Verify ABI compatibility for binary packages.
7. Write the lockfile.
8. Fetch source/interface/binary artifacts by digest.

Determinism requirements:

- same manifest + same registry state => same lockfile;
- resolver tie-breaking is documented and stable;
- no network access after the lockfile is complete.

## Package dependency graph

`saqima-package` builds a package-level graph from the root manifest and a
lockfile:

```text
root manifest + saqima.lock
  -> PackageGraph { nodes, edges }
```

Each node carries:

```text
name, version, source
source_hash      package source identity
interface_hash   public interface identity
own_hash         BLAKE3(name, version, source, source_hash)
check_hash       own + direct dependency interfaces
build_hash       own + recursive dependency builds
dependencies     direct package edges
```

Semantics:

- `check_hash` changes when the package's own source/interface changes or a
  direct dependency's *interface* changes. A dependency source change with an
  unchanged interface does not re-check dependents.
- `build_hash` includes recursive dependency builds, so any source change
  invalidates the package and every dependent's build/link step.
- Lockfiles may provide explicit `source_hash` and `interface_hash`; when
  absent, the checksum/source string is used as the source identity and the
  interface falls back to it.
- missing dependencies, version mismatches, duplicate package names and cycles are rejected.

CLI:

```text
saq package graph <manifest> --lockfile saqima.lock [--baseline old.lock] [--json]
```

`--baseline` compares against a previous lockfile and reports:

```text
reused, invalidated, rechecked, source_changed, interface_changed, added, removed
```

`invalidated` means the build identity changed; `rechecked` means the check
identity changed. The command exits non-zero when a baseline reports a dirty
graph, which makes it usable in CI.

The graph is stored in memory and is independent of the compiler SQLite query
database. It can be serialized as canonical JSON (`PackageGraph::content_hash`)
for future persistent package caching.

## Registry

The registry is an HTTP service with:

- package metadata;
- version listing;
- source tarballs / content-addressed blobs;
- interface and binary artifacts keyed by target and ABI;
- publish and yank operations;
- checksums and signatures;
- ownership and access control.

### Publish protocol

```text
POST /v1/packages
  RegistryPackage {
    name, version, source, checksum,
    source_hash?, interface_hash?,
    dependencies,
    signature?  // ed25519 record
  }

GET /v1/index
GET /v1/packages/{name}/{version}
```

The implemented v0 server verifies the published metadata and signature,
rejects unsigned packages by default, and makes the version immutable. A
development server can opt out with `saq registry --allow-unsigned-packages`;
that flag is not a production mode. `source_hash`/`interface_hash` are content
identities carried by the metadata. The registry exposes a content-addressed
blob store (`PUT/GET /v1/blobs/{hash}`); package metadata can declare
`artifacts[] { kind, target, abi, content_hash }`, and publish requires every
declared blob to exist. Binary artifacts can still come from the Global Manager
CAS when the package does not declare registry artifacts.

## Supply chain

### Signing

Package metadata is signed with Ed25519. The signed payload is the canonical
JSON of:

```text
name, version, source, checksum, source_hash, interface_hash,
dependencies, source_files (when present), publisher, public_key
```

The signature record embeds the publisher and public key:

```toml
[package.signature]
algorithm = "ed25519"
publisher = "alice"
public_key = "503a9c8b...b2d9"
signature = "e1f0..."
```

Commands:

```text
saq package bundle --manifest path/to/saqima.toml \
  [--registry registry.toml] --output package-entry.{json,toml}
saq package keygen --output publisher.key [--public-output publisher.pub]
saq package sign --registry registry.toml --key publisher.key \
  --publisher alice --output registry.signed.toml
saq package verify --registry registry.signed.toml \
  --trust publishers.toml [--allow-unsigned]
```

- `package bundle` walks a package directory, collects `saqima.toml` and
  `.sqi` files into signed-ready metadata, and can replace the entry in an
  existing registry index. The files are covered by the signature.
- Private keys are PKCS#8 Ed25519 in a hex text file written with mode `0600`.
- `verify` rejects a missing signature unless `--allow-unsigned` is explicit.
  When signatures are required, `--trust` must pin publisher names to public
  keys (`[publishers] alice = "<hex>"`); a key embedded in the index is not
  accepted as its own root of trust.
- A present but invalid signature always fails: tampering with a checksum,
  version, dependency, publisher or public key invalidates the payload.
- `saq registry` requires valid signatures on publish by default.
- The registry verifies signatures; clients can call
  `RegistryIndex::verify_signatures(require)` or
  `RegistryClient::fetch_verified_index(true)`.

### Publisher key pinning and revocation

The registry pins publisher keys and refuses later key changes:

- first successful publish for a publisher pins its embedded key by default
  (`pin_first_use`);
- a later package from the same publisher with a different key is rejected;
- pins can be preconfigured with `--pin PUBLISHER=KEY`, and first-use pinning
  can be disabled with `--no-pin-first-use`;
- `--revoke-publisher NAME` rejects every package from that publisher;
- `--revoke-key KEY` rejects that key regardless of publisher;
- `--registry-admin-token` protects live pin/revoke endpoints.

CLI:

```text
saq package pin --registry-url URL --publisher alice --public-key KEY \
  [--admin-token TOKEN]
saq package revoke --registry-url URL --publisher mallory \
  [--public-key KEY] [--admin-token TOKEN]
saq registry ... [--pin alice=KEY] [--no-pin-first-use] \
  [--revoke-publisher NAME] [--revoke-key KEY] \
  [--registry-admin-token TOKEN]
```

Registry endpoints:

```text
GET  /v1/publishers
POST /v1/publishers/{name}/pin     {"public_key":"..."}
POST /v1/publishers/{name}/revoke  {} | {"public_key":"..."}
```

### Durable publisher accounts and transparency

`saqima_package::PublisherStore` persists publisher accounts, pinned keys,
rotation generations and a hash-chained transparency log. The registry can open
one with `router_with_publisher_store(index, policy, Some(path))` or
`run_with_publisher_store`; the file is written atomically after every accepted
publish, pin, rotation or revocation.

```text
account: name, display_name, keys[]
key:     key_id, public_key, rotation, created_at, revoked_at?, reason?
log:     sequence, action, publisher, key_id, public_key, subject,
         recorded_at, previous, hash
```

- The first accepted package pins its publisher key (when `pin_first_use` is
  on). Later packages must name the same pinned key.
- Verification uses the **pinned** key, not the embedded key, so replacing the
  signature key fails even if the new signature is internally valid.
- `rotate_key` revokes active keys and pins the next generation; `revoke_key`
  and `revoke_publisher` are durable and immediately block later publishes.
- Log entries chain with BLAKE3 over the canonical payload and the previous
  hash. `verify_log()` rejects reordering, tampering and broken links.
- Preconfigured `--pin` and `--revoke-*` values are seeded into the store at
  startup, so a restart keeps the same decisions.

Registry endpoints:

```text
GET  /v1/publisher-accounts       {schema_version, accounts}
GET  /v1/publishers/transparency  {schema_version, entries[]}
```

Rotation grace periods, cross-registry key distribution and a public
append-only mirror remain future work.

### Persistent package cache

`saqima-package::PackageCache` is a filesystem cache independent of the
compiler query database:

```text
.saqima/package-cache/
  locks/<resolve-key>.json
  graphs/<graph-key>.json
  packages/<name>-<version>.json
  indexes/<index-hash>.json
```

- resolve key = schema + manifest + registry index;
- graph key = schema + manifest + lockfile;
- records embed schema and key; corrupt or mismatched records fail instead of
  being used;
- writes are atomic (`temp` + `rename`);
- package metadata includes signatures, so cached packages can still be
  verified.

`saq package resolve --cache-dir DIR` reports `package cache: hit|miss`.
`saq package graph --cache-dir DIR` reports `package graph cache: hit|miss`.
`saq package cache-stats --cache-dir DIR` prints entry counts.

## Offline and vendoring

```text
saq package vendor --manifest saqima.toml --lockfile saqima.lock \
  --registry registry.signed.toml --cache-dir .saqima/package-cache \
  --output vendor

saq package resolve --offline --vendor vendor \
  --manifest saqima.toml --output saqima.lock --require-signature
```

Vendor layout:

```text
vendor/
  index.toml           signed package metadata for exactly the locked set
  saqima.lock          exact versions/checksums/source identities
  vendor.json          schema, package/source counts, canonical lockfile hash
  packages/*.json      per-package signed metadata
  packages/<name>-<version>/files/...
                       optional source snapshot carried by signed metadata
```

Offline resolution:

- reads only the vendor directory;
- verifies every publisher signature when `--require-signature` is set;
- checks that vendor index and lockfile contain exactly the same package set;
- checks checksums and source hashes where both sides declare them;
- checks the canonical lockfile hash recorded in `vendor.json`;
- validates the root manifest dependencies through `PackageGraph`;
- when a package carries `source_files`, materializes them under
  `packages/<name>-<version>/files/` and verifies their contents on load.

The v0 vendor payload is package **metadata**, optional source snapshots
embedded in that signed metadata, declared registry artifacts, and the lockfile.
`saq package vendor --registry-url URL` downloads declared artifact blobs,
verifies their digests, and writes them to
`packages/<name>-<version>/artifacts/<hash>`. `--download-strategy` selects
`all` (default), `host_platform`, or `source_only`; `--target` overrides the
host triple for `host_platform`, and `--optimization` narrows the profile.
Source/interface/metadata artifacts are always retained, while unmatched
platform/profile binaries are skipped without fetching their blobs. The Global
Manager CAS remains an alternative artifact source for packages that do not
declare registry blobs. The verifier and cache are content-addressed, so both
sources share the same keys.

`saq build <project> --offline` consumes this data: a vendor bundle is loaded
and verified, or the persistent package cache is read from the lockfile, and
the locked dependency source snapshots are staged with the project before the
normal project compiler runs. Missing metadata or source produces an explicit
offline error instead of a network request.

## Workspaces and monorepos

- A workspace is a set of packages sharing one lockfile and one build graph.
- Workspace members can depend on each other by path.
- The resolver treats the workspace as one version universe to avoid duplicate
  incompatible versions.
- The Global Manager sees each repo separately but can share artifacts across
  members.

## Versioning policy

- Package versions follow semver.
- ABI versions are independent of package versions.
- A package can declare `abi.minimum`; the loader still checks the artifact
  manifest.
- Pre-1.0 packages may break semver; the resolver treats `0.x` minors as
  breaking by default (configurable).

## Implementation status

| Feature | v0 |
|---|---|
| manifest parse/validate | implemented |
| lockfile model/roundtrip | implemented |
| semver matching | implemented |
| deterministic backtracking resolver | implemented (local or HTTP registry index) |
| `saq package resolve` | implemented |
| package dependency graph + invalidation | implemented (`saq package graph`) |
| HTTP registry client/server | implemented prototype (`saq registry`) |
| Ed25519 package signing/verification | implemented (`keygen`/`sign`/`verify`) |
| registry publish signature enforcement | implemented (dev bypass flag) |
| publisher key pinning/revocation | implemented (startup pins, live admin endpoints) |
| durable publisher account/rotation log | implemented (`PublisherStore`, rotation/revocation chain) |
| persistent package cache (locks/graphs/packages/indexes) | implemented |
| vendoring + offline resolution | implemented (signed metadata + lockfile + embedded source snapshots) |
| registry blob transport (`PUT/GET /v1/blobs/{hash}`) | implemented |
| binary artifact metadata + digest-verified vendoring | implemented |
| target/optimization artifact selection (`saq package artifacts`) | implemented |
| server package download strategy (`source_only` / `host_platform` / `all`) | implemented |
| vendor command platform/profile filtering | implemented (`--download-strategy`, `--target`, `--optimization`) |
| workspace resolution | deferred (v0 resolves one manifest/lockfile per repository) |
