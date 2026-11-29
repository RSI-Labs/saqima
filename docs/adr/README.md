# Architecture Decision Records

Each ADR records a decision that is expensive to reverse. The format is:

- **Status:** proposed / accepted / superseded
- **Context:** the forces at play
- **Decision:** what we chose
- **Consequences:** what becomes easier and harder
- **Alternatives:** what we rejected

| ADR | Decision |
|---|---|
| [0001](0001-rust-workspace.md) | Rust workspace and crate boundaries |
| [0002](0002-three-lifecycles.md) | Separate source, artifact and client lifecycles |
| [0003](0003-stable-boundary-abi.md) | Stable ABI only at an explicit boundary |
| [0004](0004-async-handle-abi.md) | Async crosses boundaries as an opaque handle |
| [0005](0005-two-hashes.md) | InterfaceHash and ImplHash, complete ActionKey |
| [0006](0006-reconcile-leases.md) | Reconcile references and use leases |
| [0007](0007-cost-aware-gc.md) | Reachability for safety, cost for eviction |
| [0008](0008-same-toolchain-first.md) | Same-toolchain sharing before cross-version |
| [0009](0009-local-first.md) | Local-first execution, server as coordinator |
