# Saqima Documentation

Status: **v0.1 — architecture plan and walking skeleton.**

The original product and language drafts are in [`../draft/`](../draft/). These
documents turn those drafts into an implementable architecture. Where a draft
decision is changed, the change is called out explicitly (especially in
[`16-open-decisions.md`](16-open-decisions.md) and the ADRs).

## Reading order

If you read only four documents, read these:

1. [`05-abi.md`](05-abi.md) — what a module boundary promises.
2. [`06-build-cache.md`](06-build-cache.md) — what makes a build reusable.
3. [`07-global-manager.md`](07-global-manager.md) — what keeps the cache honest.
4. [`14-roadmap.md`](14-roadmap.md) — what gets built next.

For the current language contract and recent safety fixes, read
[`21-language-subset.md`](21-language-subset.md) and
[`25-language-correctness-audit.md`](25-language-correctness-audit.md).

## Index

| Document | Contents |
|---|---|
| [`01-product-scope.md`](01-product-scope.md) | vision, personas, v1 scope, non-goals, metrics |
| [`02-system-architecture.md`](02-system-architecture.md) | components, data flow, deployment, trust boundaries |
| [`03-compiler.md`](03-compiler.md) | pipeline, query database, LLVM, incrementality |
| [`04-language-frontend.md`](04-language-frontend.md) | lexer, parser, AST, types, effects, ownership, async |
| [`05-abi.md`](05-abi.md) | stable module ABI, interface format, async/effect/generic ABI |
| [`06-build-cache.md`](06-build-cache.md) | ActionKey, cache hierarchy, CAS, hermeticity, dedup |
| [`07-global-manager.md`](07-global-manager.md) | server, reference graph, leases, GC, scheduler |
| [`08-client-cli.md`](08-client-cli.md) | client modes, CLI, local cache, offline behavior |
| [`09-package-manager.md`](09-package-manager.md) | manifest, lockfile, registry, supply chain |
| [`10-runtime-stdlib.md`](10-runtime-stdlib.md) | executor, effects, IO, threads, standard library |
| [`11-tooling.md`](11-tooling.md) | LSP, formatter, linter, test runner, debugger, agent API |
| [`12-security-operations.md`](12-security-operations.md) | threat model, sandboxing, quotas, HA |
| [`13-testing-conformance.md`](13-testing-conformance.md) | test pyramid, chaos, ABI conformance, benchmarks |
| [`14-roadmap.md`](14-roadmap.md) | phases, deliverables, exit criteria |
| [`15-data-model-api.md`](15-data-model-api.md) | SQL schema, REST API, state machines |
| [`16-open-decisions.md`](16-open-decisions.md) | required decisions and recommendations |
| [`17-draft-traceability.md`](17-draft-traceability.md) | every draft requirement mapped to plan, crate and phase |
| [`18-llvm-backend.md`](18-llvm-backend.md) | canonical IR → LLVM IR, object, debug info, determinism |
| [`19-checker.md`](19-checker.md) | name/type/effect/borrow checking and incrementality |
| [`20-verification.md`](20-verification.md) | recorded v0 test and end-to-end evidence |
| [`21-language-subset.md`](21-language-subset.md) | exactly what parses/checks/compiles today |
| [`22-project-compiler.md`](22-project-compiler.md) | multi-module loading, ordering, linking and interfaces |
| [`23-canonical-ir.md`](23-canonical-ir.md) | versioned canonical IR, hashing and printer |
| [`24-query-database.md`](24-query-database.md) | persistent query keys, SQLite schema and memoization |
| [`25-language-correctness-audit.md`](25-language-correctness-audit.md) | 2026-12-04 language fixes, regression matrix and remaining gaps |
| [`26-standard-library-design.md`](26-standard-library-design.md) | standard-library layers, module taxonomy, CLI framework, protocols and tooling APIs |
| [`27-standard-library-test-plan.md`](27-standard-library-test-plan.md) | functional test layers, module coverage matrix, fixtures, runbook and defect evidence |
| [`adr/`](adr/) | architecture decision records |

## Conventions

- **MUST / SHOULD / MAY** follow RFC 2119.
- **v0** means the walking skeleton in this repository.
- **v1** means the first usable release: one language, one machine, many agents.
- Version numbers are independent: language edition, module ABI, runtime ABI,
  interface format, canonical IR, artifact format, compiler and stdlib.
- Hashes are BLAKE3, rendered as 64 lowercase hex characters.
- All timestamps are Unix seconds unless stated otherwise.

## What is real today

The documents are not a promise that everything exists. The current code is:

```text
crates/saqima-lexer          tokenizer                        tested
crates/saqima-parser         recursive-descent parser         tested
crates/saqima-typeck         NLL checker + typed HIR         tested
crates/saqima-ir             versioned canonical IR          tested
crates/saqima-query          persistent SQLite query DB      tested
crates/saqima-interface      .smi model + interface hash      tested
crates/saqima-abi            ABI descriptor + compatibility   tested
crates/saqima-build          ActionKey + action cache         tested
crates/saqima-cas            local CAS                        tested
crates/saqima-db             SQLite graph + GC + actions      tested
crates/saqima-server         HTTP API + dashboard + metrics   tested
crates/saqima-client         HTTP client + offline cache      tested
crates/saqima-driver         check/interface/ABI driver       tested
crates/saqima-codegen-llvm   LLVM IR + clang + stub           tested
crates/saqima-package        manifest + lockfile + resolver   tested
crates/saqima-registry       registry HTTP service/client    tested
crates/saqima-cli            `saq` command line               tested
crates/saqima-runtime        block_on + capabilities          tested
crates/saqima-lsp            diagnostics + JSON-RPC           tested
```

Run `cargo test --workspace` for the evidence. The suite spans 28 crates and
includes compilation and execution of native binaries; exact counts are
reported by the test binaries and by
[`25-language-correctness-audit.md`](25-language-correctness-audit.md).
