# ADR-0001: Rust Workspace and Crate Boundaries

- **Status:** Accepted
- **Date:** 2026-11-28

## Context

The ecosystem includes a compiler, language server, package manager, build
coordinator and server. A single crate becomes unmaintainable; too many crates
create dependency cycles and slow builds.

## Decision

Use one Cargo workspace with small, single-responsibility crates:

```text
common, lexer, ast, parser, interface, abi,
build, cas, db, server, client, driver,
codegen-llvm, package, cli, lsp, runtime, std
```

Rules:

- `saqima-common` has almost no dependencies and no domain logic.
- The compiler frontend depends on data crates, never on the server.
- The server depends on `db` and `cas`, never on the compiler.
- The CLI is the only crate that composes everything.
- Optional heavy dependencies (LLVM) sit behind a feature.

## Consequences

Easier:

- unit testing and parallel compilation;
- swapping the LLVM backend;
- using the compiler as a library in the LSP;
- running the coordinator without the language.

Harder:

- more `Cargo.toml` files;
- public API discipline across crates;
- workspace-wide refactors need coordination.

## Alternatives

- One monolithic crate: rejected for build times and coupling.
- Separate repositories: rejected for the first year; too much release overhead.
