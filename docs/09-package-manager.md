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
POST /v1/packages/{name}/{version}
  manifest
  source_hash
  interface_hash
  artifacts[] (kind, target, abi, content_hash, signature)
```

The registry verifies hashes and signatures, stores blobs in its CAS, and makes
the version immutable. A yank hides a version from new resolution but does not
delete it.

### Download protocol

```text
GET /v1/packages/{name}/{version}
GET /v1/artifacts/{content_hash}
```

The client verifies every blob against its digest before use.

## Supply chain

- Every published artifact is signed by the publisher.
- The registry records provenance: who built it, with which compiler
  fingerprint, on which target.
- The lockfile pins digests, not just versions.
- `saq audit` (planned) verifies signatures, yanked versions and ABI
  compatibility.
- SBOM export is a later feature.

## Offline and vendoring

- `saq vendor` copies source/interface/binary blobs into a vendor directory.
- `saq build --offline` resolves only from the lockfile and local CAS/vendor.
- Vendored builds use the same content hashes as online builds.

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
| signatures/provenance | planned |
| vendor/offline build | planned |
| workspace resolution | planned |
