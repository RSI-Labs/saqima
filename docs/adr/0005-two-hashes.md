# ADR-0005: InterfaceHash and ImplHash, Complete ActionKey

- **Status:** Accepted
- **Date:** 2026-11-28

## Context

A module checksum over source files is both too coarse and too fine: it
invalidates dependents on private changes, and it misses compiler flags, target
and dependency interfaces. The draft's "hash the source files" rule cannot
support fine-grained incremental compilation.

## Decision

Two hashes:

- `InterfaceHash`: public types, signatures, effects, ABI metadata, dependency
  interface hashes, format versions.
- `ImplHash`: InterfaceHash + private bodies, codegen flags, compiler
  fingerprint, target, dependency implementation hashes.

An `ActionKey` includes the complete semantic input closure: compiler
fingerprint, target, CPU features, SDK, optimization, codegen flags, feature
flags, environment allowlist, ABI versions, dependency hashes and source hash.

## Consequences

Easier:

- early cutoff: private changes do not recompile dependents;
- correct cache hits across machines;
- actionable miss-reason telemetry.

Harder:

- every new input must be added to the key;
- the interface model must be stable and canonical;
- missing an input is a silent correctness bug, so tests and audits are needed.

## Alternatives

- Source-only hash: rejected; incorrect and coarse.
- Compiler-version-only key: rejected; misses flags/target/deps.
