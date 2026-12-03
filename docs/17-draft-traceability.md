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
| goal.md L1 | design all compilers, checker, global cache DB, package manager | docs/03, 05, 07, 09, 19, 22 | compiler/checker/cache/package infrastructure implemented; remaining language gaps tracked below |
| goal.md L9–11 | stable module ABI across modules/repos/compatible compilers | docs/05, ADR-0003, ADR-0008 | stable boundary subset; cross-version stable linking, admission, `.smi` decoder/gate, consumer type checking, trait/effect method reconstruction, associated-type/GAT metadata and impl bindings implemented; Windows SEH unwind tables and PE cross-link conformance done; Windows executable runtime port not included |
| goal.md L14–16 | fine-grained incremental cache at file/function/interface/generic/action | docs/03, 06, 23, 24 | interface hash, ActionKey, canonical IR, persistent check cache, function-granular canonical value reuse, per-function dependency body-check skipping, project-wide module/function dependency cache, cross-package graph invalidation, IR-keyed codegen cache and eviction done; persistent package metadata cache/signing/vendoring done |
| goal.md L19–21 | global build coordinator deduplicates agents | docs/07, crates/saqima-build, saqima-db | done (queue/dedup) |
| goal.md L24–26 | reference-aware artifact storage | docs/07, crates/saqima-db | done (roots/reachability) |
| goal.md L29–31 | cost-aware GC | docs/07, ADR-0007 | implemented: reuse probability, network-fetch cost, rarity, soft/high/hard watermarks |
| goal.md L34 | 1000 agents, one shared build infrastructure | docs/07, 13, 14 | 100-agent concurrency/dedup/cache-hit/quota simulation implemented; 1000-agent multi-host design remains roadmap |

## B. Language requirements

| Draft | Requirement | Where | Status |
|---|---|---|---|
| L38 | strong static typing, no classes, structs + methods | docs/04, crates/saqima-ast/typeck | parser/typeck/methods done for subset |
| L40 | minimal syntax for tokenizer/parser performance | docs/04, crates/saqima-lexer/parser | done for 0.1 subset |
| L42 | lambda, effects, ownership, IO, async, threads, processes, coroutines | docs/04, 05, 10, 19 | effects, async state machines, process scopes and capture-by-value closures implemented; coroutines pending |
| L44 | static compilation, per-file incremental, global cache | docs/03, 06, 24 | static build, action cache, persistent check/codegen query DB, function-granular canonical value reuse, per-function dependency body-check skipping, project-wide module/function dependency cache, cross-package graph and quotas done; persistent package metadata cache/signing/vendoring done |
| L46 | LLVM optimization per file | docs/03, crates/saqima-codegen-llvm | LLVM IR + clang done for executable subset |
| L48 | global manager, checksum-indexed cache | docs/06, 07 | ActionKey + CAS done |
| L50 | fetch binary on hit, compile on miss | docs/02, 06, 08 | client/local-first done |
| L52 | delete stale cache when files disappear/update | docs/07, ADR-0002/0006 | changed: reachability + leases, not file mtime |

## C. Package manager / server requirements

| Draft | Requirement | Where | Status |
|---|---|---|---|
| L63 | unified package management, link instead of copy | docs/09, crates/saqima-package | manifest/lockfile/resolver, persistent cache and vendoring implemented |
| L65 | compile once, share binaries across agents | docs/06, 07 | ActionKey + single-flight done |
| L69–73 | caches are one-way and fill local storage | docs/07, ADR-0007 | addressed by roots/GC |
| L77 | server as tyrant, clients register | docs/07, 08, 15, crates/saqima-server | done |
| L79 | dependency refcount add/remove reporting | docs/07, ADR-0006 | changed: reconcile + leases |
| L81 | trash bin for source and binaries | docs/07, crates/saqima-db | done (trash/purge) |
| L83 | disable trash => delete unreferenced | docs/07 | implemented (`trash_enabled = false` purges immediately) |
| L85–89 | server prepares deps, default server-side fetch/compile | docs/06, 07, ADR-0009 | changed: local-first, server coordinates |
| L91 | module checksum = source files + filenames | docs/05, 06, ADR-0005 | changed: InterfaceHash + ImplHash + ActionKey |
| L93 | transitive deps cached, reference graph, GC | docs/06, 07, crates/saqima-db | done (artifact_deps + reachability) |
| L95–97 | per-client optimization level | docs/06, 16 | implemented: target/profile artifact variants, per-profile binaries/sources, and a manager `default_optimization` used when the client omits a profile; small profile set, bitcode cache later |
| L99–101 | source/binary packages with target metadata | docs/05, 07, 09, crates/saqima-abi | package metadata/signing/vendoring, durable publisher accounts/rotation/transparency, registry HTTP/blob transport and binary artifact vendoring done; manager-side target/optimization/compiler variants and package artifact availability/preparation done; vendor platform/profile filtering implemented |
| L103–105 | OS/arch/compiler defaults | docs/05, 09 | target defaults to the manager host triple, optimization to `default_optimization`, and compiler version to a concrete effective fingerprint (`default_compiler_version` or `saqc <version> (<host>)`); explicit mismatches are rejected |
| L107 | server download strategy | docs/07, 09 | implemented: `source_only`, `host_platform`, `all`, wired into package prepare |
| L109–111 | client delete reports | docs/07, 08 | done (DELETE client/roots, `saq client remove`) |
| L113–115 | server scans local repo for orphans | docs/07 | implemented: native/local-Docker module rescan removes deleted modules |
| L117–123 | pin/unpin, pin disabled behavior | docs/07, crates/saqima-db | implemented: pin roots, pin ownership cleanup, and pin-disable GC policy |
| L125–133 | native / local Docker / remote modes | docs/08 | implemented: capability negotiation (`same_host`, `outbound_only`, `sandbox`, `mounted_paths`), native scan, Docker host-mount scan, and an authenticated remote `/v1/inventory` endpoint that the manager queries and reconciles (modules, packages, removals, lease renewal); outbound-only clients remain lease-driven with an optional health probe |
| L131 | delete client data when unreachable | docs/07, ADR-0006 | changed: lease + grace, never nuke on one failure |
| L135 | database for clients/deps | docs/15, crates/saqima-db | done (SQLite) |
| L137 | request handling + one compile per module | docs/07, crates/saqima-build/db | changed: ActionKey single-flight |
| L139 | server server config file (implemented) | docs/07, 08, 15 | implemented (bind/db/cas/TTLs/quotas/maintenance/pins/trash/log) |
| L141–143 | actions, workers, local/remote execution | docs/07, 20 | action queue, worker registry, resource-aware claim/lease/heartbeat/complete, per-action `max_threads` admission/merge/DB/compiler-env propagation, sandboxed remote source build, blocked-action diagnostics, per-host quotas, opt-in live-pressure admission, priority ordering and true worker preemption done; durable/authenticated callback delivery done |
| L145 | web UI | docs/07, 11, 14 | implemented: dashboard with clients/artifacts/actions/workers/references/logs plus GC/reconcile/pin/unpin/delete-client/package add/remove, artifact fetch actions and runtime cache/log limits |
| L147 | logging system | docs/07, 12 | implemented: request/event tracing, rotating file logs and queryable in-memory `/v1/logs` |
| L149 | cache size and log size limits | docs/07, 12 | implemented: cost-aware GC, soft/high/hard cache watermarks, per-client byte/artifact quotas, rotating log size, and runtime cache/log limits via `GET/PUT /v1/config` plus the dashboard |
| L151 | monitoring and alerts | docs/07, 12 | implemented: `/metrics`, `/v1/monitor`, dashboard and alert-webhook warning/recovery notifications |
| L153 | client local fetch/compile/cache/offline | docs/08, crates/saqima-client | local cache, digest verification, server-down local fallback and offline lockfile/vendor builds implemented |
| L155–157 | pin cleanup when repo deleted | docs/07, crates/saqima-db | `release_client` done |

## D. Language specification parts

| Spec part | Requirement | Where | Status |
|---|---|---|---|
| P1 | stable module ABI | docs/05, ADR-0003 | boundary designed and versioned; cross-version stable link/run, `.smi` gate, consumer type checking and trait/effect reconstruction implemented; full matrix pending |
| P2 | explicit dependencies | docs/04 | parser done; resolver planned |
| P3 | parallel compilation | docs/03, 06, 24 | query DB, action cache, sandboxed remote worker execution, per-host quotas, opt-in live pressure and priority preemption done |
| P4 | immutable interfaces | docs/05, crates/saqima-interface | done |
| P5 | deterministic builds | docs/06, 13 | key design done; reproducibility suite planned |
| P6 | explicit effects | docs/04, 05 | syntax/ABI designed; checker planned |
| P7 | explicit ownership | docs/04 | syntax; checker planned |
| P8 | optimization freedom | docs/05 | internal/stable split done |
| P9 | artifact reuse | docs/06, 07 | CAS + refs done |
| P10 | agent-friendly APIs | docs/11 | server/client JSON API and JSON-RPC implemented; a packaged agent SDK and LSP completion-resolve extensions are explicitly deferred |
| Part II | lexical/syntax | crates/saqima-lexer/parser | done for 0.1 subset; enums cover unit, tuple and struct variants; nested payload patterns, or-patterns and guards (including async waits) are lowered; `Box<T>` enables recursive payloads; decimal/hex/binary/octal literals support 128-bit values; malformed float exponents are rejected |
| Part III | structs/enums/traits/generics | docs/04, 19, 22 | static/dynamic traits (`dyn A + B`, upcasting), generics, trait bounds, associated-type/GAT projections, `dyn Trait<Item = ...>` bindings, generic-impl dyn targets, bounded GAT trait objects, trait coherence/orphan rules and trait-impl specialization with specificity-based static/vtable dispatch done |
| Part IV | functions/closures | docs/04 | functions, first-class function pointers, generic and async function values (blocking task-state wrapper) and capture-by-value closures implemented; cross-ABI closures pending |
| Part V | ownership/lifetimes/unsafe | docs/04, 19 | NLL borrow/storage lifetimes implemented, including iterator/aggregate borrow views, explicit function/type lifetime parameters, use-site lifetime arguments, higher-ranked function-pointer/where binders and outlives bounds, path-sensitive sync drop flags, break/continue scope cleanup, Box drop glue and unsafe-block enforcement for unsafe/FFI/raw-pointer operations |
| Part VI | effects/handlers | docs/04, 05, 19, 22 | effect checking, propagation, masking, thread-local handler stack and stackful cross-function/module multi-shot done; aggregate answers, escaping continuations and a stable cross-version protocol pending |
| Part VII | async/threads/tasks/processes | docs/04, 05, 10, 19 | async state machines, work-stealing pool, global shutdown, path-sensitive task/param/local/result async drop, recursive field/generic destructor glue and effectful tasks with thread-local handlers implemented; structured scopes and Send checking implemented; process spawn/stdio/stderr/wait, argv/env/cwd vectors, task-aware structured process scopes, cancellation, exit/signal status, panic abort/unwind, local `catch` panic recovery (including async bodies/handlers with awaits and early-exit frame cleanup, async `Result` returns and nested enum payloads) and compile-time `Process` effects implemented |
| Part VIII | control flow/patterns/defer | docs/04, crates/saqima-parser | parser done; typeck planned |
| Part IX | modules/packages | docs/04, 09, 22 | project multi-module builds, generic structs/enums/methods and receivers, trait bounds, enum struct payloads, imported bodies, private helper closure, manifest, resolver and registry done |
| Part X | stable ABI | docs/05 | versioned descriptors, minor-range admission, cross-compiler fixtures, old-artifact link/run, async/effect/generic-dictionary contract matrix, `.smi` consumer trait/effect/associated-type typechecking, associated-type/GAT impl metadata, Windows target/platform ABI conformance, SEH unwind tables, PE cross-link conformance, Windows SEH unwind tables and PE cross-link conformance done; Windows executable runtime port not included |
| Part XI | compiler pipeline/LLVM | docs/03, 18, 23, crates/saqima-codegen-llvm | canonical IR v9, IR-native LLVM backend, DWARF/dSYM debug info, per-statement/per-await source mapping, LLDB/WinDbg pretty printers and persisted/distributed ThinLTO done; formal ABI pending |
| Part XII | global artifact system | docs/06, 07, 24 | CAS/reference graph, artifact variants, dependency reverse lookup, periodic reconcile/GC and persistent query DB done; project loading and server repository scans deduplicate symlinked sources |
| Part XIII | standard library | docs/10, crates/saqima-std | `std.collections` (i32 `I32Vec`/`I32Queue` plus generic `Vec<T>`, `Queue<T>` with front compaction, an `Iterator` trait with associated `Item` and map/filter pipelines, and first-class function pointers), `std.core` (`Option`/`Result` with `?` plus `into_error` conversion, `ok`/`err` and borrowing predicates), `std.math`, `std.io` and `std.time` implemented in Rust and compiled `.sqi`; generic containers planned |
| Part XIV | contracts/verification/security | docs/04, 19 | synchronous and async `requires`/`ensures` plus named, generic and tuple struct invariants parsed, type-checked and lowered to catchable runtime checks (including per-instantiation substitution, tuple construction/field access, cross-module functions/bodies and imported struct construction); formal verification pending |
| Part XV | FFI | docs/05, 18, 20 | `extern "C"`/`#[ffi(C)]` declarations and calls plus `#[ffi(C)] pub extern "C" fn` exported definitions with unmangled C wrappers, ABI-safe scalar/pointer/callback checking, C callback invocation/return, unsafe-gated signatures, explicit C export ownership/safety contracts with ABI/header metadata and `.smi` round-trip, variadic declarations/calls with default argument promotions, public variadic `.smi` round-trip, and generated C headers for exports/declarations, ABI-safe C header import, raw LLVM calls and linker resolution, the stable plugin ABI v1 (versioned descriptor, capability requirements, export table, init/shutdown, runtime load/validation), compiler-generated `#[plugin]` packaging, and C header preprocessing (includes/macros/conditionals/typedefs) done |
| Part XVI | toolchain | docs/08, 11, crates/saqima-cli, saqima-format, saqima-lint, saqima-test, saqima-doc, saqima-dbg | build/run/check/lsp/abi/package resolve plus `saqfmt`/`saqlint`/`saq test`/`saqdoc`/`saqdbg` |
| Part XVII | diagnostics/LSP/agent interface | docs/03, 11, crates/saqima-lsp | diagnostics, JSON-RPC, formatting, lint quick fixes, definition/completion/rename, hover/signature help, semantic tokens, workspace index/references and cooperative mid-request cancellation done; completion resolve pending |
| Part XVIII | runtime/platform | docs/10, crates/saqima-runtime | block_on plus generated-runtime executor, poll reactor/timer, panic strategy and allocator interface (system/tracking, fail-after, arena, hooks) done |
| Part XIX | versioning | docs/05, crates/saqima-common | constants done |
| Part XX | testing/conformance | docs/13 | 1055 workspace tests; conformance matrix and remaining gaps tracked in docs/13 and docs/20 |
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
- web UI before P4;
- TLS termination and mutual client authentication; v0 expects loopback/reverse-proxy TLS plus the optional worker bearer token;
- a packaged agent SDK; the JSON API and `saqima-client` library are the supported embedding surface;
- multi-package workspace resolution; v0 resolves one manifest/lockfile per repository.

Every deferred item has a phase or an open decision in
[`14-roadmap.md`](14-roadmap.md) and [`16-open-decisions.md`](16-open-decisions.md).
