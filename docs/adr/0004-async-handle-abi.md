# ADR-0004: Async Crosses Boundaries as an Opaque Handle

- **Status:** Accepted
- **Date:** 2026-11-28

## Context

`async fn` is lowered to a compiler-generated state machine. Its layout, drop
glue and resume points are compiler-version-specific. Passing it by value across
a module boundary makes a stable ABI impossible.

## Decision

- Internally, async uses stackless state machines for zero-cost polling.
- At a stable boundary, async exposes an opaque `SaqimaTask` handle with a
  versioned `poll`/`cancel`/`destroy` vtable.
- The `Waker` layout and vtable are frozen and versioned.
- For C/FFI, a callback + cancel-handle variant is preferred.
- The artifact declares a runtime capability such as `async-runtime-v1`; the
  loader rejects mismatches.

## Consequences

Easier:

- async can cross module and compiler-version boundaries;
- executors can be replaced without changing module ABI;
- C interop is straightforward.

Harder:

- a boundary async call allocates/boxes;
- the runtime ABI must be versioned;
- two runtimes in one process must not be mixed.

## Alternatives

- Expose state machines: rejected, unstable.
- Ban async at boundaries: rejected, too restrictive.
- Stackful coroutines: deferred; possible future spike.
