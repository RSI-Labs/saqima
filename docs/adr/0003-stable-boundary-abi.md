# ADR-0003: Stable ABI Only at an Explicit Boundary

- **Status:** Accepted
- **Date:** 2026-11-28

## Context

The draft promises a stable module ABI for all modules. That is incompatible
with monomorphization, cross-module inlining, compiler-generated async state
machines and `repr(Saqima)` layouts. Rust has no stable ABI for this reason;
Swift has one but with resilient types and library evolution.

## Decision

Two ABI layers:

- **Internal ABI:** unstable, fast, same compiler fingerprint.
- **Stable ABI:** a small frozen subset at explicit boundaries
  (`#[abi(stable)]`, `extern "saqima"`, plugins, binary packages).

The stable subset allows `repr(C)` types, opaque handles, explicit vtables,
slices, status codes and async operation handles. It forbids compiler-private
layouts, implicit drop, unwinding and monomorphized generics.

## Consequences

Easier:

- cross-repo and cross-version binary reuse for a well-defined surface;
- internal optimization freedom;
- a testable ABI conformance suite.

Harder:

- boundary code needs wrappers/handles;
- cross-boundary inlining is lost;
- the ABI spec and conformance suite are ongoing work.

## Alternatives

- Stable ABI for everything: rejected; requires freezing too much.
- No stable ABI: rejected; defeats the core thesis.
