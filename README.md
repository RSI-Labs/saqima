# Saqima

**Saqima** is a statically typed systems language, compiler, language server and
global build infrastructure designed for a world where many agents work on the
same codebase at once.

The project has two halves that share one thesis:

1. **A language with a stable module boundary.** Structs and methods, no
   classes; explicit effects; ownership; native async; a stable ABI for the
   small surface that crosses module/repo/compiler boundaries.
2. **A build cache with a memory.** Content-addressed artifacts, reference-aware
   retention, leases, pins and cost-aware garbage collection, so a thousand
   agents can share one build infrastructure without filling the disk.

## Status

**v0.1 — working compiler subset + full build infrastructure.** The language is
usable for small native programs today; the remaining spec surface is tracked in
[`docs/14-roadmap.md`](docs/14-roadmap.md). The repository contains a compiling
Rust workspace that proves the architecture end to end:

- lexer, parser and AST for the 0.1 syntax subset;
- name resolution, type checking, effect checking and NLL ownership/borrow
  checking (`saqima-typeck`);
- structs, enums, traits (static dispatch), inherent methods, generics with
  monomorphization, `if`/`while`/`loop`/`match`, casts and print/exit builtins;
- IR-native canonical-IR lowering to LLVM IR and native executable generation through `clang`;
- immutable `.smi` module interfaces and interface hashing;
- stable ABI descriptors, versioned minor-range admission, cross-compiler stable-boundary checks, `saq abi-check`, and versioned `.smi` decoding/gating with cross-version consumer typechecking;
- complete `ActionKey` construction, a local action cache and in-flight
  deduplication;
- local content-addressed store (CAS);
- SQLite reference graph with leases, pins, reachability and cost-aware GC;
- Global Manager HTTP server with operable dashboard, Prometheus metrics,
  monitor/log/alerts endpoints, remote action/worker endpoints, client
  heartbeat/removal and capability/Docker-mount negotiation, package/module
  reference reconciliation, registry download strategy, target/optimization
  artifact variants, dependency reverse lookup, cost-aware GC with
  reuse/network/rarity scoring, cache watermarks and per-tenant quotas,
  resource-aware admission (capabilities/CPU/memory/sandbox) and a process-level worker sandbox
  (`saqima-worker`) with isolated directories, environment allowlists, OS
  limits and retained failure logs;
- package manifest, lockfile, deterministic semver resolver, cross-package dependency graph with interface/source invalidation, Ed25519 package signing/verification, a persistent package metadata cache and verified offline vendor bundles;
- `saq` CLI, including `build`, `run`, `check`, `fmt`, `lint`, `lsp`, `abi`, `abi-check` and `package resolve`;
- NLL borrow checking with liveness, alias classes and storage lifetimes;
- static trait bounds, multi-trait `&dyn A + B` dispatch, supertrait upcasting, associated-type/GAT projections, `dyn Trait<Item = ...>` bindings, generic impl dynamic-dispatch targets, trait coherence/overlap checks and the orphan rule;
- thread-local runtime effect handlers, one-shot and stackful cross-function/module multi-shot (`resume`);
- an 18-module runtime standard library plus `log`, `debug`, and a
  `cli` framework with Help/Version/Usage generation, subcommand routing,
  validation helpers, prompts, progress, and Bash/Zsh/Fish completion;
- async functions as resumable state machines with `spawn`/`await`/`cancel`, a work-stealing executor, structured scopes and `Send` checks, global shutdown, task/parameter async drop, path-sensitive user-defined `Drop` async destructors for parameters/locals/results with recursive field/generic glue, join/result propagation and cooperative cancellation;
- canonical `saqfmt` formatting with comment/doc-comment preservation, a stable-rule-ID `saqlint` linter, a parallel `saq test` runner with hermetic result caching, `saqdoc` public-interface docs (JSON/HTML), `saqdbg` DWARF/dSYM LLDB debugging with async-state pretty printers and optional persisted/distributed ThinLTO project builds;
- versioned canonical IR, per-function hashes and a persistent SQLite query database with per-function dependency body-check skipping, function-granular reuse, project-wide module/function dependency caches, IR-keyed codegen caching and LRU quotas;
- project-level multi-module loading, ordering, interface hashes and linking, with executable reuse and cached unchanged-module relocatable bundles;
- runtime `block_on` and capability vocabulary;
- LSP diagnostics, JSON-RPC framing, formatting, lint quick fixes, definition/references/completion/rename, hover/signature help, semantic tokens, workspace index/symbols and cooperative mid-request cancellation.

The full plan is in [`PLAN.md`](PLAN.md) and [`docs/`](docs/README.md).
The original design drafts live in [`draft/`](draft/).

## Quick start

```bash
./scripts/check.sh          # fmt + clippy + tests + smoke tests
```

Or run the pieces individually:

```bash
cargo test --workspace
cargo run -p saqima-cli -- check examples/hello.sqi
cargo run -p saqima-cli -- build examples/hello.sqi --run
cargo run -p saqima-cli -- build examples/project --run
cargo run -p saqima-cli -- check examples/project
cargo run -p saqima-cli -- abi examples/hello.sqi --check
cargo run -p saqima-cli -- action-key examples/hello.sqi --optimization release
cargo run -p saqima-cli -- package check examples/saqima.toml
cargo run -p saqima-cli -- package resolve examples/saqima.toml --registry examples/registry.toml --output /tmp/saqima.lock
```

Run the Global Manager and register a workspace:

```bash
cargo run -p saqima-cli -- server --db /tmp/saqima/manager.db --cas /tmp/saqima/cas
cargo run -p saqima-cli -- client register --server http://127.0.0.1:7878 --path .
cargo run -p saqima-cli -- build examples/hello.sqi --server http://127.0.0.1:7878 --run
```

The second build from a different local cache root hits the shared server cache
and runs the published binary. The dashboard is at `http://127.0.0.1:7878/`,
Prometheus metrics at `/metrics`, and queryable runtime logs at `/v1/logs`.

Build a project without network access from a vendor bundle or cached lockfile:

```bash
cargo run -p saqima-cli -- package vendor --manifest app/saqima.toml \
  --lockfile app/saqima.lock --registry examples/registry.toml \
  --allow-unsigned --output vendor
cargo run -p saqima-cli -- build app --offline --vendor vendor
```

Inspect the local CAS:

```bash
HASH=$(cargo run -p saqima-cli -- cache put examples/hello.sqi)
cargo run -p saqima-cli -- cache path "$HASH"
cargo run -p saqima-cli -- cache get "$HASH" /tmp/hello.copy.sqi
```

## Repository layout

```text
crates/
  saqima-common/        hashes, spans, diagnostics, independent versions
  saqima-lexer/         tokenizer
  saqima-ast/           syntax tree
  saqima-parser/        recursive-descent parser
  saqima-typeck/        name/type/effect/ownership checking
  saqima-interface/     immutable .smi interface, versioned artifact gate and hash
  saqima-abi/           stable ABI descriptors and compatibility checks
  saqima-build/         ActionKey, build actions, single-flight queue
  saqima-cas/           local content-addressed store
  saqima-db/            SQLite reference graph, leases, roots, GC
  saqima-server/        Global Manager HTTP server
  saqima-client/        Global Manager client + local offline cache
  saqima-driver/        compiler frontend driver
  saqima-ir/            canonical IR v9: metadata + structured IrProgram
  saqima-query/         persistent query database
  saqima-codegen-llvm/  canonical IR -> LLVM IR -> object/executable via clang
  saqima-package/       manifest, lockfile and semver resolver
  saqima-registry/      package registry HTTP service and client
  saqima-cli/           `saq` command line
  saqima-format/        canonical formatter and `saqfmt`
  saqima-lint/          AST linter and `saqlint`
  saqima-test/          `#[test]` discovery, parallel runner and caching
  saqima-doc/           public-interface documentation (`saqdoc`, JSON/HTML)
  saqima-dbg/           debug builds, dSYM and LLDB integration (`saqdbg`)
  saqima-lsp/           language-server foundation
  saqima-runtime/       executor bridge and effect capabilities
  saqima-worker/        worker sandbox: isolated dirs/env, limits, logs
  saqima-std/           standard library facade
libs/
  saqima-network/         Async runtime lib (tasks, channels, sync, timers, TCP/UDP/fs)
docs/                   architecture, ABI, cache, server, roadmap
draft/                  original language and product drafts
examples/               sample source and manifest
```

## Design in one page

```text
Agent / CLI / LSP
       |
       v
  Client SDK  --->  Global Manager  --->  SQLite reference graph
       |                 |                      |
       |                 v                      v
       |            Scheduler / Workers      CAS (content-addressed)
       |                 |
       v                 v
  Compiler frontend -> canonical IR v9 (IrProgram) -> IR-native LLVM -> object -> linker
```

The critical invariant is that **cache identity is derived from a complete
input closure**, not from a file path or a compiler version string. A second
invariant is that **build artifacts are rebuildable and evictable**, while
**source packages and client registrations have their own lifecycles**. The
reference graph is reconciled from manifests and filesystem state; client
reports are hints, not truth.

## Documentation

- [`PLAN.md`](PLAN.md) — executive plan and milestones
- [`docs/README.md`](docs/README.md) — documentation index and reading order
- [`docs/05-abi.md`](docs/05-abi.md) — stable module ABI, async ABI, generics
- [`docs/06-build-cache.md`](docs/06-build-cache.md) — ActionKey, CAS, incrementality
- [`docs/07-global-manager.md`](docs/07-global-manager.md) — leases, GC, reconciliation
- [`docs/14-roadmap.md`](docs/14-roadmap.md) — phased delivery plan
- [`docs/18-llvm-backend.md`](docs/18-llvm-backend.md) — LLVM backend plan
- [`docs/19-checker.md`](docs/19-checker.md) — checker design
- [`docs/21-language-subset.md`](docs/21-language-subset.md) — exact executable subset
- [`docs/22-project-compiler.md`](docs/22-project-compiler.md) — multi-module project builds
- [`docs/25-language-correctness-audit.md`](docs/25-language-correctness-audit.md) — 2026-12 language safety fixes, tests and remaining gaps
- [`docs/26-standard-library-design.md`](docs/26-standard-library-design.md) — standard-library layers, module taxonomy and CLI framework
- [`docs/27-standard-library-test-plan.md`](docs/27-standard-library-test-plan.md) — functional test matrix, fixtures and standard-library runbook

## License

MIT OR Apache-2.0.
