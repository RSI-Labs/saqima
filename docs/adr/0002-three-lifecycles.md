# ADR-0002: Separate Source, Artifact and Client Lifecycles

- **Status:** Accepted
- **Date:** 2026-11-28

## Context

The draft calls everything a "dependency" and applies one reference count and
one trash policy to all of it. That conflates three objects with different
failure modes:

- source code may be the only copy;
- build artifacts are always rebuildable;
- client registrations are ephemeral.

## Decision

Model three lifecycles explicitly:

| Object | Retention | Deletion |
|---|---|---|
| Source package | repo roots, pins | never GC the sole copy |
| Build artifact | reachability + cost | trash, then purge |
| Client/repo | lease | expire, release roots |

A build artifact is never a source of truth. Source packages are never evicted
by the artifact cost policy.

## Consequences

Easier:

- safe GC;
- clear backup policy;
- no accidental deletion of local-only work.

Harder:

- more tables and states;
- the UI must explain three concepts;
- clients must understand the difference.

## Alternatives

- One refcount for everything: rejected; it either leaks or deletes data.
- Treat source as just another artifact: rejected; data loss risk.
