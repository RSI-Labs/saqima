# ADR-0008: Same-Toolchain Sharing Before Cross-Version ABI

- **Status:** Accepted
- **Date:** 2026-11-28

## Context

The draft's thesis includes "compatible compiler versions share binary
modules." That is the hardest possible ABI requirement. Cross-repo, cross-agent
sharing with an identical toolchain already captures most of the value and is
much easier.

## Decision

- v1 cache keys include the complete compiler fingerprint.
- Cross-repo and cross-agent sharing requires a matching fingerprint.
- Cross-compiler-version sharing is limited to the frozen boundary subset in P6.
- The ABI conformance suite is built incrementally, starting with same-version
  tests.

## Consequences

Easier:

- ship the cache before the ABI is perfect;
- no silent miscompiles from compiler skew;
- a clear upgrade story: rebuild once per toolchain.

Harder:

- compiler upgrades invalidate the cache;
- the "share everywhere" story is initially "share across agents on the same
  toolchain."

## Alternatives

- Cross-version from day one: rejected; too much research risk.
- No sharing at all: rejected; misses the core product value.
