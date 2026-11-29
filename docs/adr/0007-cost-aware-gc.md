# ADR-0007: Reachability for Safety, Cost for Eviction

- **Status:** Accepted
- **Date:** 2026-11-28

## Context

The draft says "cost-aware GC" but the proposed policies are least-referenced,
oldest, or trash-by-max-reference. Reference counts are a safety mechanism, not
an efficiency policy: a cheap artifact used once and an expensive artifact used
once look the same to a refcount.

## Decision

Separate the two concerns:

- **Safety:** never evict anything reachable from an unexpired root, pinned or
  currently in use.
- **Efficiency:** evict by a cost-aware score:

```text
score = (reuse_probability * recompute_cost) / size
```

v0 approximates this with `recompute_cost_ms ASC, last_used ASC, size DESC`,
then measures and tunes.

GC uses watermarks, per-tenant quotas, a reversible trash state and a timed
purge.

## Consequences

Easier:

- expensive artifacts survive;
- cheap artifacts free space quickly;
- predictable behavior under disk pressure.

Harder:

- needs build-time measurement and reuse telemetry;
- the score coefficients need tuning;
- users must understand pin vs lease vs quota.

## Alternatives

- Pure LRU: rejected; ignores rebuild cost.
- Pure refcount: rejected; leaks and ignores cost.
