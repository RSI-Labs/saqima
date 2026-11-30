# 17 — Draft Traceability

This document maps every requirement in [`../draft/goal.md`](../draft/goal.md) and
[`../draft/language_specs.md`](../draft/language_specs.md) to a design document,
a crate, a phase and a status. It is the checklist that proves the plan is
grounded in the draft rather than a parallel design.

Status values:

- **done** — implemented and tested in v0.
- **planned** — designed, scheduled in the roadmap.
- **changed** — implemented differently from the draft, with a reason.
- **deferred** — intentionally out of v1.

## A. Product goal and thesis

| Draft | Requirement | Where | Status |
|---|---|---|---|
| goal.md L1 | design all compilers, checker, global cache DB, package manager | docs/03, 05, 07, 09, 19, 22 | working subset + full infrastructure |
| goal.md L9–11 | stable module ABI across modules/repos/compatible compilers | docs/05, ADR-0003, ADR-0008 | stable boundary subset; cross-version stable linking, admission, `.smi` decoder/gate, consumer type checking and trait/effect method reconstruction implemented; associated-type/impl records pending |
| goal.md L14–16 | fine-grained incremental cache at file/function/interface/generic/action | docs/03, 06, 23, 24 | interface hash, ActionKey, canonical IR, persistent check cache, function-granular canonical value reuse, per-function dependency body-check skipping, project-wide module/function dependency cache, cross-package graph invalidation, IR-keyed codegen cache and eviction done; persistent package metadata cache/signing/vendoring done |
| goal.md L19–21 | global build coordinator deduplicates agents | docs/07, crates/saqima-build, saqima-db | done (queue/dedup) |
| goal.md L24–26 | reference-aware artifact storage | docs/07, crates/saqima-db | done (roots/reachability) |
| goal.md L29–31 | cost-aware GC | docs/07, ADR-0007 | partial (cost ordering) |
| goal.md L34 | 1000 agents, one shared build infrastructure | docs/07, 13, 14 | planned (100-agent target) |

## B. Language requirements

| Draft | Requirement | Where | Status |
|---|---|---|---|
| L38 | strong static typing, no classes, structs + methods | docs/04, crates/saqima-ast/typeck | parser/typeck/methods done for subset |
| L40 | minimal syntax for tokenizer/parser performance | docs/04, crates/saqima-lexer/parser | done for 0.1 subset |
| L42 | lambda, effects, ownership, IO, async, threads, processes, coroutines | docs/04, 05, 10, 19 | effects and async state machines implemented; threads/processes and closures pending |
| L44 | static compilation, per-file incremental, global cache | docs/03, 06, 24 | static build, action cache, persistent check/codegen query DB, function-granular canonical value reuse, per-function dependency body-check skipping, project-wide module/function dependency cache, cross-package graph and quotas done; persistent package metadata cache/signing/vendoring done |
| L46 | LLVM optimization per file | docs/03, crates/saqima-codegen-llvm | LLVM IR + clang done for executable subset |
| L48 | global manager, checksum-indexed cache | docs/06, 07 | ActionKey + CAS done |
| L50 | fetch binary on hit, compile on miss | docs/02, 06, 08 | client/local-first done |
| L52 | delete stale cache when files disappear/update | docs/07, ADR-0002/0006 | changed: reachability + leases, not file mtime |

## C. Package manager / server requirements

| Draft | Requirement | Where | Status |
|---|---|---|---|
| L63 | unified package management, link instead of copy | docs/09, crates/saqima-package | manifest/lockfile done; resolver planned |
| L65 | compile once, share binaries across agents | docs/06, 07 | ActionKey + single-flight done |
| L69–73 | caches are one-way and fill local storage | docs/07, ADR-0007 | addressed by roots/GC |
| L77 | server as tyrant, clients register | docs/07, 08, 15, crates/saqima-server | done |
| L79 | dependency refcount add/remove reporting | docs/07, ADR-0006 | changed: reconcile + leases |
| L81 | trash bin for source and binaries | docs/07, crates/saqima-db | done (trash/purge) |
| L83 | disable trash => delete unreferenced | docs/07 | planned (config) |
| L85–89 | server prepares deps, default server-side fetch/compile | docs/06, 07, ADR-0009 | changed: local-first, server coordinates |
| L91 | module checksum = source files + filenames | docs/05, 06, ADR-0005 | changed: InterfaceHash + ImplHash + ActionKey |
| L93 | transitive deps cached, reference graph, GC | docs/06, 07, crates/saqima-db | done (artifact_deps + reachability) |
| L95–97 | per-client optimization level | docs/06, 16 | changed: small profile set; bitcode cache later |
| L99–101 | source/binary packages with target metadata | docs/05, 09, crates/saqima-abi | package metadata/signing/vendoring, durable publisher accounts/rotation/transparency, registry HTTP/blob transport and binary artifact vendoring done; multi-artifact target/optimization selection done; vendor platform filtering pending |
| L103–105 | OS/arch/compiler defaults | docs/05, 09 | target model done; "latest" default rejected |
| L107 | server download strategy | docs/07, 09 | planned |
| L109–111 | client delete reports | docs/07, 08 | done (DELETE client/roots); reconcile planned |
| L113–115 | server scans local repo for orphans | docs/07 | planned |
| L117–123 | pin/unpin, pin disabled behavior | docs/07, crates/saqima-db | pin done; "no report" corrected via reconcile |
| L125–133 | native / local Docker / remote modes | docs/08 | model designed; remote outbound-only |
| L131 | delete client data when unreachable | docs/07, ADR-0006 | changed: lease + grace, never nuke on one failure |
| L135 | database for clients/deps | docs/15, crates/saqima-db | done (SQLite) |
| L137 | request handling + one compile per module | docs/07, crates/saqima-build/db | changed: ActionKey single-flight |
| L139 | server server config file (implemented) | docs/08, 15 | partial (CLI flags) |
| L141–143 | actions, workers, local/remote execution | docs/07, 20 | action queue, worker registry, resource-aware claim/lease/heartbeat/complete, sandboxed remote source build, blocked-action diagnostics, per-host quotas, opt-in live-pressure admission and priority ordering done; preemption and durable/authenticated callback delivery pending |
| L145 | web UI | docs/11, 14 | read-only dashboard implemented; full UI P5 |
| L147 | logging system | docs/12 | planned (structured logs) |
| L149 | cache size and log size limits | docs/07, 12 | quotas/watermarks designed |
| L151 | monitoring and alerts | docs/12 | planned |
| L153 | client local fetch/compile/cache/offline | docs/08, crates/saqima-client | local cache done; offline resolution planned |
| L155–157 | pin cleanup when repo deleted | docs/07, crates/saqima-db | `release_client` done |

## D. Language specification parts

| Spec part | Requirement | Where | Status |
|---|---|---|---|
| P1 | stable module ABI | docs/05, ADR-0003 | boundary designed and versioned; cross-version stable link/run, `.smi` gate, consumer type checking, trait/effect reconstruction and an async/effect/generic-dictionary fixture matrix implemented; associated-type/impl records pending |
| P2 | explicit dependencies | docs/04 | parser done; resolver planned |
| P3 | parallel compilation | docs/03, 06, 24 | query DB, action cache, sandboxed remote worker execution, per-host quotas and opt-in live pressure done; preemption pending |
| P4 | immutable interfaces | docs/05, crates/saqima-interface | done |
| P5 | deterministic builds | docs/06, 13 | key design done; reproducibility suite planned |
| P6 | explicit effects | docs/04, 05 | syntax/ABI designed; checker planned |
| P7 | explicit ownership | docs/04 | syntax; checker planned |
| P8 | optimization freedom | docs/05 | internal/stable split done |
| P9 | artifact reuse | docs/06, 07 | CAS + refs done |
| P10 | agent-friendly APIs | docs/11 | JSON API partial |
| Part II | lexical/syntax | crates/saqima-lexer/parser | done for 0.1 subset |
| Part III | structs/enums/traits/generics | docs/04, 19, 22 | static/dynamic traits (`dyn A + B`, upcasting), generics, trait bounds, associated-type/GAT projections, `dyn Trait<Item = ...>` bindings, generic-impl dyn targets, bounded GAT trait objects and trait coherence/orphan rules done; specialization pending |
| Part IV | functions/closures | docs/04 | parser done; semantics planned |
| Part V | ownership/lifetimes/unsafe | docs/04, 19 | NLL borrow/storage lifetimes implemented; explicit lifetime syntax, drop glue and unsafe checking pending |
| Part VI | effects/handlers | docs/04, 05, 19, 22 | effect checking, propagation, masking, thread-local handler stack and stackful cross-function/module multi-shot done; aggregate answers, escaping continuations and a stable cross-version protocol pending |
| Part VII | async/threads/tasks/processes | docs/04, 05, 10, 19 | async state machines, work-stealing pool, global shutdown, path-sensitive task/param/local/result async drop, recursive field/generic destructor glue and effectful tasks with thread-local handlers implemented; structured scopes and Send checking implemented; process model pending |
| Part VIII | control flow/patterns/defer | docs/04, crates/saqima-parser | parser done; typeck planned |
| Part IX | modules/packages | docs/04, 09, 22 | project multi-module builds, generic structs/enums/methods and receivers, trait bounds, enum struct payloads, imported bodies, private helper closure, manifest, resolver and registry done |
| Part X | stable ABI | docs/05 | versioned descriptors, minor-range admission, cross-compiler fixtures, old-artifact link/run, async/effect/generic-dictionary contract matrix and `.smi` consumer trait/effect typechecking done; associated-type/impl metadata and Windows target conformance pending |
| Part XI | compiler pipeline/LLVM | docs/03, 18, 23, crates/saqima-codegen-llvm | canonical IR v9, IR-native LLVM backend, DWARF/dSYM debug info, async debug mapping/pretty printers and persisted/distributed ThinLTO done; formal ABI pending |
| Part XII | global artifact system | docs/06, 07, 24 | CAS/reference graph and persistent query DB done |
| Part XIII | standard library | docs/10, crates/saqima-std | facade |
| Part XIV | contracts/verification/security | docs/04, 12 | deferred |
| Part XV | FFI | docs/05, 18, 20 | `extern "C"`/`#[ffi(C)]` declarations, ABI-safe scalar/pointer checking, raw LLVM calls and linker resolution done; headers, callbacks, variadics and C exports pending |
| Part XVI | toolchain | docs/08, 11, crates/saqima-cli, saqima-format, saqima-lint, saqima-test, saqima-doc, saqima-dbg | build/run/check/lsp/abi/package resolve plus `saqfmt`/`saqlint`/`saq test`/`saqdoc`/`saqdbg` |
| Part XVII | diagnostics/LSP/agent interface | docs/03, 11, crates/saqima-lsp | diagnostics, JSON-RPC, formatting, lint quick fixes, definition/completion/rename, hover/signature help, semantic tokens, workspace index/references and cooperative mid-request cancellation done; completion resolve pending |
| Part XVIII | runtime/platform | docs/10, crates/saqima-runtime | block_on done |
| Part XIX | versioning | docs/05, crates/saqima-common | constants done |
| Part XX | testing/conformance | docs/13 | 589 tests; full conformance suites planned |
| Part XXI | example program | examples/hello.sqi | subset done |
| Part XXII | roadmap | docs/14 | done |
| Part XXIII | decisions/deferred | docs/16 | done |
| Appendix A | spec hierarchy | docs/README.md | consolidated to 17 docs |
| Appendix B | invariants | docs/02, 05 | done |

## E. Deliberate changes from the draft

These are not omissions. They are corrections based on the architecture review.

| Draft idea | Change | Why |
|---|---|---|
| one module checksum | InterfaceHash + ImplHash + ActionKey | early cutoff and correct cache identity |
| refcount everything | three lifecycles | source data loss vs artifact eviction |
| client reports are truth | reconcile from manifests/scans | clients crash and lie |
| delete on unreachable | lease + grace + release roots | avoid cache nukes |
| default server-side compile | local-first | bottleneck, SPOF, security |
| remote client inbound port | outbound persistent connection | NAT/firewall reality |
| per-client optimization level | small profile set + bitcode | storage explosion |
| stable ABI for all code | stable boundary subset | generics/async/LTO incompatibility |
| cross-version ABI in v1 | same-toolchain full sharing; stable boundary cross-version admission/linking | risk reduction |
| web UI/log/monitoring first | after core loop | scope control |
| module name with dots and imports with dots | parser accepts both `.` and `::` | match the draft examples |

## F. What is intentionally not in v1

- aggregate continuation values, escaping continuations, answer-type polymorphism and a stable cross-version continuation protocol;
- cross-compiler-version binary sharing outside the frozen boundary;
- distributed consensus / multi-server HA;
- Windows shipping;
- GPU/NPU;
- self-hosting;
- public registry billing;
- web UI before P4.

Every deferred item has a phase or an open decision in
[`14-roadmap.md`](14-roadmap.md) and [`16-open-decisions.md`](16-open-decisions.md).
