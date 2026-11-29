# ADR-0009: Local-First Execution, Server as Coordinator

- **Status:** Accepted
- **Date:** 2026-11-28

## Context

The draft defaults to "the server fetches and compiles everything for the
client." That makes the server a throughput bottleneck, a single point of
failure and a security boundary for executing untrusted code.

## Decision

- Default: the client checks the shared index, compiles locally on a miss, then
  publishes to the CAS.
- The server coordinates, indexes, deduplicates and optionally executes on
  workers.
- Remote execution is opt-in and sandboxed.
- When the server is down, clients continue to build and queue publication.

## Consequences

Easier:

- horizontal scalability of compilation;
- graceful degradation;
- no server-side source access for native builds;
- lower latency.

Harder:

- clients need a local CAS;
- publication is asynchronous and must be idempotent;
- deduplication needs in-flight coordination.

## Alternatives

- Server-side compilation by default: rejected; bottleneck and risk.
- Fully distributed peer-to-peer: deferred; too complex for v1.
