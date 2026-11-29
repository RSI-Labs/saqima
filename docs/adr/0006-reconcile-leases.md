# ADR-0006: Reconcile References and Use Leases

- **Status:** Accepted
- **Date:** 2026-11-28

## Context

The draft assumes clients reliably report every dependency add/remove and that
the server can delete a client's modules when it cannot be reached. Agents
crash, networks partition and repos are deleted manually. Reporting alone drifts;
delete-on-unreachable destroys caches.

## Decision

- The reference graph is **reconciled** from manifests, lockfiles, filesystem
  scans and the artifact index.
- Client reports are hints for low latency, not truth.
- Clients hold leases renewed by heartbeat.
- Missed heartbeats move a client to `suspect`; lease expiry releases roots.
- A single failed request never deletes an artifact.
- The server never deletes the only copy of non-reconstructible source.

## Consequences

Easier:

- correct behavior under crashes and partitions;
- no cache-nuke on a network blip;
- auditable ownership.

Harder:

- periodic scanning is needed;
- remote clients need an explicit manifest/digest exchange;
- lease TTL tuning.

## Alternatives

- Trust client reports: rejected; drift.
- Delete on unreachable: rejected; data loss and rebuild storms.
