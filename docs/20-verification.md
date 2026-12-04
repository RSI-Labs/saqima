# 20 — Verification Log

**Recorded:** 2026-11-30 (server/client audit pass); language delta added
2026-12-04<br>
**Host:** macOS 26.5, arm64<br>
**Toolchain:** rustc 1.94.0 (stable), cargo 1.94.0

This is a reproducible snapshot of the v0 workspace. It is not a substitute for
CI; it is the evidence that the current plan is grounded in working code.

### 2026-12-04 language-correctness delta

The full workspace suite passes after the language fixes described in
[`25-language-correctness-audit.md`](25-language-correctness-audit.md). Targeted
counts observed on this date:

```text
saqima-parser --lib:                 23 passed
saqima-format --lib:                 19 passed
saqima-typeck --lib:                225 passed
saqima-driver syntax_conformance:    17 passed
saqima-driver safety_conformance:    59 passed
```

The historical `1126` total below predates the 2026-12-04 regression additions;
use the current test output for an exact workspace-wide count.

Historical CLI transcripts below also predate the fail-closed
`package verify --trust` requirement; the current command is documented in
[`08-client-cli.md`](08-client-cli.md) and [`09-package-manager.md`](09-package-manager.md).

## 1. Full check

```bash
./scripts/check.sh
```

Result: **exit 0**.

The script runs:

- `cargo fmt --all -- --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace`
- `saq check examples/hello.sqi`
- `saq build examples/hello.sqi --optimization release`
- `saq package check examples/saqima.toml`
- `saq action-key examples/hello.sqi --optimization release`

## 2. Test totals (2026-11-30 historical snapshot)

```text
test result: ok ... (28 crates)
total tests: 1126
```

This total predates the 2026-12-04 language regression additions; the current
full workspace run passes.

Coverage includes:

- lexer tokens, comments, strings, lifetimes, operators;
- parser items, expressions, generics, patterns, loops, error spans;
- name resolution, type checking, effects, NLL liveness/move/storage and
  definite-initialization checks;
- structs, generic structs/enums, struct/nested generic enum payloads, arrays,
  `for`, inherent and generic methods, generic receivers, static trait dispatch,
  trait-bound solving/dispatch, multi-trait `&dyn A + B` dispatch and subset
  upcasting, associated-type projections, runtime effect handlers, async state
  machines/poll/suspension, generic inference and the `?` operator;
- project-level module loading, ordering, interface hashes, external symbols,
  imported methods/generic functions/generic methods, private-helper closure
  and cross-module linking;
- canonical IR v9 serialization/hashing with a structured, span-free
  `IrProgram`, per-function IR hashes and a persistent query database shared by
  the driver and language server;
- IR-native LLVM lowering: the backend consumes `CanonicalModule.program`,
  emits IR, links modules and runs executables;
- function-granular canonical value reuse with single-function invalidation;
- per-function dependency hashing that skips unchanged body checks, re-checks
  callers on signature changes, and relocates reused spans;
- project-wide module/function caches, export-surface hashing, cross-module
  invalidation and a function call graph used by the project action key;
- per-module project IR/object caches and cached-object linking;
- remote worker registration/lease, action claim/heartbeat/complete, source
  action execution and remote artifact fetch;
- C FFI declarations, ABI-safe type checking, raw symbol calls and linking;
- supertrait declarations, closure validation, subset upcasting and expanded
  vtables;
- trait-object associated-type bindings, binding compatibility checks and
  concrete GAT projections;
- canonical formatter with comment/doc-comment preservation and a rule-based
  linter with stable rule IDs;
- LSP formatting and lint quick-fix code actions backed by the same formatter
  and linter libraries;
- `#[test]` discovery, parallel build/run, filtering and hermetic result
  caching through `saq test`/`saqtest`;
- `saqdoc` public-interface extraction with doc comments, JSON/HTML output and
  content hashes;
- LSP definition, completion and rename backed by a document-local AST symbol
  index;
- cross-package dependency graph with interface/source invalidation and
  lockfile baseline comparison;
- generic impl dynamic-dispatch targets with per-instantiation vtable
  specialization;
- trait-impl specialization: a strictly more specific impl overrides a general
  one in static method lookup, dynamic vtables and cross-module imports;
- explicit ownership/safety contracts for C-exported definitions, carried into
  typed IR, canonical IR, ABI descriptors, `.smi` signatures and generated C
  headers;
- stable plugin ABI v1 with a versioned descriptor, capability requirements,
  named C exports, init/shutdown hooks and runtime load/validation;
- associated-type/GAT metadata in `.smi` (impl bindings, projections, `dyn`
  bindings) and Windows x64/ARM64 target platform conformance;
- compiler-generated `#[plugin]` descriptors, capability metadata and shared
  libraries loadable through the stable runtime loader;
- Windows-targeted `uwtable` emission with `.pdata`/`.xdata` SEH records and
  x86_64 PE cross-link validation;
- full header preprocessing: includes, include guards, macros, conditionals and
  typedef resolution;
- LSP hover types and signature help from checked typed HIR;
- stable LSP semantic tokens for the full document;
- bounded GAT trait objects with `Output<i32> = i32` bindings and supertrait
  upcasting;
- incremental project linking with executable reuse and cached unchanged-module
  relocatable bundles;
- DWARF debug info with local variables, macOS dSYM generation and LLDB
  breakpoint/stack/variable verification through `saqdbg`;
- optional ThinLTO bitcode objects, cached summaries and a ThinLTO-aware
  project link path;
- trait coherence, overlap detection and the module-scoped orphan rule;
- LSP workspace indexing, cross-file definition/references, workspace symbols
  and mid-request cooperative cancellation;
- user-defined async destructors for live parameters, locals and results,
  driven on cancel, completion and executor shutdown;
- resource-aware worker admission (capabilities/CPU/memory/sandbox) with
  blocked-action diagnostics;
- process-level worker sandboxing with isolated directories, environment
  allowlists, OS limits and retained failure logs;
- optional worker bearer-token authentication for the control plane;
- Ed25519 package signing, registry publish verification, publisher key
  pinning/revocation, registry blob transport, client package reference
  reporting, a persistent package metadata cache and verified offline vendor
  bundles;
- path-sensitive async drop with recursive field and generic destructor glue;
- versioned cross-compiler ABI admission and a real old-artifact/current-module
  stable-boundary link and run;
- method-bearing disjoint trait impls with impl-self-type method keys, static
  and dynamic dispatch, and unchanged overlap rejection;
- versioned `.smi` artifact decoding/gating and cross-version consumer
  typechecking of imported functions, structs and enums;
- async task spawn on a work-stealing pool, join/result propagation,
  cooperative cancellation, global shutdown, task async drop and thread-local
  effect handler isolation;
- stackful multi-shot continuations with immutable fiber snapshots, `resume`,
  function/module-crossing effect operations and captured locals;
- IR-keyed codegen memoization and LRU/byte-budget query eviction;
- typed HIR → LLVM IR → executable compilation and execution;
- interface extraction and interface hashing;
- ABI compatibility checks;
- ActionKey sensitivity and order independence;
- local action cache hits and misses;
- CAS roundtrip, dedup, wrong-hash rejection;
- SQLite clients, leases, roots, reachability, cost ordering, trash/purge,
  actions and workers;
- server register/heartbeat/artifact/root/GC/action/worker/dashboard/metrics
  endpoints;
- client local cache and protocol mock;
- package manifest/lockfile/semver, registry resolution and registry HTTP service;
- driver check/interface/codegen-unit/action-key;
- LSP diagnostics, framing, JSON-RPC dispatch, formatting and lint code actions;
- runtime `block_on` and capabilities.

## 3. Compiler smoke test

```text
$ saq check examples/hello.sqi
module: example.hello
source hash: 05d47ddeaa3896e3af0ec3c8b421b5b5811c3933799d63af5b1471f3bdff6844
interface hash: 96ade09585d781dc6ba8c4401c31b788e3ec60b6678a543c029de05734d7092c
diagnostics: none
```

## 4. End-to-end LLVM build

```text
$ saq build examples/hello.sqi --optimization release --run
module: example.hello
source hash: 05d47ddeaa3896e3af0ec3c8b421b5b5811c3933799d63af5b1471f3bdff6844
interface hash: 96ade09585d781dc6ba8c4401c31b788e3ec60b6678a543c029de05734d7092c
interface object: 96ade09585d781dc6ba8c4401c31b788e3ec60b6678a543c029de05734d7092c
action key: 49b637a4958d778b9925334a2e25d2c6fd08344556c09b44cea442e12938ca98
backend: llvm (clang)
cache: miss
ir hash: 18fd4aab3c34772f9dbfe20c6609397bbc55372077c424cd9e31ceb4f2ff30e6
output: examples/hello
exit code: 42
```

A second invocation with the same action key prints `cache: hit` and restores
the executable without invoking clang. The full identity chain is wired:
source hash → interface hash → action key → LLVM IR → executable → action cache.

## 4b. Multi-module project

```text
$ saq check examples/project
project: examples/project
modules: 2
  lib.math  09c7e38cde8d2ea11ef38b5099e72b44e9cd8974c5032cebe6bf55c4347e11c7  0 diagnostic(s)
  app.main  15d52b438544bff9efb577b25d08ef1d94a7126adb0556b9607cbcea0c4788a9  0 diagnostic(s)

$ saq build examples/project --optimization release --run
project cache: miss
project: examples/project
modules: 2
  lib.math  09c7e38c...
  app.main  15d52b43...
project key: <program-sensitive hash>
output: examples/project.out
exit code: 42
```

The dependency module exports generic structs/enums, a trait with a generic
bound, a struct-payload enum, a public `&mut self` method, a generic method on a
generic receiver, and generic functions; the main module imports them,
instantiates `Pair<i32>` / `Choice<i32>` / `Outcome` layouts, matches
struct-payload and generic enum variants, dispatches a trait-bound call to the
concrete impl, monomorphizes the generic bodies locally, and links to one
executable. See
[`22-project-compiler.md`](22-project-compiler.md).

## 4c. NLL borrow checking

NLL accepts a borrow that ends at its last use:

```text
$ saq check /tmp/nll_if_ok.sqi
diagnostics: none
```

and rejects an assignment while the borrow is still live:

```text
$ saq check /tmp/nll_if_bad.sqi
Error[SAQ1013]: cannot assign to `x` while it is borrowed
```

A borrow created inside a loop ends after the loop:

```text
$ saq check /tmp/nll_loop_ok.sqi
diagnostics: none
```

but an assignment inside the loop is rejected when the borrow is used after it:

```text
$ saq check /tmp/nll_loop.sqi
Error[SAQ1013]: cannot assign to `x` while it is borrowed
```

Returning a local reference is a lifetime error, while returning a parameter
reference is accepted:

```text
$ saq check /tmp/nll_return_held.sqi
Error[SAQ1020]: cannot return a reference to local `x`
```

Disjoint field borrows are accepted; overlapping ones conflict:

```text
$ saq check /tmp/nll_fields_ok.sqi
diagnostics: none
$ saq check /tmp/nll_fields_bad.sqi
Error[SAQ1013]: cannot immutably borrow `p.0` while it is mutably borrowed
```

`examples/borrows.sqi` exercises the accepted cases end to end:

```text
$ saq run examples/borrows.sqi
exit code: 42
```

## 4d. Dynamic trait dispatch

`examples/dyn.sqi` implements a trait for a struct, calls it through
`&dyn Shape`, and mutates through `&mut dyn Shape`:

```text
$ saq run examples/dyn.sqi
backend: llvm (clang)
ir hash: 4837ad61bfa192f904484df4e12953a4a181c0e02f1cdddbe15faadb99ddba41
output: examples/dyn
exit code: 42
```

The compiler emits a module-private vtable (`[N x ptr]`) with entries sorted by
method name, builds the `{ ptr, ptr }` fat pointer at the coercion site, and
lowers `value.method()` to an indirect call through vtable slot N. `&dyn`
cannot call a `&mut self` method; `&mut dyn` can. Non-object-safe traits
(generic method, by-value receiver, `Self` in params/return) report `SAQ1022`.

Cross-module dynamic dispatch is covered by `examples/project`: the exported
trait and an imported implementor are coerced in the app module, while the
dynamic call lives in the library module.

## 4e. Runtime effect handlers

`examples/effects.sqi` declares two effects, implements one handler struct per
effect, propagates both effects through `combined`, and installs both handlers:

```text
$ saq run examples/effects.sqi
backend: llvm (clang)
ir hash: 42728a5d64eccd08ae82cc53022dafe209694e271f9264072e32ae9d3a26a010
output: examples/effects
exit code: 42
```

The runtime uses a thread-local handler stack (`{ effect_id, context, vtable }`).
`handle` pushes/pops, effect operations look up the innermost matching effect on
the current thread, and vtable slots are sorted by operation name. Spawned task
threads start with an empty stack, so handlers are isolated per task. A program that
calls an effect without installing a handler traps:

```text
missing effect handler id <N>
exit status 101
```

This is covered by `missing_effect_handler_traps_at_runtime`.

Cross-module effects are covered by `examples/project`: the library declares
`Telemetry` and calls it from `trace`, while the app defines
`TelemetryHandler`, implements the effect and installs the handler.

## 4f. Async state machines

`examples/async_state.sqi` awaits two async steps; each step suspends once in
`yield_now`:

```text
$ saq run examples/async_state.sqi
backend: llvm (clang)
ir hash: 38704a9990743c9af7ecbe1c02c4d8073fef873d307f01b58cbab8b6ff3a3911
output: examples/async_state
exit code: 42
```

The generated IR contains `@saq_example_async_state_step_create`,
`_poll`, `_destroy`, `_result` and a `ret i32 0` suspension path. The
`emits_pollable_async_state_machine` test asserts this shape. A synchronous
caller runs the inline create/poll/result/destroy bridge; an async caller
propagates `Pending` and resumes the child on the next poll.

Cross-module async is covered by `examples/project`: the library exports
`pub async fn compute`, the app calls it from synchronous `main`, and the
project links the state machine.

## 4g. Canonical IR and query database

`saq ir examples/hello.sqi` prints the versioned canonical IR:

```text
saqima-ir v9
module example.hello
...
ir hash: 9fc3019cb54c2c0985274af68ef5531d23cdedd2fbda20940005aa5cbc2a0d00
```

The persistent query database memoizes checks across processes:

```text
$ saq check examples/hello.sqi --query-db /tmp/saq-query.db
canonical ir: v9 9fc3019c...
query cache: hits=0 misses=1 entries=3

$ saq check examples/hello.sqi --query-db /tmp/saq-query.db
canonical ir: v9 9fc3019c...
query cache: hits=1 misses=0 entries=3

$ saq check /tmp/changed.sqi --query-db /tmp/saq-query.db
query cache: hits=0 misses=1 entries=5
```

Codegen is keyed by canonical IR plus `CodegenOptions`, so a fresh CAS root
still reuses emitted IR:

```text
$ saq build examples/hello.sqi --root /tmp/root-a --query-db /tmp/q.db
codegen cache: miss (hits=0 misses=1)

$ saq build examples/hello.sqi --root /tmp/root-b --query-db /tmp/q.db
codegen cache: hit (hits=1 misses=0)

$ saq query stats --db /tmp/q.db
queries: entries=4 bytes=12610 hits=2
  check: entries=1 bytes=5972 hits=1
  codegen: entries=1 bytes=5186 hits=1
  function-body: entries=2 bytes=1452 hits=0

$ saq query evict --db /tmp/q.db --max-entries 2
evicted: 2
remaining: entries=2 bytes=11158

$ saq ir examples/hello.sqi --functions
add b2fcc8cf915014aa5ecbbb593c625d126a899b20479045495d19f564e9a20fc9
main 14fb5bdf0e6b9861a427278e2ab2cf0c16d471420051339d03f97698c225fb9c
```

Per-function dependency hashing skips type checking for unchanged bodies. A
length-changing edit in `changing` shifts every later span, yet `main` and
`stable` are reused:

```text
$ saq check /tmp/reuse.sqi --query-db /tmp/fn.db --functions
function cache: reused=0 invalidated=3 removed=0 bytes=709
function bodies: skipped=0 checked=3
  checked typecheck: changing, main, stable
  invalidated changing
  invalidated main
  invalidated stable

$ saq check /tmp/reuse.sqi --query-db /tmp/fn.db --functions
function cache: reused=3 invalidated=0 removed=0 bytes=0
function bodies: skipped=0 checked=0
  reused changing
  reused main
  reused stable

# edit only `changing`: a * 2 -> a * 200
$ saq check /tmp/reuse.sqi --query-db /tmp/fn.db --functions
function cache: reused=2 invalidated=1 removed=0 bytes=258
function bodies: skipped=2 checked=1
  skipped typecheck: main, stable
  checked typecheck: changing
  reused main
  reused stable
  invalidated changing

$ saq query stats --db /tmp/fn.db
queries: entries=11 bytes=14604 hits=10
  check: entries=2 bytes=11020 hits=1
  function: entries=4 bytes=967 hits=5
  function-body: entries=4 bytes=2297 hits=2
  function-index: entries=1 bytes=320 hits=2
```

A signature change invalidates the changed function and its callers, but not
unrelated functions:

```text
# base: i32 -> i64
$ saq check /tmp/deps.sqi --query-db /tmp/deps.db --functions
function cache: reused=1 invalidated=2 removed=0 bytes=507
function bodies: skipped=1 checked=2
  skipped typecheck: unrelated
  checked typecheck: base, caller

$ saq query stats --db /tmp/deps.db
queries: entries=12 bytes=14454 hits=4
  check: entries=2 bytes=10720 hits=0
  function: entries=5 bytes=1193 hits=1
  function-body: entries=4 bytes=2220 hits=2
  function-index: entries=1 bytes=321 hits=1
```

`Compiler::cached_function` retrieves and hash-verifies a reused canonical
value. `LanguageServer::diagnostics_incremental` returns both body and canonical
reuse reports. Dependency collection is per function; the outer `check` query is
still module-level (see [`24-query-database.md`](24-query-database.md)).

The driver tests additionally drop and reopen the database to prove
cross-process persistence, check that a whitespace-only edit still hits
codegen, verify option changes miss, and tamper with a row to prove corrupt
values are rejected and removed.

## 4h. IR-native LLVM backend

The backend's public IR-native entry takes the canonical module:

```rust
emit_llvm_ir_from_canonical(&output.ir.unwrap(), &options)
```

`saq build` uses this path for single-file builds; project builds project each
module to `CanonicalModule` and emit from `program`. The legacy
`emit_llvm_ir(TypedProgram)` wrapper projects to canonical IR first.

```text
$ saq ir examples/hello.sqi
saqima-ir v9
module example.hello
...
ir hash: 9fc3019cb54c2c0985274af68ef5531d23cdedd2fbda20940005aa5cbc2a0d00

$ saq build examples/hello.sqi --optimization release --query-db /tmp/q.db
canonical ir: v9 9fc3019c...
codegen cache: miss (hits=0 misses=1)
backend: llvm (clang)
```

IR-native tests cover:

- `canonical_ir_emits_and_runs` — build an executable only from
  `CanonicalModule`, run it, exit 42;
- `canonical_ir_roundtrips_through_json` — serialize/deserialize the structured
  program and lower the decoded module;
- `canonical_ir_rejects_error_nodes` — negative codegen fails closed;
- `links_two_canonical_modules` — link a canonical library and application module
  and run the result;
- `linking_without_an_external_declaration_fails` — negative link path;
- driver `codegen_uses_canonical_ir_without_typed_hir` — sets `typed = None`
  and still emits and runs from `CanonicalModule`.

`examples/project` builds both modules through the IR-native emitter and exits
42.

## 4i. Multi-trait objects, upcasting and associated types

`examples/dyn_multi.sqi` implements two traits for one struct, calls both
through `&dyn Left + Right`, and upcasts to `&dyn Left`:

```text
$ saq run examples/dyn_multi.sqi
ir hash: 0ba70dba9b3754274168c0e558bda228085c0e763f2c3834706cd0ade7a49c9d
output: examples/dyn_multi
exit code: 42
```

Vtables have a searchable header (`trait_count`, `(trait_id, method_base)`
pairs, then method pointers). Upcasting keeps the data and vtable pointers; a
call scans the header for its trait. Ambiguous methods report `SAQ1025`.

`examples/associated.sqi` declares `type Item`, binds it in an impl, and resolves
`Self::Item` / `T::Item` through generic monomorphization:

```text
$ saq run examples/associated.sqi
ir hash: 24d8729f3e0edbc2f1f4c25bc5933f6f3d12212389fa340356cd5c28c73917e5
output: examples/associated
exit code: 42
```

Tests also cover missing/unknown associated types (`SAQ1026`), a generic impl
`impl<T> Container for Wrapper<T>`, missing impls for one multi-trait bound
(`SAQ1018`), adding a trait during upcast (`SAQ1025`) and ambiguous methods.
Trait-object associated-type bindings and GATs are covered in section 4r.

## 4j. Spawned async tasks and threaded executor

`examples/tasks.sqi` spawns two async tasks, awaits both, and combines the
results:

```text
$ saq run examples/tasks.sqi
ir hash: e9c7f806efe1e5239daf7b702945506d993c6bf46ae6dcfaba7a985cf6b5b442
output: examples/tasks
exit code: 42
```

`spawn(work(args))` creates an opaque `Task<T>` handle and enqueues it on a
work-stealing pool. Workers keep local deques, steal from each other, and fall
back to a global queue for tasks spawned outside a worker. A pending poll
requeues the task. `await task` waits for completion, calls the generated result
function, and destroys the handle. `cancel(task)` sets the cooperative cancel
flag, waits for the task to stop, destroys the state and frees the handle.
`Task<T>` is not `Copy`; awaiting/cancelling consumes it, so a second use is a
borrow error (`SAQ1013`).

Tests cover:

- `checks_async_task_spawn_and_join`
- `allows_spawning_a_task_that_handles_its_effects`
- `compiles_effectful_spawned_task`
- `isolates_effect_handlers_per_task_thread`
- `compiles_spawned_tasks_with_threaded_executor`
- `cancels_a_spawned_task_safely`
- `rejects_spawning_a_sync_function`
- `rejects_cancelling_a_non_task`
- `rejects_spawning_a_task_with_unhandled_effects`
- `await_moves_a_task_handle`

The effect handler stack is LLVM `thread_local`. Each task thread starts with
an empty stack; handlers installed in the parent are not inherited. A task may
use effects if it installs its own `handle` scope. `examples/tasks_effects.sqi`
spawns two effectful tasks while the main thread has a different handler:

```text
$ saq run examples/tasks_effects.sqi
ir hash: 816148b23a8688141660aba611e5ac9964df18473b03aa5bb1e3e1901a8194d5
output: examples/tasks_effects
exit code: 6
```

The task handlers return 2 and 3, the main handler returns 1, and the sum is 6.
`spawn` still rejects a function with unhandled declared effects (`SAQ1027`) so
a task cannot accidentally depend on a parent thread's handler.

The executor supports global shutdown and task-level async drop, plus
user-defined async destructors for live parameters, locals and results (section 4ag).
Structured-concurrency scopes and `Send` checking are implemented and covered by the task/scope conformance tests.

## 4k. Stackful multi-shot continuations

`examples/multishot.sqi` uses one effect operation and a handler that resumes
the continuation twice:

```text
$ saq run examples/multishot.sqi
ir hash: b9ada11fbd158a062b4501b0ae7f3c5fc182ee54c1027a26d609668b0b8fa0da
output: examples/multishot
exit code: 30
```

The handle body `let x = choose(); x * 10` runs on a separate fiber stack.
`resume(1)` restores the snapshot at the operation and returns 10; `resume(2)`
restores the same snapshot and returns 20; the handler returns 30. The snapshot
is immutable, so the continuation is genuinely multi-shot.

The effect call site, not just the immediate handle body, performs the runtime
check. The same continuation therefore crosses function and module boundaries:

```text
$ saq run examples/project_multishot --optimization release
project: examples/project_multishot
modules: 2
  lib.choose  9057d238...
  app.main    c99aa627...
output: examples/project_multishot.out
exit code: 30
```

`lib.choose.helper` performs `Choose.choose()`; the handler and the handle body
are in `app.main`. `builds_and_runs_cross_module_multishot` covers the same
shape as a driver test.

Tests cover:

- `checks_multishot_effect_resume`
- `compiles_multishot_effect_continuation`
- `propagates_multishot_effect_through_a_function`
- `resumes_multishot_operation_with_arguments`
- `dispatches_nested_multishot_operations`
- `runs_two_multishot_handles_in_sequence`
- `multishot_snapshots_do_not_replay_prior_side_effects`
- `compiles_multishot_with_captured_locals`
- `compiles_multishot_with_scalar_result_types`
- `rejects_resume_outside_effect_handler` (`SAQ1028`)
- `rejects_unsupported_multishot_result_type`
- `rejects_multishot_operation_with_aggregate_parameter`
- `rejects_multishot_operation_with_too_many_parameters`
- `rejects_return_inside_multishot_body`
- `builds_and_runs_cross_module_multishot`

Operation parameters/results and the handle body use scalar value types;
aggregates and 128-bit integers are rejected, and an operation has at most four
parameters. Handle bodies may capture outer locals by reference; captured
mutations persist across resumptions because the snapshot restores only the
fiber's own stack. Body-local state and pre-yield side effects are not replayed.
Handle bodies cannot contain `return`/`await`. Nested multi-shot handles of a
different effect are not captured across the inner fiber. The runtime is
`crates/saqima-codegen-llvm/runtime/multishot.c`, compiled and linked by clang;
it is an internal runtime, not a stable cross-version continuation protocol.

## 4l. Project-wide incremental dependency graph

`Project::check_incremental` caches modules by source plus the exported surface
of direct dependencies, and caches function bodies by their recorded
dependencies. The project graph records every `module::function` node, a
source-span fingerprint and cross-module call edges.

Three modules (`lib`, `app`, `other`; `app` imports `lib`):

```text
$ saq check /tmp/proj-inc --query-db /tmp/proj-inc.db --functions
project reuse: modules reused=0 checked=3 functions reused=0 checked=4
  checked app::main
  checked lib::base
  checked lib::helper
  checked other::value
  graph app::main -> lib::base
  graph lib::base -> lib::helper
  graph lib::helper -> -
  graph other::value -> -

$ saq check /tmp/proj-inc --query-db /tmp/proj-inc.db --functions
project reuse: modules reused=3 checked=0 functions reused=4 checked=0

# edit only lib's private helper body: 1 -> 2
$ saq check /tmp/proj-inc --query-db /tmp/proj-inc.db --functions
project reuse: modules reused=2 checked=1 functions reused=3 checked=1
  reused app::main
  reused lib::base
  reused other::value
  checked lib::helper
```

Query database:

```text
$ saq query stats --db /tmp/proj-inc.db
queries: entries=9 bytes=9947 hits=6
  function-body: entries=5 bytes=1987 hits=1
  project-check: entries=4 bytes=7960 hits=5
```

A public signature change invalidates the importer module and only the
dependent bodies:

```text
# lib.base: i32 -> i64, app.caller still passes i32
project reuse: modules reused=0 checked=2 functions reused=2 checked=2
  reused app::main
  reused app::unrelated
  checked app::caller
  checked lib::base
Error[SAQ1004]: argument 1 of `base` expects `i64`, found `i32`
Error[SAQ1011]: function `caller` returns `i32`, but its body has type `i64`
```

A struct layout change cannot be hidden by a cached importer program:

```text
# lib.P changes from { x } to { y }; app still reads p.x
assert!(!check.is_ok());
assert!(check.reuse.modules_checked.contains("app"));
```

Project builds use the same check and a graph-sensitive action key:

```text
$ saq build /tmp/pa-proj --query-db /tmp/pa.db --output /tmp/pa-bin
project cache: miss
project key: <program-sensitive hash>
project reuse: modules reused=0 checked=2 functions reused=0 checked=2
$ /tmp/pa-bin; echo $?
1

# edit lib.base body 1 -> 2
$ saq build /tmp/pa-proj --query-db /tmp/pa.db --output /tmp/pa-bin
project cache: miss
project key: <program-sensitive hash>
project reuse: modules reused=1 checked=1 functions reused=1 checked=1
$ /tmp/pa-bin; echo $?
2
```

Tests cover:

- `incremental_project_check_reuses_unchanged_modules`
- `private_body_change_skips_importers_and_reuses_sibling_bodies`
- `imported_signature_change_rechecks_only_dependent_functions`
- `exported_layout_change_invalidates_stale_importer_program`
- `public_generic_body_change_rechecks_importer_module`
- `builds_and_runs_cross_module_multishot`

## 4m. Per-module project object cache

Project codegen stores per-module IR and relocatable objects under
`<root>/project-modules`. On an unchanged project both levels hit:

```text
$ saq build /tmp/pobj --optimization release --query-db /tmp/pobj.db \
      --root /tmp/pobj-root --output /tmp/pobj-bin
project cache: miss
module codegen: ir reused=0 emitted=3 objects reused=0 compiled=3
project link: mode=full reused=false changed=3 bundled=0 bundle_reused=false key=...
project reuse: modules reused=0 checked=3 functions reused=0 checked=4
output: /tmp/pobj-bin
$ /tmp/pobj-bin; echo $?
1

# clear the final executable action cache, keep project-modules/
$ rm -rf /tmp/pobj-root/project-build
$ saq build /tmp/pobj ...
project cache: miss
module codegen: ir reused=3 emitted=0 objects reused=3 compiled=0
project link: mode=reused reused=true changed=0 bundled=0 bundle_reused=false key=...
project reuse: modules reused=3 checked=0 functions reused=4 checked=0
```

A private helper body edit changes `lib`'s IR/object key. `app` and `other`
re-emit IR because the project body closure changed, but their emitted IR text
is identical, so their object keys hit:

```text
# lib.helper body 1 -> 2
project cache: miss
module codegen: ir reused=0 emitted=3 objects reused=2 compiled=1
project link: mode=incremental reused=false changed=1 bundled=2 bundle_reused=false
project reuse: modules reused=2 checked=1 functions reused=3 checked=1
output: /tmp/pobj-bin
$ /tmp/pobj-bin; echo $?
2

# edit lib.helper again: 2 -> 3
project link: mode=incremental reused=false changed=1 bundled=2 bundle_reused=true
$ /tmp/pobj-bin; echo $?
3
```

The first build links all objects. An unchanged project copies the cached
executable without invoking clang. A changed private module relinks only the
changed object plus a cached bundle of `app`/`other`; the next edit reuses that
bundle.

The cache directories contain the old and new artifacts:

```text
$ find /tmp/pobj-root/project-modules -type f | sort
.../ir/2acf2d6a....ll
.../ir/939aa9af....ll
.../ir/944135aa....ll
.../ir/9b806e12....ll
.../ir/9d7b1052....ll
.../ir/ee6ddd32....ll
.../obj/2a32d402....o
.../obj/45b13f99....o
.../obj/a374c7db....o
.../obj/e3dccdcc....o
```

A public struct layout change emits new IR for the importer and changes its
object key, so `app` and `lib` compile; a missing `obj/` directory is
recompiled while the IR cache still hits.

Tests cover:

- `project_object_cache_reuses_unchanged_modules`
- `private_body_change_reuses_importer_object`
- `exported_layout_change_compiles_importer_object`
- `missing_cached_objects_are_recompiled`
- `missing_cached_link_artifact_rebuilds_the_link`

A missing executable/link manifest rebuilds the link while objects stay reused:

```text
assert!(reuse.objects_compiled.is_empty());
assert!(!reuse.link_reused);
assert_eq!(reuse.link_mode, "full");
```

`scripts/check.sh` adds:

```text
==> project module object cache smoke test
module codegen: ir reused=0 emitted=2 objects reused=0 compiled=2
project link: mode=full reused=false changed=2 bundled=0 ...
module codegen: ir reused=2 emitted=0 objects reused=2 compiled=0
project link: mode=reused reused=true changed=0 bundled=0 ...
OK
```

## 4n. Remote worker execution

The global manager now has a leased remote execution loop:

```text
POST /v1/workers                  register worker, receive worker lease
POST /v1/actions                  queue action + opaque ActionSpec payload
POST /v1/workers/{id}/claim       atomically claim oldest queued action
POST /v1/actions/{key}/heartbeat  extend action + worker leases
PUT  /v1/artifacts/{hash}?...     worker publishes the result
POST /v1/actions/{key}/complete   worker id + artifact proof; marks done/failed
POST /v1/reconcile                requeue expired running actions
```

`ActionSpec` carries module, source text, optimization, target and compiler
fingerprint. A worker validates the fingerprint/target, compiles the source,
publishes the binary under the action key, and only then completes. Completion
without a published artifact, from the wrong worker, or after lease expiry is
rejected.

End-to-end CLI run:

```text
$ saq server --bind 127.0.0.1:17993 --db /tmp/remote2-srv/manager.db \
      --cas /tmp/remote2-srv/cas &
$ saq worker --server http://127.0.0.1:17993 --kind remote \
      --endpoint http://127.0.0.1:17994 --capability arm64 &
$ saq build examples/hello.sqi --optimization release \
      --server http://127.0.0.1:17993 --remote \
      --root /tmp/remote2-root --output /tmp/remote2-hello
server: http://127.0.0.1:17993
server cache: miss
remote action: queued (49b637a4...)
remote action: completed (be3dd91d...)
backend: llvm (clang, remote worker)
output: /tmp/remote2-hello
$ /tmp/remote2-hello; echo $?
42
```

Worker log:

```text
worker: adecc1d2-...
worker claim: 49b637a4... (attempt 1)
worker complete: 49b637a4... (be3dd91d...) state=done
```

Action record after completion:

```json
{"action_key":"49b637a4...","state":"done","worker_id":"adecc1d2-...","attempts":1,"error":null}
```

A worker that dies mid-action leaves a lease. `reconcile` (and the next claim)
returns expired rows to `queued`, so another worker can claim them. Tests also
cover the negative path where completion is attempted before the artifact is
published:

```text
POST /v1/actions/{key}/complete -> 409 artifact_missing
action state remains "running"
```

Tests:

- DB: `actions_are_claimed_leased_and_completed`,
  `expired_action_lease_is_requeued`, `claim_requires_a_live_worker_lease`,
  `wrong_worker_cannot_heartbeat_or_complete_an_action`
- server: `workers_claim_lease_and_complete_actions_end_to_end`,
  `completing_without_a_published_artifact_is_rejected`,
  `reconcile_requeues_expired_action_leases`
- server/client HTTP integration: `client_and_worker_complete_an_action_over_http`,
  `completion_without_an_artifact_is_rejected_over_http`
- CLI end-to-end: `remote_worker_builds_a_source_end_to_end`,
  `remote_spec_rejects_a_different_compiler_fingerprint`,
  `remote_spec_rejects_invalid_source`,
  `remote_requirements_validate_and_describe_admission`
- scheduler admission: `claims_only_actions_whose_requirements_match`,
  `admission_skips_blocked_older_actions_and_claims_the_next_match`,
  `rejected_action_stays_queued_for_a_later_capable_worker`
- worker sandbox: `creates_a_unique_isolated_tree_per_action`,
  `command_uses_an_environment_allowlist_and_the_sandbox_cwd`,
  `applies_cpu_limit_and_runs_in_the_sandbox`

Not implemented yet: priority preemption and inbound callbacks/push
notifications. Worker authentication, per-host quotas and opt-in live
load/memory-pressure admission are implemented.

## 4o. Work-stealing executor, shutdown and async drop

The task runtime moved from one pthread per task to
`crates/saqima-codegen-llvm/runtime/tasks.c`:

- per-worker local deques with work stealing;
- a global queue for tasks spawned outside a worker;
- condition-variable join/result propagation;
- pending tasks requeue after each poll;
- cooperative cancellation;
- `saq_executor_shutdown` cancels live tasks, joins workers and runs remaining
  state destructors.

Runtime observability builtins used by the tests:

```text
executor_workers()   -> i32
executor_pending()   -> i32
executor_dropped()   -> i32
executor_shutdown()  -> i32
```

Evidence from `cargo test -p saqima-codegen-llvm`:

```text
$ cargo test -p saqima-codegen-llvm --quiet work_stealing
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-codegen-llvm --quiet cancel_runs_task_async_drop
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-codegen-llvm --quiet executor_shutdown
running 3 tests
...
test result: ok. 3 passed

$ cargo test -p saqima-codegen-llvm --quiet spawn_after_executor
running 1 test
.
test result: ok. 1 passed
```

Test programs and expected results:

| Program | Expected |
|---|---|
| `executor_workers()` | at least 2 workers |
| four spawned `await yield_now()` tasks | sum 14, pending 0, dropped 4 |
| `cancel(spawn(work()))` then `executor_dropped()` | 1 |
| `spawn(work())` then `executor_shutdown()` | 1 dropped state |
| spawn after explicit shutdown | process exit 108 |
| shutdown called inside a worker task | process exit 109 |

`examples/tasks.sqi` and `examples/tasks_effects.sqi` still pass through the
pool:

```text
$ saq run examples/tasks.sqi
exit code: 42

$ saq run examples/tasks_effects.sqi
exit code: 6
```

## 4p. C FFI declarations and calls

A C function is declared in Saqima and called through the raw symbol:

```rust
module demo.ffi;

#[ffi(C)]
extern "C" fn abs(value: i32) -> i32;

fn main() -> i32 {
    abs(-42)
}
```

Build and run:

```text
$ saq build examples/ffi.sqi --optimization release \
      --root /tmp/ffi-root --output /tmp/ffi-bin --emit-ir
canonical ir: v9 cec16658...
ir hash: cdaae212...
output: /tmp/ffi-bin

$ /tmp/ffi-bin; echo $?
42
```

Generated LLVM IR contains the C declaration and an unmangled call:

```llvm
declare i32 @abs(i32)
...
%t1 = call i32 @abs(i32 %t0)
```

The same declaration works inside a project module. The project test
`builds_and_runs_cross_module_c_ffi` puts `abs` and `distance` in `lib.ffi`,
imports them from `app.main`, links and exits 42.

Negative type checks (`SAQ1029`) cover:

- `bool` parameter;
- struct return;
- `String`/aggregate/array/128-bit types;
- generic, async or effectful C declarations;
- C ABI definitions with a Saqima body;
- an ABI other than `"C"`.

Parser coverage: `parses_extern_c_declarations`. `scripts/check.sh` adds a C FFI
build smoke test using `examples/ffi.sqi`.

Not implemented yet: C header parsing, variadics, callbacks/function pointers,
custom link libraries, C-exported Saqima definitions and ownership contracts.

## 4q. Supertrait upcasting

Traits may declare supertraits:

```rust
trait Base { fn base(&self) -> i32; }
trait Derived: Base { fn derived(&self) -> i32; }
```

The checker computes a transitive closure:

```text
trait_supertraits:
  Base    -> { Base }
  Derived -> { Base, Derived }
```

Rules:

- `impl Derived for T` requires an impl of every supertrait (`SAQ1030`);
- unknown supertraits report `SAQ1019`;
- supertrait cycles report `SAQ1030`;
- `&dyn Derived` can upcast to `&dyn Base`;
- unrelated upcasts and downcasts (`&dyn Base -> &dyn Derived`) report
  `SAQ1025`;
- method lookup on a trait object searches the expanded closure, including
  supertrait methods.

Vtables are built with the full closure. A concrete `Value` coerced to
`&dyn Derived` gets a header containing both `Derived` and `Base`, so the
zero-cost upcast to `&dyn Base` can still resolve `base()`.

Codegen test program:

```rust
trait Base { fn base(&self) -> i32; }
trait Derived: Base { fn derived(&self) -> i32; }
struct Value { a: i32, b: i32 }
impl Base for Value { fn base(&self) -> i32 { self.a } }
impl Derived for Value { fn derived(&self) -> i32 { self.b } }

fn read(value: &dyn Derived) -> i32 {
    let base: &dyn Base = value;
    base.base() + value.derived()
}

fn main() -> i32 {
    let value = Value { a: 40, b: 2 };
    read(&value)
}
```

Result: exit 42.

`builds_and_runs_cross_module_supertrait_upcast` proves the same across a
project: `lib.traits` declares both traits, `app.main` implements them and
upcasts, and the linked executable exits 42.

Tests:

- `checks_supertrait_upcast_and_methods`
- `rejects_missing_supertrait_impl`
- `rejects_upcast_to_unrelated_trait`
- `rejects_downcast_from_supertrait`
- `rejects_unknown_supertrait`
- `rejects_supertrait_cycle`
- `compiles_supertrait_upcast`
- `builds_and_runs_cross_module_supertrait_upcast`

## 4r. Trait-object associated bindings and GATs

### `dyn Trait<Item = ...>`

A trait object can bind an associated type:

```rust
trait Container {
    type Item;
    fn get(&self) -> Self::Item;
}

struct IntBox { value: i32 }
impl Container for IntBox {
    type Item = i32;
    fn get(&self) -> Self::Item { self.value }
}

fn read(value: &dyn Container<Item = i32>) -> i32 {
    value.get()
}
```

The dynamic call substitutes `Self::Item` with the object's binding, so `read`
returns `i32`; codegen emits the same vtable and indirect call as an unbound
trait object.

Evidence:

```text
$ cargo test -p saqima-typeck --quiet dyn_associated
running 6 tests
......
test result: ok. 6 passed

$ cargo test -p saqima-codegen-llvm --quiet dyn_associated
running 3 tests
...
test result: ok. 3 passed
```

The codegen test `compiles_dyn_associated_type_binding` exits 42.
`builds_and_runs_cross_module_dyn_associated_binding` declares the trait in
`lib.assoc`, implements it in `app.main`, coerces and links; the executable
exits 42.

Negative cases:

| Program | Diagnostic |
|---|---|
| `&dyn Container` with an unbound associated type | `SAQ1026` |
| `&dyn Container<Missing = i32>` | `SAQ1026` |
| impl binds `Item = i32`, object asks `Item = i64` | `SAQ1025` |
| `dyn` with a GAT (`type Item<T>;`) | `SAQ1022` |
| supertrait upcast changes `Out = i32` to `Out = i64` | `SAQ1025` |

Additional tests:

- `checks_dyn_associated_type_binding`
- `checks_dyn_associated_type_binding_in_method_parameters`
- `rejects_missing_dyn_associated_type_binding`
- `rejects_unknown_dyn_associated_type_binding`
- `rejects_mismatched_dyn_associated_type_binding`
- `rejects_generic_associated_type_in_dyn`
- `checks_generic_associated_type_projection`
- `rejects_generic_associated_type_projection_arity`
- `rejects_generic_associated_type_impl_parameter_mismatch`
- `rejects_missing_generic_associated_type_in_impl`
- `checks_supertrait_dyn_associated_type_upcast`
- `rejects_dyn_upcast_associated_type_mismatch`
- `compiles_dyn_associated_type_binding`
- `compiles_dyn_associated_type_binding_arguments`
- `compiles_generic_associated_type_projection`
- `compiles_supertrait_dyn_associated_upcast`
- `builds_and_runs_cross_module_dyn_associated_binding`
- `builds_and_runs_cross_module_generic_associated_type`
- `parses_dyn_associated_bindings_and_generic_associated_types`

### Generic associated types

A GAT is declared with type parameters and bound in an impl template:

```rust
trait Factory {
    type Output<T>;
    fn id(&self) -> i32;
}

struct IntFactory {}
impl Factory for IntFactory {
    type Output<T> = T;
    fn id(&self) -> i32 { 1 }
}

fn make() -> IntFactory::Output<i32> { 42 }
```

`IntFactory::Output<i32>` and `Self::Output<i32>` resolve through the impl
template. A wrong argument count reports `SAQ1004`; mismatched impl parameter
names report `SAQ1026`; a missing GAT binding reports `SAQ1026`.

Evidence:

```text
$ cargo test -p saqima-typeck --quiet generic_associated
running 6 tests
......
test result: ok. 6 passed

$ cargo test -p saqima-codegen-llvm --quiet generic_associated
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-driver --quiet cross_module_generic_associated
running 1 test
.
test result: ok. 1 passed
```

`compiles_generic_associated_type_projection` exits 42;
`builds_and_runs_cross_module_generic_associated_type` declares the GAT trait in
`lib.gat`, implements it in `app.main`, links and exits 42.

### Supertrait binding upcast

```rust
trait Base { type Out; fn base(&self) -> Self::Out; }
trait Derived: Base { fn derived(&self) -> i32; }

fn read(value: &dyn Derived<Out = i32>) -> i32 {
    let base: &dyn Base<Out = i32> = value;
    base.base() + value.derived()
}
```

The derived object binds the supertrait association (`Out`), the concrete impl
provides it, and the upcast checks binding compatibility. The codegen test
`compiles_supertrait_dyn_associated_upcast` exits 42.

### Parser and runtime metadata

`parses_dyn_associated_bindings_and_generic_associated_types` covers
`dyn Container<Item = i32>`, `type Item;`, `type Output<T>;` and
`type Output<T> = T;`.

New IR/query metadata:

```text
CANONICAL_IR_VERSION = 9   (DynBinding / GAT trait objects)
QUERY_SCHEMA_VERSION = 15
```

Vtables do not carry binding dictionaries: bindings are erased after type
checking, so method pointers and the fat-pointer layout are unchanged.

## 4s. Formatter and linter

### Canonical formatting

`saqima-format` parses the compiler grammar and prints a canonical AST with
four-space indentation. It preserves line, block and doc comments (trailing
line comments stay attached to their statement; statements containing comments
inside an expression are emitted verbatim so the comment cannot move), and it
never reorders declarations, fields, variants or match arms.

```text
$ saq fmt examples/features.sqi | head -8
module example.features;

struct Counter {
    value: i32,
}

impl Counter {
    fn add(&mut self, delta: i32) -> i32 {
```

`--check` is the CI mode:

```text
$ saq fmt --check examples/features.sqi
would reformat: examples/features.sqi
Error: format check failed
exit=1

$ cp examples/features.sqi /tmp/features.fmt.sqi
$ saq fmt --write /tmp/features.fmt.sqi
formatted: /tmp/features.fmt.sqi
$ saq fmt --check /tmp/features.fmt.sqi
formatted: /tmp/features.fmt.sqi
exit=0
```

The formatter test suite formats every file in `examples/`, reparses it and
checks that its canonical IR hash is unchanged:

```text
$ cargo test -p saqima-format --quiet
running 14 tests
..............
test result: ok. 14 passed

$ cargo test -p saqima-lint --quiet
running 8 tests
........
test result: ok. 8 passed
```

This includes `all_examples_keep_their_canonical_ir_hash` (17 example files),
`formats_a_compact_module`, `formatting_is_idempotent`,
`preserves_line_and_doc_comments`, `preserves_dyn_bindings_and_gats` and
`rejects_invalid_source`.

Comments and documentation comments are preserved:

```text
$ saq fmt /tmp/comments.sqi
// file header
module demo;

/// A point.
pub struct Point {
 // x field
 pub x: i32,
}

fn main() -> i32 {
 // make a point
 let point = Point { x: 42 };
 point.x
}
```

Formatting this file twice produces byte-identical output, and its IR hash is
unchanged.

### Linter rules

`saqima-lint` reports stable rule IDs on the AST:

```text
$ saq lint /tmp/lint.sqi
/tmp/lint.sqi:3:14: Warning[unused-import]: imported item `Unused` is never used
/tmp/lint.sqi:5:5: Warning[missing-docs]: public item `PublicThing` is missing a documentation comment
/tmp/lint.sqi:10:6: Warning[unused-variable]: variable `unused` is never used
/tmp/lint.sqi:12:2: Warning[unreachable-code]: unreachable statement
4 warning(s), 0 error(s)
```

`--deny` fails on warnings, and `--allow` suppresses a rule:

```text
$ saq lint --deny /tmp/lint.sqi
... 4 warning(s), 0 error(s)
Error: lint failed
exit=1

$ saq lint --deny --allow missing-docs --allow unused-import \
      --allow unreachable-code /tmp/lint.sqi
/tmp/lint.sqi:10:6: Warning[unused-variable]: variable `unused` is never used
1 warning(s), 0 error(s)
Error: lint failed
exit=1
```

`--json` emits machine-readable diagnostics with file/line/column ranges and an
optional fix. `missing-docs` carries an insertion fix such as:

```json
"fix": {
  "replacement": "/// Documents `PublicThing`.\n",
  "span": { "start": 27, "end": 27 }
}
```

The lint rules are:

- `unused-variable`;
- `unused-import` (explicit items and aliases);
- `missing-docs` (module-level public items);
- `unreachable-code`;
- `parse-error` (severity error, no rules run).

Tests:

- `formats_a_compact_module`
- `formatting_is_idempotent`
- `preserves_line_and_doc_comments`
- `preserves_dyn_bindings_and_gats`
- `rejects_invalid_source`
- `all_examples_keep_their_canonical_ir_hash`
- `reports_unused_variables_and_reachable_use`
- `reports_unused_explicit_imports`
- `reports_missing_public_docs_with_a_fix`
- `accepts_documented_public_items`
- `reports_unreachable_statements`
- `allow_disables_a_rule`
- `parse_errors_are_errors`
- `line_columns_are_one_based`
- `fmt_cli_checks_and_rewrites`
- `lint_cli_denies_warnings_and_honors_allow`
- `skips_doc_comments_as_trivia` (parser)

`scripts/check.sh` adds:

```text
==> formatter and linter smoke test
formatted: /tmp/saqima-check-formatted.sqi
0 warning(s), 0 error(s)
formatted: /tmp/saqima-check-formatted.sqi
0 warning(s), 0 error(s)
```

### Limitations

- the formatter is AST based, not a lossless CST; it preserves comment text but
  not blank-line counts or exact comment indentation. Comments trailing a
  statement/item stay on that source line, and statements/items containing
  comments inside an expression are preserved verbatim rather than reformatted;
- the linter's unused-variable analysis treats writes as uses and does not yet
  model match-pattern bindings;
- `unused-import` only checks explicit item imports and aliases; bare module
  imports are resolved by module path;
- lint configuration is per invocation; project config files and a standalone
  autofix mode are not implemented, while the LSP exposes the available
  machine-applicable fixes as code actions.

## 4t. LSP formatting and lint code actions

`initialize` now advertises:

```json
"documentFormattingProvider": true,
"codeActionProvider": true
```

`didOpen` / `didChange` / `didClose` maintain an in-memory document snapshot.
The formatting request runs the same `saqima_format::format_source` as `saqfmt`
and returns one full-document edit:

```json
{
  "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 5, "character": 0 } },
  "newText": "module demo;\n\nstruct Point {\n pub x: i32,\n}\n"
}
```

An already canonical document returns `[]`; an unknown document or parse error
returns `null`.

`textDocument/codeAction` recomputes `saqlint` diagnostics from the snapshot and
returns `quickfix` actions for machine-applicable fixes:

```json
{
  "title": "Fix missing-docs: public item `Point` is missing a documentation comment",
  "kind": "quickfix",
  "isPreferred": true,
  "diagnostics": [{ "code": "missing-docs", "source": "saqlint", "severity": 2 }],
  "edit": { "changes": { "file:///demo.sqi": [{ "range": ..., "newText": "/// Documents `Point`.\n" }] } }
}
```

Publish diagnostics now merge compiler diagnostics with linter warnings
(`source: "saqlint"`). Linter parse errors are suppressed because the compiler
already reports the syntax error.

Evidence:

```text
$ cargo test -p saqima-lsp --quiet
running 12 tests
............
test result: ok. 12 passed
```

New coverage:

- `formatting_returns_a_full_document_edit`
- `formatting_returns_none_for_invalid_or_unknown_documents`
- `code_actions_include_machine_applicable_lint_fixes`
- `code_actions_are_empty_for_clean_or_unknown_documents`
- `json_rpc_formats_and_offers_code_actions` (initialize capabilities, didOpen,
  formatting, codeAction, didChange, didClose, null-after-close)

The JSON-RPC test drives real `Content-Length` framed messages through
`run_loop`, checks the formatted `newText`, finds a `missing-docs` action,
verifies the changed document is formatted on the next request, observes a
`missing-docs` publishDiagnostics notification, and confirms formatting after
`didClose` returns `null`.

`scripts/check.sh` adds an LSP capability smoke test: it sends `initialize` and
`exit` over framed stdio and verifies `documentFormattingProvider`,
`codeActionProvider`, `completionProvider`, `renameProvider`,
`signatureHelpProvider` and `semanticTokensProvider` are advertised.

Limitations:

- formatting is whole-document; incremental/range formatting is not implemented;
- code actions only expose linter fixes, not compiler quick fixes;
- completion, navigation, rename and semantic tokens are implemented in the
  sections below; cancellation is mid-request cooperative.

## 4u. Test runner

`saq test` discovers zero-argument `#[test]` functions and compiles each one as
the generated C `main` entry point:

```rust
module example.tests;

#[test]
fn arithmetic() {
    assert_eq_i32(2 + 2, 4);
}

#[test]
fn returns_zero() -> i32 {
    0
}
```

```text
$ saq test examples/tests.sqi --cache-root /tmp/saqima-test-cache
test example.tests::arithmetic ... ok
test example.tests::returns_zero ... ok
test result: ok. 2 passed; 0 failed; 0 cached
exit=0
```

Tests are built and run on a worker pool. `--filter`, `--list`, `--jobs` and
`--json` are supported:

```text
$ saq test examples/tests.sqi --list
example.tests::arithmetic: test
example.tests::returns_zero: test

$ saq test examples/tests.sqi --filter returns \
      --cache-root /tmp/saqima-test-cache
test example.tests::returns_zero ... ok (cached)
test result: ok. 1 passed; 0 failed; 1 cached
```

Hermetic tests are synchronous with no effects. Their pass/fail result is stored
in an `ActionCache` keyed by source hash, module, test name, compiler
fingerprint and optimization. A second run reuses it:

```text
$ saq test examples/tests.sqi --cache-root /tmp/saqima-test-cache
test example.tests::arithmetic ... ok (cached)
test example.tests::returns_zero ... ok (cached)
test result: ok. 2 passed; 0 failed; 2 cached
```

Async and effectful tests always execute and never cache. A failing test exits
non-zero:

```text
$ saq test /tmp/fail-test.sqi
test demo.fail::fails ... FAILED
test result: FAILED. 0 passed; 1 failed; 0 cached
Error: test run failed
exit=1
```

The standalone binary exposes the same core:

```text
$ saqtest examples/tests.sqi --filter arithmetic --json
```

`saq test` handles a file or a directory of `.sqi` files. Each file is checked
and tested independently; project imports are not yet resolved as one project.

Evidence:

```text
$ cargo test -p saqima-test --quiet
running 8 tests
........
test result: ok. 8 passed
```

New coverage:

- `discovers_only_test_functions`
- `runs_tests_and_caches_hermetic_results`
- `reports_failing_tests`
- `filter_selects_tests`
- `rejects_invalid_test_signatures`
- `rejects_unsupported_return_types`
- `async_tests_run_but_are_not_cached`
- `check_errors_abort_before_running`
- `test_cli_runs_caches_and_reports_failures`
- `test_cli_lists_and_filters`

`scripts/check.sh` adds:

```text
==> test runner smoke test
test result: ok. 2 passed; 0 failed; 0 cached
test result: ok. 2 passed; 0 failed; 2 cached
```

## 4v. Documentation generator

`saq doc` extracts module/item/member docs and the public interface without
codegen:

```text
$ saq doc examples/doc.sqi --hash
example.doc 5b77a4813af3d2e7f35b00c112522824ab0af5dde1194a08c73a32cb24e859f3
```

The JSON model contains module docs, imports, interface hash, public items and
their members:

```json
{
  "format_version": 1,
  "module": "example.doc",
  "module_docs": "Example module used by the `saqdoc` smoke test.",
  "interface_hash": "742d80f4...",
  "items": [
    {
      "kind": "struct",
      "name": "Point",
      "signature": "struct Point",
      "docs": "A point in two dimensions.",
      "members": [
        { "kind": "field", "name": "x", "signature": "pub x: i32", "public": true,
          "docs": "Horizontal coordinate." }
      ]
    }
  ]
}
```

HTML output is self-contained and escapes docs:

```text
$ saq doc examples/doc.sqi --html --output /tmp/saqima-doc.html
docs: /tmp/saqima-doc.html
docs hash: 5b77a481...

$ saqdoc examples/doc.sqi --output /tmp/saqima-doc.json
docs: /tmp/saqima-doc.json
docs hash: 5b77a481...
```

Private items are excluded; public fields, enum variants, trait associated
types/methods, effect operations, public impl methods and `///` docs are
included. Doc comments are extracted from the lexer; the parser treats them as
trivia, so codegen/interface hashes are unaffected.

Evidence:

```text
$ cargo test -p saqima-doc --quiet
running 7 tests
.......
test result: ok. 7 passed
```

Tests:

- `extracts_module_and_item_docs`
- `excludes_private_items`
- `emits_json_and_html`
- `escapes_html_in_docs`
- `parses_public_members_and_signatures`
- `content_hash_changes_when_docs_change`
- `rejects_invalid_source`
- `doc_cli_writes_json_and_html`
- `doc_cli_rejects_invalid_source`

`scripts/check.sh` adds:

```text
==> documentation generator smoke test
docs: /tmp/saqima-check-docs.json
docs hash: 5b77a481...
docs: /tmp/saqima-check-docs.html
docs hash: 5b77a481...
docs: /tmp/saqima-check-saqdoc.json
docs hash: 5b77a481...
```

Limitations: no Markdown output, cross-item links/name-resolved references, doc
examples/tests, package aggregation or publishing yet. Documentation format
version is 1; the hash is BLAKE3 over canonical JSON (public interface + docs).

## 4w. LSP definition, completion and rename

`initialize` advertises:

```json
"definitionProvider": true,
"completionProvider": { "triggerCharacters": [".", ":"] },
"renameProvider": { "prepareProvider": true }
```

The symbol index is built from the parsed AST and covers top-level items, struct
fields, enum variants, trait/effect members, impl methods, parameters and
locals. It is rebuilt from the current document snapshot; no disk read is
needed.

Completion returns definitions, keywords and builtins filtered by the identifier
prefix:

```text
$ # cursor after `ad` in `add(value, 2)`
completion: add, assert, ...
```

Incomplete source still returns keyword/builtin completions; the AST items are
added when parsing succeeds.

Definition returns a `Location` for the declaration under the cursor:

```json
{ "uri": "file:///symbols.sqi", "range": { "start": { "line": 2, "character": 3 } } }
```

Rename validates the new identifier (`let`, `1bad`, etc. are rejected) and
returns a `WorkspaceEdit`:

```json
{
  "changes": {
    "file:///symbols.sqi": [
      { "range": ..., "newText": "sum" },
      { "range": ..., "newText": "sum" }
    ]
  }
}
```

Locals rename only within their enclosing function; module-level declarations
rename every matching identifier token in the document. `prepareRename` returns
the identifier range and placeholder.

Tests:

```text
$ cargo test -p saqima-lsp --quiet
running 18 tests
..................
test result: ok. 18 passed
```

New coverage:

- `completion_lists_symbols_locals_and_keywords`
- `definition_resolves_functions_and_locals`
- `definition_and_rename_return_null_for_unknown_symbols`
- `rename_rewrites_declaration_and_uses`
- `rename_rejects_invalid_identifiers_and_prepares_ranges`
- `json_rpc_completion_definition_rename`

The JSON-RPC test sends real framed `initialize`, `didOpen`, completion,
definition, prepareRename and rename requests, then checks the returned
capabilities, completion items, definition range and rename edits.

Limitations:

- document-local only: no cross-file/project definition, imports or workspace
  index;
- completion is prefix/name-based, not type-directed member completion;
- rename is name-based; shadowed locals in nested scopes may be renamed
  together;
- no hover types, signature help, semantic tokens, completion resolve or
  cancellation yet.

## 4x. Cross-package dependency graph

`saqima-package::PackageGraph` models the root manifest plus a lockfile:

```text
root ──> math ──> core
  └────> network ──> core
```

Nodes carry `source_hash`, `interface_hash`, `own_hash`, `check_hash`,
`build_hash` and direct dependency names. `check_hash` includes direct
dependency interfaces; `build_hash` includes recursive dependency builds.

Clean graph:

```text
$ saq package resolve examples/saqima.toml \
      --registry examples/registry.toml --output /tmp/saqima-pkg.lock
$ saq package graph examples/saqima.toml --lockfile /tmp/saqima-pkg.lock
package graph cache: miss (...)
package graph: example 0.1.0
nodes: 4 edges: 4 hash: e21e4280...
  core 1.0.0 source=registry+... check=4359... build=ecea...
  example 0.1.0 source=workspace check=6537... build=7fd5...
  math 1.2.0 source=registry+... check=3528... build=6c58...
  network 2.0.0 source=registry+... check=f83e... build=0bf8...
edges:
  example -> math
  example -> network
  math -> core
  network -> core
```

Baseline comparison:

```text
$ saq package graph examples/saqima.toml --lockfile /tmp/saqima-pkg.lock \
      --baseline /tmp/saqima-pkg.lock
package graph cache: hit (...)
invalidation: 0 invalidated, 4 reused, 0 rechecked, ...
exit=0
```

Changing `math`'s checksum in the new lockfile:

```text
invalidation: 2 invalidated, 2 reused, 2 rechecked,
              1 source-changed, 1 interface-changed, 0 added, 0 removed
  invalidated example
  invalidated math
Error: package graph invalidation detected
exit=1
```

`core` and `network` are unaffected, while `math` and its dependent `example`
are invalidated. A direct interface change at `app` also rechecks the root; a
source-only change with an explicit unchanged interface invalidates builds but
does not recheck dependents. These cases are covered by
`source_change_invalidates_dependents_builds_but_not_checks`,
`interface_change_invalidates_dependents_checks` and
`interface_change_at_a_direct_dependency_rechecks_the_root`.

Evidence:

```text
$ cargo test -p saqima-package --quiet
running 18 tests
..................
test result: ok. 18 passed
```

New graph tests:

- `builds_nodes_and_edges`
- `unchanged_graph_reuses_everything`
- `source_change_invalidates_dependents_builds_but_not_checks`
- `interface_change_invalidates_dependents_checks`
- `interface_change_at_a_direct_dependency_rechecks_the_root`
- `rejects_version_mismatches`
- `rejects_missing_and_cyclic_dependencies`
- `reports_added_and_removed_packages`
- `package_graph_cli_reports_clean_and_invalidated_graphs`

`scripts/check.sh` adds a graph clean/baseline smoke test.

Limitations: registry packages are identities from the lockfile, not fetched
source trees; path/git dependency source hashing and workspace aggregation are
not implemented; the graph is persisted in the separate
`saqima-package::PackageCache` (not the compiler query database); package
builds/linking are not yet driven by the graph.

## 4y. Generic impls as dynamic-dispatch targets

A generic impl can now implement a trait object requirement:

```rust
trait Show {
    type Item;
    fn get(&self) -> Self::Item;
}

struct Wrapper<T> { value: T }
impl<T> Show for Wrapper<T> {
    type Item = T;
    fn get(&self) -> Self::Item { self.value }
}

fn show_it(value: &dyn Show<Item = i32>) -> i32 {
    value.get()
}
```

The type checker accepts the coercion and the code generator performs vtable
specialization:

- receiver type arguments are extracted from `Wrapper<i32>` -> `[i32]`;
- the generic impl method `Wrapper::get` is monomorphized for `[i32]`;
- the specialized function is emitted in the importing module when needed;
- the vtable stores the specialized symbol, not the generic body;
- `Wrapper<bool>` produces a separate vtable and specialized method.

Evidence:

```text
$ cargo test -p saqima-typeck --quiet generic_impl_as_dynamic
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-codegen-llvm --quiet generic_impl
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-driver --quiet cross_module_generic_impl_dyn
running 1 test
.
test result: ok. 1 passed
```

The codegen tests run to 42:
`compiles_generic_impl_as_dyn_target` (associated type `T -> i32`) and
`compiles_multiple_generic_impl_instantiations_as_dyn` (`Wrapper<i32>` plus
`Wrapper<bool>`). `builds_and_runs_cross_module_generic_impl_dyn_target` puts
the trait and generic impl in `lib.generic`, imports them from `app.main`, and
links the specialized vtable method across modules.

Negative coverage:
`rejects_generic_type_without_a_dyn_impl` reports `SAQ1018`.

Limitations: methods with generic parameters beyond the impl/receiver
parameters remain non-object-safe; GATs still cannot appear in trait objects;
generic impls are still monomorphized per concrete receiver rather than through
a runtime dictionary.

## 4z. LSP hover types and signature help

Hover uses the checked `TypedProgram`; the document-local symbol index only
identifies the name under the cursor:

```text
let value = 1;        hover -> let value: i32
add(value, 2)         hover -> fn add(a: i32, b: i32) -> i32
struct Point { x }    hover -> struct Point { x: i32 }
```

The returned markdown is a `saqima` code block with the symbol's source range.
Locals/parameters read `TypedFunction.locals`; functions/methods read checked
signatures and effects; structs/enums show fields/variants.

Signature help walks typed call expressions to find the innermost call
containing the cursor:

```json
{
  "signatures": [{
    "label": "fn add(a: i32, b: i32) -> i32",
    "parameters": [{ "label": "a: i32" }, { "label": "b: i32" }]
  }],
  "activeSignature": 0,
  "activeParameter": 1
}
```

Method calls skip the receiver in both the label and parameter list. Effect
operations and common builtins are covered. `initialize` advertises
`hoverProvider` and:

```json
"signatureHelpProvider": { "triggerCharacters": ["(", ","] }
```

Evidence:

```text
$ cargo test -p saqima-lsp --quiet
running 23 tests
.......................
test result: ok. 23 passed
```

New coverage:

- `hover_shows_local_and_function_types`
- `hover_shows_struct_fields_and_handles_unknown_symbols`
- `signature_help_tracks_the_active_argument`
- `signature_help_skips_method_receivers`
- `json_rpc_hover_and_signature_help`

The JSON-RPC test drives `initialize`, `didOpen`, `textDocument/hover`,
`textDocument/signatureHelp`, `shutdown` and checks the capability and result
shapes.

`scripts/check.sh` now also verifies `signatureHelpProvider`.

Limitations: hover/signature help require a type-checkable document; hover is
name/type based and does not infer arbitrary expression types at the cursor;
signature help does not resolve cross-file imports or methods selected through
generic specialization; semantic tokens and completion resolve remain future
work.

## 4aa. LSP semantic tokens

`initialize` advertises a fixed, append-only legend:

```json
"semanticTokensProvider": {
  "legend": {
    "tokenTypes": ["namespace", "type", "struct", "enum", "interface",
                   "typeParameter", "parameter", "variable", "property",
                   "enumMember", "event", "function", "method", "macro",
                   "keyword", "modifier", "comment", "string", "number",
                   "regexp", "operator", "decorator"],
    "tokenModifiers": ["declaration", "definition", "readonly", "static",
                       "deprecated", "async", "mutable"]
  },
  "full": true
}
```

`textDocument/semanticTokens/full` returns LSP relative-delta data:

```text
[deltaLine, deltaStartCharacter, length, tokenType, tokenModifierBits] ...
```

Classification:

- AST symbol index classifies identifiers as struct, enum, interface,
  type, parameter, variable, property, enumMember, function or method;
- declaration tokens get `declaration|definition`;
- consts get `readonly`;
- keywords, literals, operators and comments use the stable legend;
- comments are scanned from raw source (the lexer skips regular comments);
- multi-line block comments are split into one token per line because LSP
  semantic tokens cannot cross a line;
- columns are UTF-16 and relative deltas are computed over sorted tokens.

Evidence:

```text
$ cargo test -p saqima-lsp --quiet
running 29 tests
.............................
test result: ok. 29 passed
```

New coverage:

- `semantic_tokens_classify_the_document`
- `semantic_tokens_survive_incomplete_source_and_multiline_comments`
- `json_rpc_semantic_tokens_full`
- `legend_is_stable_and_unique`
- `classifies_declarations_references_and_comments`
- `splits_multiline_comments_without_crossing_lines`

The JSON-RPC test checks the advertised legend and a non-empty `data` array.
`scripts/check.sh` verifies `semanticTokensProvider`.

Limitations: classification is document-local and name-based; it does not
provide type-directed member tokens or a workspace index, and only the `full`
request is implemented (no range, delta or refresh events yet).

## 4ab. Bounded GAT trait objects

A GAT can participate in a trait object when each projection used by an
object-safe method is bound with explicit arguments:

```rust
trait Factory {
    type Output<T>;
    fn get(&self) -> Self::Output<i32>;
}

fn read(value: &dyn Factory<Output<i32> = i32>) -> i32 {
    value.get()
}
```

The parser accepts `Output<i32> = i32`; the checker stores:

```text
Ty::Dyn {
  traits: {Factory},
  bindings: {
    "Factory::Output<i32>": DynBinding { args: [i32], ty: i32 }
  }
}
```

Rules:

- GAT binding arity is checked (`SAQ1004`);
- every GAT projection used by an object-safe trait method must be bound
  (`SAQ1026`);
- concrete coercion checks the impl template (`SAQ1025`/`SAQ1026`);
- `dyn` -> `dyn` upcasts compare full binding keys and types;
- dynamic method substitution replaces `Self::Output<i32>` with the object
  binding;
- the vtable remains type-erased; no runtime GAT dictionary is added.

Evidence:

```text
$ cargo test -p saqima-typeck --quiet gat_
running 5 tests
.....
test result: ok. 5 passed

$ cargo test -p saqima-codegen-llvm --quiet gat_trait_object
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-driver --quiet cross_module_gat_trait_object
running 1 test
.
test result: ok. 1 passed
```

Coverage includes bounded GAT objects, missing/arity/mismatch negatives, GAT
supertrait upcasting, and a cross-module project where `lib` declares the GAT
trait and `app` uses the bound trait object.

The canonical IR and query schema changed with `DynBinding`:

```text
CANONICAL_IR_VERSION = 9
QUERY_SCHEMA_VERSION = 15
```

Limitations: a GAT projection whose type arguments mention method-generic
parameters still requires a generic method, which remains non-object-safe;
bindings are not a runtime dictionary, and GAT trait objects are monomorphized
per bound argument.

## 4ac. DWARF debug info and the LLDB debugger

Debug builds attach a source map to codegen. The LLVM IR contains compile
unit, subprogram, local-variable and location metadata:

```text
$ saq build examples/hello.sqi --optimization debug \\
      --root /tmp/dbg-root --output /tmp/dbg-hello --emit-ir
...
dSYM: /tmp/dbg-hello.dSYM

$ grep -E "DICompileUnit|DISubprogram|#dbg_declare|llvm.dbg.cu" \\
      /tmp/dbg-hello.ll | head
!llvm.dbg.cu = !{!1}
!1 = distinct !DICompileUnit(language: DW_LANG_C_plus_plus, file: !0, producer: "saqima 0.1.0", isOptimized: false, runtimeVersion: 0, emissionKind: FullDebug)
!5 = distinct !DISubprogram(name: "add", linkageName: "saq_example_hello_add", scope: !0, file: !0, line: 10, type: !4, scopeLine: 10, spFlags: DISPFlagDefinition, unit: !1)
...
  #dbg_declare(ptr %v0, !8, !DIExpression(), !6)
```

Entry/prologue instructions use the function line; body instructions use
`line + 1`, so a source breakpoint lands after parameters are stored.

### Debug containers

```text
$ saq build --help | grep debug-format
--debug-format <DEBUG_FORMAT>  Debug info container: dwarf, split-dwarf or pdb
                               [default: dwarf] [possible values: dwarf, split-dwarf, pdb]

$ saq build examples/hello.sqi --debug-format split-dwarf ...
Error: unsupported code generation: split DWARF requires an ELF target;
       the host toolchain cannot emit .dwo
split_exit=1

$ saq build examples/hello.sqi --debug-format pdb ...
Error: unsupported code generation: PDB debug information requires a
       Windows host/linker
pdb_exit=1

$ saq build examples/hello.sqi --debug-format dwarf ...
dSYM: /tmp/debugfmt-dwarf.dSYM
dwarf_exit=0
$ /tmp/debugfmt-dwarf; echo $?
42
```

```text
$ cargo test -p saqima-codegen-llvm --quiet
running 102 tests
...............................................................................
test result: ok. 102 passed

$ cargo test -p saqima-cli --quiet debug_format_validation
running 1 test
.
test result: ok. 1 passed
```

Coverage: `debug_format_flags_cover_dwarf_split_and_pdb`,
`pdb_link_arguments_name_the_pdb_file`,
`pdb_debug_format_is_rejected_off_windows`,
`split_dwarf_is_rejected_on_non_elf_hosts`, and
`debug_format_validation_is_platform_aware`. On Linux the test suite also runs
`split_dwarf_preserves_a_dwo_and_runs`; Windows builds use the CodeView/PDB
path.

### DWARF artifact

macOS executables keep a debug map; `dsymutil` produces the adjacent bundle.
`saq build` reports it and `dwarfdump` shows subprograms and locals:

```text
$ dwarfdump --debug-info /tmp/dbg-hello.dSYM | sed -n '1,42p'
0x0000000b: DW_TAG_compile_unit
              DW_AT_producer ("saqima 0.1.0")
              DW_AT_name ("examples/hello.sqi")
0x00000026:   DW_TAG_subprogram
                DW_AT_linkage_name ("saq_example_hello_add")
                DW_AT_name ("add")
                DW_AT_decl_line (10)
                DW_AT_type (0x... "i32")
0x00000043:     DW_TAG_variable
                  DW_AT_location (DW_OP_fbreg +12)
                  DW_AT_name ("a")
                  DW_AT_decl_line (10)
                  DW_AT_type (0x... "i32")
0x00000051:     DW_TAG_variable
                  DW_AT_name ("b")
0x0000005f:     DW_TAG_variable
                  DW_AT_name ("result")
```

### LLDB verification

Source breakpoint, backtrace, locals and expression evaluation:

```text
$ lldb --batch -o "breakpoint set --file hello.sqi --line 11" \\
      -o run -o "bt 3" -o "frame variable" -o "expr a + b" \\
      -o quit /tmp/dbg-hello
Breakpoint 1: where = dbg-hello`saq_example_hello_add + 12 at hello.sqi:11
* thread #1 ... stop reason = breakpoint 1.1
    frame #0: ... dbg-hello`saq_example_hello_add at hello.sqi:11
-> 11  let result = a + b;
(lldb) bt 3
  * frame #0: ... saq_example_hello_add at hello.sqi:11
    frame #1: ... saq_example_hello_main at hello.sqi:16
    frame #2: ... main + 12
(lldb) frame variable
(int) a = 40
(int) b = 2
(int) result = 0
(lldb) expr a + b
(int) $0 = 42
```

### Async state machines

Async functions now emit `DISubprogram` metadata for generated
`create`/`poll`/`destroy`/`result` helpers, plus an `async.<symbol>` state type
and a `task` local. A source breakpoint resolves to the async body:

```text
$ saq dbg examples/async_state.sqi --batch \
    --break saq_example_async_state_pipeline_poll --run \
    --lldb-command next --lldb-command "saqima-state task" \
    --output /tmp/async-saqdbg --root /tmp/async-saqdbg-root
Breakpoint 1: where = async-saqdbg`saq_example_async_state_pipeline_poll
                at async_state.sqi:8
...
-> 9    let first = await step(40);
(lldb) saqima-state task
Saqima async state=0 flags=0 result=0 children=[0x0, 0x0]
```

LLDB also installs a summary for the generated state type:

```text
(lldb) frame variable
(async.saq_example_async_state_pipeline *) task = 0x... saqima.async_summary
```

The helper script is imported automatically by `saqdbg`/`saq dbg` and registers
`saqima-state` plus the `async.*` type summary.

### Multi-module project

`saq build <dir> --optimization debug` derives one debug map per module. The
dSYM contains both compile units:

```text
project link: mode=full reused=false changed=2 bundled=0 ...
  lib  be130fbe...
  app  cb66726b...
output: /tmp/dbg-proj-bin
dSYM: /tmp/dbg-proj-bin.dSYM

$ lldb --batch -o "breakpoint set -n saq_lib_add" -o run \\
      -o "bt 3" -o quit /tmp/dbg-proj-bin
Breakpoint 1: where = dbg-proj-bin`saq_lib_add + 4 at lib.sqi:2
  * frame #0: ... saq_lib_add at lib.sqi:2
    frame #1: ... saq_app_main at main.sqi:4
    frame #2: ... main + 12
```

### `saqdbg`

```text
$ saqdbg --batch --break saq_example_hello_add --run \\
      --output /tmp/saqima-check-debug examples/hello.sqi
debug executable: /tmp/saqima-check-debug
dSYM: /tmp/saqima-check-debug.dSYM
Breakpoint 1: where = ... at hello.sqi:10
Process ... stopped
  * frame #0: ... saq_example_hello_add at hello.sqi:10
  * frame #1: ... saq_example_hello_main at hello.sqi:16
```

`saq dbg` exposes the same flow through the main CLI; `--batch`, `--break`,
`--run`, `--output`, `--root` and `-- program-args` are supported. The debug
map is part of the codegen/object/link keys but not canonical IR, interfaces or
the stable ABI.

Evidence:

```text
$ cargo test -p saqima-dbg --quiet
running 4 tests
....
test result: ok. 4 passed

$ cargo test -p saqima-codegen-llvm --quiet debug_info
running 1 test
.
test result: ok. 1 passed
```

New coverage:

- `debug_info_emits_dwarf_metadata_and_locations`
- `debug_async_state_machine_compiles_at_o0`
- `builds_debug_executable_and_runs_lldb_breakpoint`
- `rejects_missing_and_invalid_inputs`
- `lldb_args_include_breakpoint_run_and_quit`
- `dbg_cli_builds_dsym_and_stops_at_a_breakpoint`
- `dbg_cli_rejects_invalid_source`
- `debug_link_cache_copies_dsym_to_each_output`
- `lldb_script_declares_async_state_helpers`
- `dbg_cli_runs_async_state_pretty_printer`

`scripts/check.sh` adds a debug smoke test that builds through `saq dbg`,
checks `Breakpoint 1`, `hello.sqi:10` and DWARF `DW_TAG_subprogram` /
`DW_TAG_variable` entries in the dSYM.

Per-statement and per-await locations are emitted from typed spans. A normal
function maps every statement; async poll bodies map every non-task `await`:

```text
$ grep -o 'DILocation(line: [0-9]*' /tmp/per-await2.ll | sort -u
DILocation(line: 2
DILocation(line: 3
DILocation(line: 6
DILocation(line: 7
DILocation(line: 8
...

$ lldb --batch -o 'breakpoint set --file per-await.sqi --line 7'       -o run -o 'bt 3' /tmp/per-await2
Breakpoint 1: where = per-await2`saq_demo_perawait_pipeline_poll + 20
                at per-await.sqi:7
* thread #9, stop reason = breakpoint 1.1
  * frame #0: ... saq_demo_perawait_pipeline_poll at per-await.sqi:7

$ lldb --batch -o 'breakpoint set --file per-await.sqi --line 8' ...
Breakpoint 1: where = per-await2`saq_demo_perawait_pipeline_poll + 184
                at per-await.sqi:8
```

Sync statement breakpoint:

```text
$ lldb ... -o 'breakpoint set --file hello.sqi --line 11' /tmp/hello-lines
Breakpoint 1: where = hello-lines`saq_example_hello_add at hello.sqi:11
-> 11        let result = a + b;
(int) a = 40
(int) b = 2
```

Coverage: `statements_use_their_own_source_lines`,
`async_awaits_use_distinct_source_locations` and
`debug_map_records_statement_and_await_lines`.

Limitations: sub-expression locations within a statement share that statement's
line; struct member/array element DI metadata is shallow;
source paths are not remapped; async helper prologues map to the function line,
so stepping from a helper breakpoint may require `next` before locals are
visible; the `saqima-state` command shows state/flags/result/child pointers but
not a decoded cancellation token or await source location; PDB/split-DWARF
containers are implemented and platform-validated; WinDbg NatVis/JS helpers are
provided (execution requires a Windows target); the final static link still
reads module objects/bundles.

## 4ad. ThinLTO

`--thin-lto` makes project and single-file codegen emit LLVM bitcode objects
(with ThinLTO summaries) and links with `-flto=thin`:

```text
$ saq build /tmp/thin-proj --optimization release --thin-lto \\
      --root /tmp/thin-proj-root --output /tmp/thin-proj-bin
project link: mode=thin-lto reused=false changed=3 bundled=0 ...
output: /tmp/thin-proj-bin

$ file /tmp/thin-proj-root/project-modules/obj/*.o
...: LLVM bitcode, wrapper
...: LLVM bitcode, wrapper
...: LLVM bitcode, wrapper

$ /tmp/thin-proj-bin; echo $?
42
```

The object cache key includes `CodegenOptions { thin_lto: true, ... }`. An
unchanged second build reuses the cached executable; a private edit to `lib`
recompiles only `lib` but performs a full ThinLTO link over the cached bitcode
objects:

```text
$ saq build /tmp/thin-proj --optimization release --thin-lto ...
project cache: hit (/tmp/thin-proj-root/project-build/...)

# edit lib::helper 1 -> 2
$ saq build /tmp/thin-proj --optimization release --thin-lto ...
module codegen: ir reused=0 emitted=3 objects reused=2 compiled=1
project link: mode=thin-lto reused=false changed=1 bundled=0 bundle_reused=false
$ /tmp/thin-proj-bin; echo $?
43
```

ThinLTO deliberately skips the native `clang -r` unchanged-module bundle: the
bundle would be a native object and lose the ThinLTO summaries. The cached
bitcode objects are linked together, so cross-module optimization still sees
all summaries. Link keys include the object identities, `CodegenOptions` and
compiler version.

Negative cases:

```text
$ saq build examples/hello.sqi --optimization debug --thin-lto
Error: --thin-lto requires -O1 or higher

$ saq build examples/hello.sqi --optimization release --thin-lto \\
      --remote --server http://127.0.0.1:7878
Error: --thin-lto is not supported for remote actions yet
```

### Persisted index

Project codegen persists a canonical index under
`<module-cache>/thinlto/<digest>.json`. Each module entry carries its bitcode
content digest (`object_hash`), local object-cache key, interface hash, exports
and dependencies. The index digest covers schema, target, optimization,
compiler fingerprint/version and all module entries.

```text
$ saq lto-index examples/project --optimization release \
      --root /tmp/lto-doc-root --output /tmp/lto-doc-index.json
ThinLTO index: /tmp/lto-doc-index.json
digest: 8efb3ae73f15ba76681bd1cf1bb90aa857408006657d8a255d2574c024cdf163
modules: 2
  app.main object=366213cf...4d3a interface=15d52b43...788a9
  lib.math object=7ac365ac...ef9 interface=09c7e38c...11c7

$ saq lto-link /tmp/lto-doc-index.json --root /tmp/lto-doc-root \
      --output /tmp/lto-doc-bin
linked: /tmp/lto-doc-bin
$ /tmp/lto-doc-bin; echo $?
42
```

The index is validated on every load: unsupported schema, duplicate/unsorted
modules, zero object hashes, corrupt JSON, and a body/digest mismatch are
rejected. A tampered object hash also changes the digest and fails validation.

### Distributed import

With `--server`, `lto-index` uploads each bitcode object and the index body to
the Global Manager CAS under their content digests. After deleting the local
object cache, `lto-link --server` imports the objects by digest, verifies each
one before writing, and links:

```text
$ saq lto-index examples/project --optimization release \
      --root /tmp/lto-dist2-root --output /tmp/lto-dist2-index.json \
      --server http://127.0.0.1:18888
...
uploaded: 2 bitcode object(s)

$ rm -rf /tmp/lto-dist2-root/project-modules/obj
$ saq lto-link /tmp/lto-dist2-index.json --root /tmp/lto-dist2-root \
      --output /tmp/lto-dist2-bin --server http://127.0.0.1:18888
imported: app.main 9216 bytes
imported: lib.math 5744 bytes
linked: /tmp/lto-dist2-bin
$ /tmp/lto-dist2-bin; echo $?
42
```

Failure cases:

```text
$ saq lto-link /tmp/lto-doc-index.json --root /tmp/lto-doc-root \
      --output /tmp/lto-doc-missing
Error: ThinLTO error: ThinLTO object 366213cf...4d3a for module `app.main`
       is missing at /tmp/lto-doc-root/project-modules/obj/c8196b5f...000.o
```

An imported object whose bytes do not hash to the index digest is rejected
before it is written or linked (`distributed_object_import_requires_the_recorded_digest`).
Target, optimization and compiler-fingerprint mismatches are rejected before
clang runs.

Evidence:

```text
$ cargo test -p saqima-driver --quiet thin_lto
running 7 tests
.......
test result: ok. 7 passed

$ cargo test -p saqima-cli --quiet lto_index_and_link
running 1 test
.
test result: ok. 1 passed
```

Coverage:

- `builds_thin_lto_project_through_direct_ir_link`
- `builds_thin_lto_objects_and_relinks_changed_modules`
- `persists_thin_lto_index_and_links_imported_objects`
- `index_roundtrip_detects_tampering_and_duplicates`
- `persisted_index_roundtrips_and_rejects_corruption`
- `distributed_object_import_requires_the_recorded_digest`
- `link_rejects_mismatched_compiler_target_and_missing_objects`
- `lto_index_and_link_roundtrip_locally_and_reject_missing_objects`
- `thin_lto_cli_rejects_debug_and_stub_backends`

`scripts/check.sh` adds a persisted-index smoke test: `lto-index` writes the
index, `lto-link` links and runs it (exit 42), then removing the object cache
makes a server-less link fail with `is missing at`.

Limitations: the index is JSON rather than a binary format; every ThinLTO link
still passes all bitcode objects to libLTO, so the native link itself is not
incremental; ThinLTO is unavailable on the debug/O0 path and for remote worker
actions. ThinLTO is internal and must not cross a stable-ABI boundary.

## 4ae. Trait coherence and the orphan rule

The checker records local impl patterns and merges dependency records into
importers. Two impls of the same trait conflict when their self types can
unify after alpha-renaming the impl parameters.

### Duplicate and overlapping impls

```text
$ saq check /tmp/coh_marker_dup.sqi
Error[SAQ1031]: conflicting implementations of `Marker` for `Thing`;
                previous implementation in module `demo`

$ saq check /tmp/coh_marker_overlap.sqi
Error[SAQ1031]: conflicting implementations of `Marker` for `Wrapper<i32>`;
                previous implementation in module `demo`
```

`impl<U> Marker for Wrapper<U>` overlaps `impl<T> Marker for Wrapper<T>`
because the parameters are alpha-renamed before unification. Distinct concrete
impls are accepted:

```text
$ saq check /tmp/coh_marker_disjoint.sqi
diagnostics: none
```

Repeated parameters preserve equality rather than acting as independent
wildcards:

```text
impl<T> Marker for Pair<T, T> {}
impl Marker for Pair<i32, bool> {}   // disjoint, accepted
```

### Orphan rule

An impl is an orphan when neither the trait nor the self type is declared in
the impl's module. Importing both from a dependency is rejected:

```text
$ saq check /tmp/coh-proj
project: /tmp/coh-proj
    Error[SAQ1032]: orphan implementation of trait `Show` for `Thing`:
        neither the trait nor the type is declared in this module
```

Allowed combinations:

- local trait + imported type;
- imported trait + local type;
- local trait + local type.

### Cross-module records

`TraitImplRecord { trait_name, self_ty, generics, module, is_effect }` is
exported by the defining module (local records only) and merged into importers.
`Externals::merge` rejects overlapping imported records with `SAQ2001`.
Records carry no spans, so canonical IR identity is unchanged. The persistent
query/dependency cache uses schema v15 because the cached `TypedProgram` and
`Externals` now carry records.

Effects use the same overlap check (`SAQ1031`) for handler impls. The orphan
rule is defined only for traits.

### Evidence

```text
$ cargo test -p saqima-typeck --quiet trait_impl
running 4 tests
....
test result: ok. 4 passed

$ cargo test -p saqima-typeck --quiet disjoint
running 4 tests
....
test result: ok. 4 passed

$ cargo test -p saqima-typeck --quiet orphan
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-driver --quiet orphan_impl
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-driver --quiet local_trait_for_imported
running 1 test
.
test result: ok. 1 passed
```

Coverage:

- `rejects_duplicate_trait_impl`
- `rejects_overlapping_generic_and_concrete_impls`
- `rejects_alpha_renamed_generic_impls`
- `accepts_disjoint_concrete_impls`
- `accepts_disjoint_method_bearing_impls`
- `accepts_disjoint_repeated_parameter_impls`
- `rejects_overlapping_method_bearing_impls`
- `rejects_duplicate_methods_on_the_same_self_type`
- `rejects_orphan_trait_impl`
- `allows_local_trait_for_imported_type`
- `rejects_orphan_impl_across_modules`
- `allows_local_trait_for_imported_type_across_modules`
- `externals_merge_rejects_overlapping_impl_records`
- `externals_merge_accepts_disjoint_impl_records`

`scripts/check.sh` adds a coherence smoke test that asserts `SAQ1031` for a
duplicate impl and `SAQ1032` for an imported-trait/imported-type orphan impl.

Method keys include the impl self type, so method-bearing disjoint impls no
longer collide. The orphan rule is module-scoped rather than package-scoped; a
future package identity should replace the module owner check. Specialization is
not implemented.

## 4af. LSP workspace index and cancellation

`initialize` accepts `rootUri` (or `rootPath`) and scans every `.sqi` file under
the root. The scan skips `.git`, `target`, `.saqima` and `node_modules`. Each
file is parsed with the same AST symbol walker used for single-document
completion.

### Cross-file definition

Given:

```text
lib.sqi:  module lib;  pub fn helper() -> i32 { 1 }
main.sqi: module app; import lib; fn main() -> i32 { helper() }
```

opening `main.sqi` and requesting definition on `helper` returns:

```json
{
  "uri": "file:///tmp/workspace/lib.sqi",
  "range": { "start": { "line": 1, "character": 7 }, "end": { "line": 1, "character": 13 } }
}
```

The local index is tried first, so local variables and declarations retain
exact spans. The workspace fallback is used only when the open document has no
matching declaration.

### References and workspace symbols

`textDocument/references` on the `lib.sqi` declaration returns locations in both
files. `includeDeclaration: false` removes the declaration spans:

```text
references include=true  -> lib.sqi declaration + main.sqi call
references include=false -> main.sqi call only
```

`workspace/symbol` searches top-level symbols:

```json
[
  {
    "name": "helper",
    "kind": 3,
    "containerName": "lib.sqi",
    "location": { "uri": "file:///tmp/workspace/lib.sqi", "range": ... }
  }
]
```

Both `referencesProvider` and `workspaceSymbolProvider` are advertised in the
`initialize` response.

### Cancellation

`$/cancelRequest` records the request ID. If the request has not been
dispatched yet, the next JSON-RPC response is:

```json
{
  "jsonrpc": "2.0",
  "id": 2,
  "error": { "code": -32800, "message": "request cancelled" }
}
```

A reader thread continues consuming framed messages while a request runs. It
sets a per-request token; typechecking and workspace scans poll it, and the
dispatcher returns `-32800` instead of a stale result. Pre-dispatch cancellation
is also supported.

### Evidence

```text
$ cargo test -p saqima-lsp --quiet workspace
running 3 tests
...
test result: ok. 3 passed

$ cargo test -p saqima-lsp --quiet cancellation
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-lsp --quiet
running 35 tests
...................................
test result: ok. 35 passed
```

Coverage:

- `workspace_definition_and_references_across_files`
- `workspace_symbol_search_and_empty_index`
- `json_rpc_workspace_definition_references_and_symbols`
- `json_rpc_cancellation_skips_the_cancelled_request`
- `workspace_scan_honors_a_preexisting_cancellation_token`
- `json_rpc_cancellation_interrupts_a_workspace_scan`

`scripts/check.sh` adds:

```text
==> LSP workspace index and cancellation smoke test
```

It initializes over a framed root URI, verifies `workspaceSymbolProvider`,
checks a cancelled `workspace/symbol` request returns `-32800`, and verifies an
uncancelled request finds `helper`.

Limitations: the workspace index is name-based and reparses files on open/change;
it does not resolve imports or types across files, reports duplicate names in URI
order, has no file-watcher/persistent index, and `textDocument/rename` remains
single-document. Cancellation is cooperative mid-request: typecheck/workspace
+scan loops poll the request token, but a blocking operation that never polls it
+cannot be forcibly preempted.

## 4ag. User-defined async destructors

`Drop` is a compiler-provided marker trait. An impl may declare an async
destructor:

```rust
impl Drop for Resource {
    async fn drop(&mut self) {
        println_i32(self.value);
        await yield_now();
        println_i32(self.value + 1);
    }
}
```

The checker validates `drop` (`SAQ1033`):

```text
missing drop method            -> SAQ1033
drop(&self) or drop(self)      -> SAQ1033
drop returning i32             -> SAQ1033
Drop impl for imported type    -> SAQ1032 (orphan rule)
```

Codegen emits the normal async state machine (`create`/`poll`/`destroy`) for
the destructor. Async state reserves an `i32` ownership mask; bits cover owned
parameters, locals and result values. `let`/assignment sets a local bit, result
storage sets the result bit, and `_result` clears it when ownership moves to the
caller. Loading a droppable value by value clears its bit at runtime, so a move
on one branch does not suppress a drop on another branch.

Destruction glue is recursive:

- a custom `Drop` impl is invoked first;
- struct fields that need glue are dropped after it, including instantiated
  generic fields (`Holder<Inner>`);
- enum locals switch on the runtime tag and drop payload fields of the active
  variant, including instantiated generic enums (`Maybe<Inner>`);
- generic `Drop` impls (`impl<T> Drop for Wrapper<T>`) are monomorphized for
  concrete async locals/parameters/results and nested field types;
- locals drop in reverse declaration order, then a live result value;
- a field read by value clears the owner's bit, so a partially moved struct is
  not dropped twice (remaining fields are conservatively skipped).

A task's destroy function runs each live destructor to completion before
freeing state. The destructor can suspend; destroy polls it synchronously until
ready.

### Cancellation, completion and shutdown

Using a resource parameter:

```rust
async fn work(resource: Resource) -> i32 {
    await yield_now();
    1
}
```

`cancel(task)` produces:

```text
$ saq build /tmp/async_drop_runtime.sqi --optimization release ...
$ /tmp/async-drop-bin
40
41
```

The same `40/41` output occurs for:

- `await task` (completed task cleanup);
- `saq_executor_shutdown()` with an outstanding task;
- a local `Resource` initialized before an `await` and dropped on completion;
- a move after the cancellation point does not suppress the earlier drop;
- a conditional move (spawn in only one branch) still drops the value exactly
  once;
- `Outer { inner: Resource }` drops `inner` even though `Outer` has no `Drop`;
- `Holder<Resource>` generic field glue is instantiated;
- `Maybe::Some(Resource)` enum payload glue drops only the active payload;
- `impl<T> Drop for Wrapper<T>` runs for `Wrapper<i32>`;
- two locals drop in reverse declaration order (`2` then `1`);
- a moved struct field is not dropped again with the remaining owner;
- assigning a new value over an initialized local drops the old value first;
- result drop glue is generated and `_result` clears the result ownership bit
  (verified in emitted LLVM IR).

CLI evidence for recursive glue:

```text
$ saq run /tmp/async-drop-glue.sqi --optimization release
output: /tmp/async-drop-glue
40
7
exit code: 0
```

`40` is `Outer { inner: Inner }` field glue; `7` is the monomorphized
`impl<T> Drop for Wrapper<T>` instantiated as `Wrapper<i32>`.

This covers the runtime paths:

```text
cancel(task)        -> wait for stop, async-drop, free state
await task          -> result, async-drop, free state
executor_shutdown   -> cancel/join, async-drop remaining task once
```

### Cross-module project

`lib.sqi` declares `Resource` and its async `Drop`; `app.sqi` imports the type,
spawns `work(resource)`, and cancels it. The project links the destructor state
machine across modules and prints `40/41`.

### Evidence

```text
$ cargo test -p saqima-typeck --quiet drop
running 4 tests
....
test result: ok. 4 passed

$ cargo test -p saqima-codegen-llvm --quiet async_drop
running 6 tests
......
test result: ok. 6 passed

$ cargo test -p saqima-codegen-llvm --quiet field_drop_glue
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-codegen-llvm --quiet cancellation_before_a_move
running 1 test
.
test result: ok. 1 passed
$ cargo test -p saqima-codegen-llvm --quiet conditional_move_is_path_sensitive
running 1 test
.
test result: ok. 1 passed
$ cargo test -p saqima-codegen-llvm --quiet generic_drop_impl
running 1 test
.
test result: ok. 1 passed
$ cargo test -p saqima-codegen-llvm --quiet locals_drop_in_reverse
running 1 test
.
test result: ok. 1 passed
$ cargo test -p saqima-codegen-llvm --quiet moving_a_field
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-driver --quiet async_drop
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-driver --quiet cross_module_field_and_generic
running 1 test
.
test result: ok. 1 passed
```

Coverage:

- `checks_async_drop_impl`
- `rejects_missing_drop_method`
- `rejects_drop_without_mutable_receiver`
- `rejects_drop_with_wrong_return_type`
- `cancel_runs_user_async_drop`
- `completed_task_runs_user_async_drop`
- `executor_shutdown_runs_user_async_drop`
- `completed_task_runs_local_async_drop`
- `moved_local_is_not_dropped_twice`
- `cancellation_before_a_move_still_drops_the_local`
- `conditional_move_is_path_sensitive`
- `field_drop_glue_drops_droppable_struct_fields`
- `generic_struct_field_drop_glue_is_instantiated`
- `generic_drop_impl_is_monomorphized`
- `locals_drop_in_reverse_declaration_order`
- `enum_payload_async_drop_glue_runs_for_the_active_variant`
- `generic_enum_payload_async_drop_is_instantiated`
- `moving_a_field_clears_the_owner_ownership_flag`
- `assigning_over_a_local_drops_the_old_value`
- `result_async_drop_glue_is_generated`
- `builds_and_runs_cross_module_async_drop`
- `builds_and_runs_cross_module_local_async_drop`
- `builds_and_runs_cross_module_field_and_generic_async_drop`

`scripts/check.sh` adds two async-destructor smokes: one cancels a task and
asserts `40`/`41`; the second completes a task containing a generic `Drop` local
and a struct field with an async destructor, asserting both run.

Limitations: a partial move clears the whole owner's flag, so other droppable
fields are conservatively not dropped; assigning over a droppable struct/enum
field still overwrites it without running the old field's destructor. The async-drop ABI is internal, not a stable boundary.

## 4ah. Worker sandboxing and resource-aware scheduling

Queued actions now carry `ActionRequirements`:

```json
{
  "capabilities": ["arm64", "gpu"],
  "min_cpus": 4,
  "min_memory_mb": 4096,
  "sandbox": true
}
```

Workers declare `WorkerResources { cpus, memory_mb, sandbox }` plus capability
tags at registration. The scheduler only claims an action when every
requirement matches. Non-matching actions stay `queued`, and
`POST /v1/workers/{id}/claim-report` returns the exact rejecting rule.

### Positive admission

```text
$ saq worker --server http://127.0.0.1:18999 \
    --capability demo --cpus 4 --memory-mb 4096 --sandbox \
    --sandbox-root /tmp/saq-sched/sandboxes --once
worker: 45a7071f-... (state=idle, cpus=4, memory_mb=4096,
        sandbox=true, capabilities=[demo], lease=...)
worker claim: 49b637a4... (attempt 1)
worker complete: 49b637a4... state=done
```

The build that queued the action then resumes from the shared cache:

```text
$ saq build examples/hello.sqi --optimization release --remote \
    --server http://127.0.0.1:18999 --root /tmp/saq-sched-root \
    --output /tmp/saq-sched/bin2
server cache: hit (78481fe4...)
output: /tmp/saq-sched/bin2
$ /tmp/saq-sched/bin2; echo $?
42
```

Sandbox trees are removed after success:

```text
$ ls /tmp/saq-sched/sandboxes
# empty
```

### Negative admission

A queued action requiring `gpu` is not claimable by the `demo` worker:

```text
$ saq build /tmp/saq-sched/neg.sqi --optimization release --remote \
    --require-capability gpu --min-cpus 1 --min-memory-mb 512 ...
remote action: queued (2f1c9189..., admission:
  capabilities=[gpu] cpus>=1 memory>=512MiB)

$ saq worker ... --capability demo --cpus 4 --memory-mb 4096 --sandbox --once
worker blocked: 2f1c9189...: worker is missing capabilities: gpu
worker idle
```

The action remains queued with `attempts=0` and its original requirements:

```text
$ curl -s .../v1/actions/2f1c9189... | ...
{'state': 'queued', 'worker_id': None, 'attempts': 0,
 'requirements': {'capabilities': ['gpu'], 'min_cpus': 1,
                  'min_memory_mb': 512}}
```

A matching worker later claims it and the build hits the shared artifact:

```text
$ saq worker ... --capability gpu --cpus 2 --memory-mb 1024 --once
worker claim: 2f1c9189... (attempt 1)
worker complete: 2f1c9189... state=done

$ saq build ... --remote ...
server cache: hit (a0553ef5...)
$ /tmp/saq-sched/neg-bin2; echo $?
7
```

### Sandbox enforcement and failure logs

The sandbox runs the action in a child process (`saq worker-exec`) with
`HOME`/`TMPDIR` under a fresh per-action directory, an environment allowlist,
`RLIMIT_CPU` (default 600 s), `RLIMIT_CORE=0` and `RLIMIT_AS` on Linux.
A compiler-fingerprint failure is captured and retained:

```text
$ saq worker ... --sandbox --sandbox-root /tmp/saq-sched/sandboxes --once
worker claim: sandbox-failure-demo (attempt 1)
worker failed: sandbox-failure-demo: sandboxed action failed (exit status: 1);
  sandbox retained at /tmp/saq-sched/sandboxes/sandbox-failure-demo-...
--- worker-exec stderr ---
Error: action requires compiler `saqc 0.0.0-other`, worker has `saqc 0.1.0 ...`

$ curl -s .../v1/actions/sandbox-failure-demo | ...
{'state': 'failed', 'error': 'sandboxed action failed ...', 'attempts': 1}

$ find /tmp/saq-sched/sandboxes -maxdepth 2 -type f
.../sandbox.json
.../action.log
```

The same log tail is persisted in the action `error`, so the failure is visible
without access to the worker filesystem.

### HTTP and CLI surface

```text
saq build <path> --remote --server URL \
  [--require-capability TAG]... [--min-cpus N] [--min-memory-mb N] \
  [--require-sandbox]

saq worker --server URL [--capability TAG]... \
  [--cpus N] [--memory-mb N] [--sandbox] \
  [--sandbox-root DIR] [--keep-sandbox] [--cpu-limit-secs N] [--once]

POST /v1/workers/{id}/claim-report
```

`--require-sandbox` requires a positive `--min-memory-mb`, so a client cannot
request isolation without a bounded capacity. Capability tags are normalized
(lowercase, trimmed, sorted, deduplicated); commas and whitespace are rejected.
Worker CPU/memory declarations are validated to `1..=1024` CPUs and
`64 MiB..=4 TiB`.

### Evidence

```text
$ cargo test -p saqima-db --quiet
running 15 tests
...............
test result: ok. 15 passed

$ cargo test -p saqima-worker --quiet
running 6 tests
......
test result: ok. 6 passed

$ cargo test -p saqima-server --quiet worker_resources_gate
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-server --test remote_worker --quiet
running 3 tests
...
test result: ok. 3 passed
```

Coverage:

- `claims_only_actions_whose_requirements_match`
- `admission_skips_blocked_older_actions_and_claims_the_next_match`
- `rejected_action_stays_queued_for_a_later_capable_worker`
- `requeued_action_merges_requirements_conservatively`
- `worker_resources_survive_reopen_and_migration_defaults_legacy_rows`
- `worker_resources_gate_action_admission_and_report_blocked_actions`
- `invalid_worker_resources_and_requirements_are_rejected`
- `underpowered_worker_receives_a_blocked_report_over_http`
- `creates_a_unique_isolated_tree_per_action`
- `command_uses_an_environment_allowlist_and_the_sandbox_cwd`
- `applies_cpu_limit_and_runs_in_the_sandbox`
- `rejects_invalid_capacity_and_cpu_budget`
- `log_tail_is_bounded_and_keep_preserves_the_tree`
- `detected_resources_are_valid_defaults`
- `remote_requirements_validate_and_describe_admission`

`scripts/check.sh` adds a scheduler smoke test: it starts a manager, queues a
sandbox-required action, verifies an underpowered worker is blocked, then runs a
matching sandboxed worker and executes the resulting binary.

Limitations: live pressure is a host-load/available-memory snapshot, not
cgroup/disk-I/O aware; the per-host quota counts running action rows, not
process CPU time. The sandbox does not create a network or filesystem
namespace. `RLIMIT_AS` is applied on
Linux only because macOS ignores it for most processes. Hard multi-tenant
isolation still belongs in a container/VM or `sandbox-exec` profile.

## 4ai. Package signatures, persistent cache and vendoring

Package metadata now carries an Ed25519 publisher signature. The signed payload
is canonical JSON of name, version, source, checksum, source/interface hashes,
dependencies, publisher and public key. Tampering with any field invalidates the
signature.

### Key generation and signing

```text
$ saq package keygen --output /tmp/pkg-cli-key \
    --public-output /tmp/pkg-cli-key.pub
public key: /tmp/pkg-cli-key.pub
private key: /tmp/pkg-cli-key
publisher public key: 503a9c8bd793f37aa5c300763fb29f3ad04c1b3168f95e13391df7927641b2d9

$ saq package sign --registry examples/registry.toml \
    --key /tmp/pkg-cli-key --publisher alice \
    --output /tmp/pkg-cli-signed.toml
signed 3 package(s) as alice (public key 503a9c8b...b2d9)
signed index: /tmp/pkg-cli-signed.toml

$ saq package verify --registry /tmp/pkg-cli-signed.toml
verified 3 package(s): 3 signed, 0 unsigned (require signatures: true)
```

Negative cases:

```text
$ saq package verify --registry examples/registry.toml
Error: signature error: package `core 1.0.0` is unsigned

$ sed 's/math-1.2.0/math-evil/' /tmp/pkg-cli-signed.toml \
    > /tmp/pkg-cli-tampered.toml
$ saq package verify --registry /tmp/pkg-cli-tampered.toml
Error: signature error: signature verification failed for `math 1.2.0`
       (publisher `alice`)
```

Private key files are written with mode `0600`. The registry server enforces a
valid signature on publish by default; `--allow-unsigned-packages` is an
explicit development bypass. Router tests cover unsigned, tampered and duplicate
publishes.

### Persistent cache

```text
$ saq package resolve examples/saqima.toml \
    --registry /tmp/pkg-cli-signed.toml \
    --cache-dir /tmp/pkg-cli-cache --output /tmp/pkg-cli.lock \
    --require-signature
package cache: miss (56aefe53...e6f0)
resolved 3 package(s)
...
$ saq package resolve examples/saqima.toml \
    --registry /tmp/pkg-cli-signed.toml \
    --cache-dir /tmp/pkg-cli-cache --output /tmp/pkg-cli.lock \
    --require-signature
package cache: hit (56aefe53...e6f0)
```

Graph results use a separate key over manifest + lockfile:

```text
$ saq package graph examples/saqima.toml --lockfile /tmp/pkg-cli.lock \
    --cache-dir /tmp/pkg-cli-cache | head -1
package graph cache: miss (48bc0e35...09c4b)
$ saq package graph examples/saqima.toml --lockfile /tmp/pkg-cli.lock \
    --cache-dir /tmp/pkg-cli-cache | head -1
package graph cache: hit (48bc0e35...09c4b)
```

Cache layout:

```text
.saqima/package-cache/
  locks/<resolve-key>.json
  graphs/<graph-key>.json
  packages/<name>-<version>.json
  indexes/<index-hash>.json
```

Writes are atomic. Every record embeds its schema and key; corrupt or mismatched
records fail instead of being used. `saq package cache-stats` reports entry
counts.

### Vendoring and offline resolution

```text
$ saq package vendor --manifest examples/saqima.toml \
    --lockfile /tmp/pkg-cli.lock \
    --registry /tmp/pkg-cli-signed.toml \
    --cache-dir /tmp/pkg-cli-cache --output /tmp/pkg-cli-vendor
vendored 3 package(s): 3 signed, 0 unsigned
vendor root: /tmp/pkg-cli-vendor

$ find /tmp/pkg-cli-vendor -maxdepth 1 -type f
/tmp/pkg-cli-vendor/index.toml
/tmp/pkg-cli-vendor/saqima.lock
/tmp/pkg-cli-vendor/vendor.json

$ saq package bundle --manifest math/saqima.toml \
    --registry registry.toml --output bundled.toml
$ saq package sign --registry bundled.toml --key publisher.key \
    --publisher alice --output registry.signed.toml
# vendor then writes:
# vendor/packages/math-1.2.0/files/src/lib.sqi

$ saq package resolve examples/saqima.toml --offline \
    --vendor /tmp/pkg-cli-vendor --cache-dir /tmp/pkg-cli-cache \
    --output /tmp/pkg-cli-offline.lock --require-signature
package cache: offline vendor=/tmp/pkg-cli-vendor packages=3 signed=3
resolved 3 package(s)
...
```

`VendorBundle::load` verifies:

- every locked package exists in the vendor index;
- vendor index and lockfile contain exactly the same package set;
- checksums and source hashes agree where both are present;
- every publisher signature is valid when required;
- `vendor.json` records the canonical lockfile hash and package counts.

A missing, unsigned, tampered or mismatched vendor package is rejected.

### Evidence

```text
$ cargo test -p saqima-package --quiet
running 31 tests
...............................
test result: ok. 31 passed

$ cargo test -p saqima-registry --quiet
running 5 tests
.....
test result: ok. 5 passed

$ cargo test -p saqima-cli --quiet package_
running 3 tests
...
test result: ok. 3 passed
```

Coverage:

- `signs_and_verifies_a_package`
- `rejects_tampered_metadata_and_signatures`
- `unsigned_is_only_allowed_when_not_required`
- `rejects_bad_algorithms_and_encodings`
- `private_key_roundtrip_preserves_public_identity`
- `deterministic_key_is_stable`
- `lockfiles_and_graphs_persist_across_reopen`
- `cache_keys_change_with_inputs_and_records_reject_corruption`
- `stores_and_loads_package_metadata`
- `vendor_bundle_supports_offline_verified_resolution`
- `vendor_rejects_unsigned_missing_or_tampered_packages`
- `vendor_bundle_detects_tampered_files`
- `vendor_detects_tampered_source_files_and_rejects_path_traversal`
- `publishes_signed_packages_and_rejects_duplicates`
- `rejects_unsigned_and_tampered_publishes`
- `dev_policy_can_allow_unsigned_publishes`
- `client_publishes_signed_package_and_fetches_verified_index`
- `package_signing_vendoring_and_cache_cli_roundtrip`
- `package_bundle_vendors_source_files`

`scripts/check.sh` adds a signing/vendor/cache smoke test: it generates a key,
signs the example registry, verifies it, rejects unsigned and tampered indexes,
checks resolve/graph cache miss→hit, vendors, resolves offline and prints cache
stats.

The vendor smoke also covers embedded source snapshots: `package bundle`
collects `saqima.toml` and `.sqi` files into signed metadata, and `package
vendor` writes them under `packages/<name>-<version>/files/`. The bundle test
asserts the deposited source, and the cache tests reject a tampered source file
and a `../escape.sqi` path.

Limitations: vendor v0 carries package metadata, optional embedded source
snapshots and the lockfile, not binary artifacts; registry blob transport is
future work. Publisher
keys are embedded in the signature (trust-on-first-use) rather than pinned to a
registry account, and provenance/key revocation are not implemented. The package
cache is metadata-only; compiled artifacts remain in the Global Manager CAS.

## 4ak. Cross-compiler-version ABI conformance

ABI descriptors now carry independent version ranges and a compiler version:

```text
abi_version + abi_minor
interface_format_version + interface_format_minor
artifact_format_version
language_edition
compiler_version
compiler_fingerprint
```

`AbiHost` declares what the loader understands. Admission rules:

- module ABI major must match; artifact minor must be `<=` host minor;
- interface format major must match; artifact minor must be `<=` host minor;
- artifact container format must not be newer than the host;
- language edition must be supported;
- target triple, endianness, pointer width and CPU features must match;
- runtime capabilities and dependencies must be available;
- async operations need complete poll/cancel/destroy symbols;
- effect operations need a stable symbol/convention and their runtime capability;
- generic dictionary shims must match the host layout revision and use a stable
  convention;
- **different compiler fingerprints may share only stable symbols**. Any
  `SaqimaInternal` export across compilers is rejected.

The current source check remains:

```text
$ saq abi examples/hello.sqi --check
...
compatibility: ok (cross-compiler: false)

$ saq abi examples/hello.sqi --check --manifest-output /tmp/abi.json
...
artifact manifest: /tmp/abi.json
```

### Versioned fixtures

```text
crates/saqima-abi/fixtures/
  v1-stable.json          compiler 0.0.9, stable C export `old_add`
  v1-internal.json        cross-compiler internal export
  v1-minor1-future.json   module ABI 1.1 against host 1.0
  v2-major.json           module ABI 2.0
  v1-conformance.json     old-compiler async + effect + dictionary layout 1
  v2-dictionary-layout.json  future dictionary layout 2
```

The fixture matrix asserts expected admission for every stored version:

| Fixture | Expected |
|---|---|
| `v1-stable` | compatible, cross-compiler |
| `v1-internal` | rejected: internal export across compilers |
| `v1-minor1-future` | rejected: module ABI minor newer than host |
| `v2-major` | rejected: module ABI major mismatch |
| `v1-conformance` | compatible: async/effect/dictionary contracts |
| `v2-dictionary-layout` | rejected: dictionary layout 2 vs host 1 |

A stored old artifact is checked against the current host:

```text
$ saq abi-check /tmp/saqima-check-abi-old.json
artifact: demo.simple compiler=0.0.9 abi=1.0 interface=1.0
          artifact_format=1 edition=2026
host: compiler=saqc 0.1.0 (aarch64-apple-darwin) abi=1.0 interface=1.0
  module-abi-major: ok (artifact 1, host 1)
  module-abi-minor: ok (artifact 1.0, host 1.0)
  interface-format-major: ok (artifact 1, host 1)
  interface-format-minor: ok (artifact 1.0, host 1.0)
  artifact-format: ok (artifact 1, host 1)
  language-edition: ok (artifact `2026`)
  target-triple: ok (artifact `aarch64-apple-darwin`, host ...)
  target-endianness: ok (artifact Little, host Little)
  pointer-width: ok (artifact Bits64, host Bits64)
  cpu-features: ok (all artifact features are available)
  runtime-capabilities: ok (all runtime capabilities are available)
  dependencies: ok (all dependencies are available)
  async-handle-abi: ok (poll/cancel/destroy symbols are complete)
  effect-abi: ok (1 effect operation(s) are stable)
  generic-dictionary-abi: ok (1 dictionary shim(s) match layout 1)
  stable-boundary: ok (cross-compiler artifact exports only stable symbols)
compatibility: ok (cross-compiler: true)
```

A future dictionary layout is rejected instead of guessed:

```text
$ saq abi-check crates/saqima-abi/fixtures/v2-dictionary-layout.json
...
incompatible: generic dictionary layout 2 is incompatible with host layout 1
Error: ABI compatibility check failed
```

A major mismatch is rejected:

```text
$ saq abi-check /tmp/saqima-check-abi-bad.json
...
incompatible: module ABI version 2 is incompatible with host ABI version 1
Error: ABI compatibility check failed
```

### Real cross-version link/run

`cross_compiler_stable_abi_fixture_links_and_runs`:

1. checks the old `v1-stable` descriptor against `AbiHost::current()` and
   requires `compatible == true` and `cross_compiler == true`;
2. compiles a current source module:

```saqima
module demo.cross;
#[ffi(C)]
extern "C" fn old_add(a: i32, b: i32) -> i32;
fn main() -> i32 { old_add(40, 2) }
```

3. writes an LLVM-IR artifact for the old compiler's `old_add` and links it
   with the current module through `link_llvm_ir`;
4. runs the executable and asserts exit code `42`;
5. links the same current module against an artifact that defines
   `missing_add` instead of `old_add`, and asserts the link fails.

This is a real old-artifact/current-module link and run, not only a descriptor
comparison.

### Evidence

```text
$ cargo test -p saqima-abi --quiet
running 12 tests
............
test result: ok. 12 passed

$ cargo test -p saqima-driver --quiet cross_compiler_stable
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-cli --quiet abi_check_cli
running 1 test
.
test result: ok. 1 passed

$ cargo test --workspace --quiet
tests=520
```

Coverage:

- `cross_compiler_stable_fixture_is_accepted`
- `older_minor_and_artifact_formats_are_backward_compatible`
- `cross_compiler_internal_exports_are_rejected`
- `newer_minor_and_major_versions_are_rejected`
- `artifact_language_and_layout_mismatches_are_rejected`
- `interface_and_artifact_versions_are_checked_independently`
- `cross_version_dependency_and_runtime_capabilities_are_required`
- `cross_compiler_stable_abi_fixture_links_and_runs`
- `abi_check_cli_accepts_stable_cross_compiler_and_rejects_major_mismatch`

`scripts/check.sh` emits a current manifest, rewrites its compiler version to
`0.0.9`, checks cross-compiler acceptance, then mutates `abi_version` to 2 and
requires rejection.

Limitations: cross-version **type checking** of old `.smi` metadata, async
handle conformance across compiler versions, effect/generic dictionary ABI
conformance, Windows target ABI and a full multi-version conformance matrix are
still pending. Dependency ABI hashes are represented by dependency names in the
descriptor rather than a populated digest map.

### Conformance-matrix evidence

```text
$ cargo test -p saqima-abi --quiet
running 15 tests
...............
test result: ok. 15 passed
```

Coverage:

- `versioned_fixture_matrix_has_expected_outcomes`
- `conformance_matrix_accepts_async_effect_and_dictionary_artifacts`
- `conformance_matrix_rejects_future_and_incomplete_contracts`
- `async_operations_need_a_complete_handle_protocol`
- `cross_compiler_stable_fixture_is_accepted`
- `cross_compiler_internal_exports_are_rejected`
- `newer_minor_and_major_versions_are_rejected`

The driver also emits the new records from source:

- `abi_descriptor_records_effect_operations_and_generic_dictionaries` compiles
  a trait/effect module, asserts `effect_operations` and
  `generic_dictionaries`, and requires `effect-abi` and
  `generic-dictionary-abi` checks to pass.
- `check_produces_interface_and_abi` asserts the async/effect records for the
  fallback module.

```text
$ cargo test -p saqima-driver --quiet abi_descriptor_records
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-driver --quiet check_produces_interface_and_abi
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-cli --quiet abi_check_cli_accepts_async
running 1 test
.
test result: ok. 1 passed
```

`scripts/check.sh` runs `abi-check` on `v1-conformance.json` and requires both
new rules to print `ok`, then requires `v2-dictionary-layout.json` to fail.

Limitations: the matrix validates metadata/contracts, not a produced binary that
implements the async/effect/dictionary symbols; Windows target ABI and
per-architecture run conformance remain pending.

## 4al. Method-bearing disjoint trait impls

Method keys now include the impl self type instead of only the head type:

```text
Thing::show                 (non-generic self type)
Wrapper<i32>::show          (concrete disjoint impl)
Wrapper<T>::show            (generic impl pattern)
```

Registration, call resolution, vtables, effect handler tables and project
exports all use the same key shape.

### Resolution

`lookup_method` searches for:

1. an exact impl self-type match (`Wrapper<i32>::show`);
2. otherwise a generic pattern key whose self type unifies with the receiver
   (`Wrapper<T>::show` with `T = i32`).

This preserves generic method monomorphization. Vtable generation uses the same
exact-then-generic lookup and reads method bodies by name from either local
methods or imported method bodies.

### Positive: static and dynamic dispatch

`examples/disjoint_impls.sqi`:

```saqima
trait Show { fn show(&self) -> i32; }
struct Wrapper<T> { value: T }

impl Show for Wrapper<i32> {
    fn show(&self) -> i32 { self.value }
}
impl Show for Wrapper<bool> {
    fn show(&self) -> i32 { if self.value { 2 } else { 0 } }
}

fn read(value: &dyn Show) -> i32 { value.show() }

fn main() -> i32 {
    let number = Wrapper { value: 40 };
    let flag = Wrapper { value: true };
    read(&number) + read(&flag)
}
```

```text
$ saq build examples/disjoint_impls.sqi --optimization release \
    --root /tmp/saq-disjoint-root --output /tmp/saq-disjoint
...
output: /tmp/saq-disjoint
$ /tmp/saq-disjoint; echo $?
42
```

The IR contains separate vtable entries:

```text
@vtable.Show.Wrapper_i32 = ... @saq_example_disjoint_Wrapper_i32___show
@vtable.Show.Wrapper_bool = ... @saq_example_disjoint_Wrapper_bool___show
```

Static calls and `&dyn Show` calls both pass codegen tests. A multi-module
project test builds the same disjoint impls in `lib.sqi`, links from `app.sqi`
and runs the executable.

### Negative: overlapping impls

Overlap is still governed by coherence (`SAQ1031`), independent of method keys:

```text
impl<T> Show for Wrapper<T> { fn show(&self) -> i32 { 1 } }
impl Show for Wrapper<i32> { fn show(&self) -> i32 { 2 } }
```

```text
$ saq check /tmp/saqima-check-overlap-method.sqi
Error[SAQ1031]: conflicting implementations of `Show` for `Wrapper<i32>`
                (previous implementation in module `demo`)
```

Duplicate methods for the *same* impl self type still produce `SAQ1002`.

### Evidence

```text
$ cargo test -p saqima-typeck --quiet disjoint
running 5 tests
.....
test result: ok. 5 passed

$ cargo test -p saqima-codegen-llvm --quiet disjoint_concrete
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-driver --quiet disjoint_impls_in_a_project
running 1 test
.
test result: ok. 1 passed

$ cargo test --workspace --quiet
tests=526
```

Coverage:

- `accepts_disjoint_method_bearing_impls`
- `rejects_overlapping_method_bearing_impls`
- `rejects_duplicate_methods_on_the_same_self_type`
- `compiles_method_bearing_disjoint_concrete_impls_statically`
- `compiles_method_bearing_disjoint_concrete_impls_dynamically`
- `builds_and_runs_method_bearing_disjoint_impls_in_a_project`

`scripts/check.sh` builds `examples/disjoint_impls.sqi`, asserts exit 42, and
asserts a method-bearing generic/concrete overlap reports `SAQ1031`.

Limitations: method keys use the type's display form; there is no user-facing
method namespace or specialization. A generic impl and a concrete impl for the
same self type remain overlapping and are rejected. Method visibility and
cross-module exported method bodies still follow the existing public-method
rules.

## 4am. Cross-version `.smi` interface type checking

`.smi` files now use a versioned envelope:

```text
schema_version
format_version + format_minor
module_abi_version + module_abi_minor
language_edition
producer_version
runtime_abi_requirements
interface_hash
interface
```

Decoding validates envelope/interface metadata agreement and recomputes the
interface hash. The compatibility gate rejects:

- unknown schema;
- format or module ABI major mismatch;
- future format/ABI minor;
- unsupported language edition;
- missing runtime capability;
- mismatched stored interface hash.

Older minors are accepted. The gate runs before signatures are parsed.

### Positive cross-version import

Fixture `crates/saqima-interface/fixtures/old-lib.smi.json` was produced by a
`0.0.9` producer. It declares `Point`, `add`, and `origin`. A current source file
imports and typechecks against it:

```text
$ saq interface-check \
    crates/saqima-interface/fixtures/old-lib.smi.json \
    /tmp/saqima-check-iface-app.sqi
interface: lib producer=0.0.9 format=1.0 module_abi=1.0
  interface-format-major: ok (artifact 1, host 1)
  interface-format-minor: ok (artifact 1.0, host 1.0)
  module-abi-major: ok (artifact 1, host 1)
  module-abi-minor: ok (artifact 1.0, host 1.0)
  language-edition: ok (artifact `2026`)
  runtime-capabilities: ok (all runtime capabilities are available)
typecheck: ok (cross-version: true)
```

The consumer uses the imported struct field and function return type:

```saqima
import lib;
fn main() -> i32 {
    let point = origin();
    add(point.x, 2)
}
```

No producer AST or typed program is read; the exported function/struct surface is
converted to `Externals` and typechecked normally.

### Negative gate

```text
$ saq interface-check \
    crates/saqima-interface/fixtures/future-format-minor.smi.json \
    /tmp/saqima-check-iface-app.sqi
...
incompatible: interface format minor 1 is newer than host 0
Error: interface artifact is incompatible with the host
```

### Negative imported typecheck

```text
$ cat /tmp/saqima-check-iface-bad.sqi
module app;
import lib;
fn main() -> i32 { add(true, 2) }

$ saq interface-check old-lib.smi.json /tmp/saqima-check-iface-bad.sqi
Error[SAQ1004]: argument 1 of `add` expects `i32`, found `bool`
Error: cross-version interface typecheck failed
```

The CLI smoke (`scripts/check.sh`) asserts both negative cases and a current
artifact roundtrip:

```text
saq interface lib.sqi --artifact /tmp/saqima-check-current.smi
saq interface-check /tmp/saqima-check-current.smi app.sqi
typecheck: ok (cross-version: false)
```

### Evidence

```text
$ cargo test -p saqima-interface --quiet
running 14 tests
..............
test result: ok. 14 passed

$ cargo test -p saqima-driver --quiet cross_version_smi
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-cli --quiet interface_check_cli
running 2 tests
..
test result: ok. 2 passed

$ cargo test --workspace --quiet
tests=589
```

`old-trait-lib.smi.json` (producer `0.0.9`) declares `Point`, trait `Show`
with `show`/`label`, and effect `Telemetry` with `record`. The consumer defines
a local `impl Show for Local` and typechecks:

```saqima
fn describe<T: Show>(value: T) -> i32 { value.show() + value.label(1) }
fn emit() -> i32 !{Telemetry} { Telemetry.record("boot") }
```

```text
$ saq interface-check crates/saqima-interface/fixtures/old-trait-lib.smi.json \
    /tmp/saqima-check-iface-trait.sqi
...
typecheck: ok (cross-version: true)
```

A wrong trait arity (`value.show(1)`) fails with `SAQ1005`, and a wrong effect
argument type fails. Associated-type projections (`Self::Item`) and imported
impl records are not reconstructed yet.

Coverage:

- `versioned_fixtures_decode_and_gate_correctly`
- `roundtrips_and_validates_metadata_and_hash`
- `cross_version_minor_and_older_producer_are_compatible`
- `future_versions_editions_and_runtime_are_rejected`
- `cross_version_smi_interface_import_typechecks`
- `cross_version_smi_reconstructs_trait_and_effect_methods`
- `interface_check_cli_accepts_old_smi_and_rejects_future_or_bad_source`
- `interface_check_cli_reconstructs_trait_and_effect_methods`

### Binary encoding and signatures

`old-trait-lib.smi` is the binary (`SMI1`) form of the trait fixture. The driver
decodes it with `InterfaceArtifact::decode_binary` and typechecks the same
consumer. The codec bounds strings/collections and rejects bad magic,
truncation and trailing bytes.

Signed binary artifact:

```text
$ saq interface /tmp/smi-trait-lib.sqi --artifact /tmp/signed.smi --binary \
    --sign-key /tmp/smi-key --publisher alice
interface publisher: 68ffc602...
interface artifact: /tmp/signed.smi (binary)

$ saq interface-check /tmp/signed.smi /tmp/smi-trait-app.sqi --require-signature
...
typecheck: ok (cross-version: false)
```

Tampering the body makes the digest/signature check fail. Unsigned artifacts
are rejected when `--require-signature` is set.

```text
$ cargo test -p saqima-interface --quiet
running 14 tests
..............
test result: ok. 14 passed

$ cargo test -p saqima-driver --quiet binary_smi_fixture
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-cli --quiet interface_cli_writes_signed
running 1 test
.
test result: ok. 1 passed
```

Coverage additions:

- `binary_artifact_roundtrips_and_rejects_corruption`
- `binary_signed_artifact_verifies_and_rejects_tampering`
- `binary_smi_fixture_decodes_and_typechecks`
- `interface_cli_writes_signed_binary_artifacts_and_rejects_tampering`

### Publisher-bound interface signatures

`verify_signature_with_store` requires the artifact's publisher to exist in a
durable `PublisherStore`, the embedded key to be pinned to that account, and the
key to be active. Rotating the account key makes the old signature fail even
though the Ed25519 bytes are still valid.

```text
$ cargo test -p saqima-interface --quiet
running 15 tests
...............
test result: ok. 15 passed
```

`interface_signatures_require_a_trusted_active_publisher_key` covers unknown
publisher, unpinned key, accepted key, rotation and unsigned optional/required
handling.

Limitations: associated-type projections (`Self::Item`) and trait impl records
are not reconstructed from `.smi`; function-type/slice syntax is not parsed
back; the CLI does not expose `--publisher-store` for `interface-check` yet.
These remain on the P6 conformance roadmap.

## 4an. Worker bearer-token authentication

The manager can require a shared bearer token for the worker control plane:

```text
saq server --bind 127.0.0.1:18990 --db manager.db --cas cas \
  --worker-token demo-secret
saq worker --server http://127.0.0.1:18990 --endpoint http://worker \
  --capability demo --cpus 2 --memory-mb 2048 --token demo-secret --once
```

Protected endpoints: worker registration, worker list, worker heartbeat,
claim/claim-report, action start/heartbeat/complete. The token is compared in
constant time before any database mutation.

### Anonymous request

```text
$ saq worker --server http://127.0.0.1:18990 --endpoint http://anon --once
Error: HTTP status 401: {"error":{"code":"unauthorized",
  "message":"worker token is missing or invalid"}}
```

### Authenticated request

```text
$ saq worker --server http://127.0.0.1:18990 --endpoint http://auth \
    --capability demo --cpus 2 --memory-mb 2048 --once --token demo-secret
worker: 31756d45-... (state=idle, cpus=2, memory_mb=2048, sandbox=false,
        capabilities=[demo], lease=...)
worker idle
```

Without a configured `--worker-token`, the manager keeps the previous open
development behavior for existing tests and local use. `SAQIMA_WORKER_TOKEN`
sets the same value for the server and worker commands.

### Evidence

```text
$ cargo test -p saqima-server --quiet worker_control_plane
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-server --test remote_worker --quiet
running 4 tests
....
test result: ok. 4 passed
```

Coverage:

- `worker_control_plane_requires_the_configured_bearer_token`
- `worker_control_plane_rejects_anonymous_and_accepts_token_over_http`

`scripts/check.sh` starts its scheduler manager with `--worker-token
sched-secret`, asserts an anonymous worker exits non-zero with HTTP 401, and
runs the mismatch/match workers with `--token sched-secret`.

Limitations: one shared token, no rotation, per-worker identity, key expiry,
revocation or mTLS. Artifact CAS reads/writes are still separate from this
control-plane token.

## 4ao. Per-host quotas and live-pressure admission

Workers register a host identity; running actions are counted per host.
`--max-actions-per-host N` rejects a claim once that host already has `N`
running actions, even when the worker itself has spare declared capacity.

Worker heartbeats carry:

```json
{"load_percent": 250, "available_memory_mb": 8192}
```

`load_percent` is the host load average × 100. With `--enforce-pressure`, the
scheduler blocks a claim when:

- `load_percent >= worker.cpus * 100` (host load reaches the CPU budget), or
- an action's `min_memory_mb` exceeds `available_memory_mb`.

Pressure scheduling is opt-in because build hosts commonly run unrelated jobs.
The worker CLI samples `vm.loadavg`/`/proc/loadavg` and
`vm_stat`/`MemAvailable`; `--host` overrides the detected hostname.

```text
$ saq server ... --max-actions-per-host 1 --enforce-pressure
$ saq worker --server ... --host host-a --cpus 4 --memory-mb 4096 --once
worker: dfd8e8f0-... (state=idle, host=host-a, cpus=4, memory_mb=4096,
        sandbox=false, load=1021%, available_memory=6249MiB,
        capabilities=[demo], lease=...)
```

A second worker on `host-a` receives a blocked diagnostic with `quota 1` once
the first action is running. A worker on `host-b` is unaffected.

### Evidence

```text
$ cargo test -p saqima-db --quiet
running 17 tests
.................
test result: ok. 17 passed

$ cargo test -p saqima-server --quiet per_host_quota_and_live
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-server --test remote_worker --quiet
running 4 tests
....
test result: ok. 4 passed
```

Coverage:

- `per_host_quota_blocks_additional_running_actions`
- `live_pressure_blocks_admission_until_it_recovers`
- `per_host_quota_and_live_pressure_block_claims`

Limitations: pressure uses a host-wide load average and available-memory
snapshot; cgroup limits, disk I/O, per-action CPU time and priority preemption
are not implemented. Quotas count running action rows, not OS processes.

## 4ap. Publisher key pinning and revocation

The registry now pins Ed25519 publisher keys:

- first successful publish pins the embedded key (`pin_first_use`, default);
- a later package from the same publisher with another key is rejected;
- startup pins can be fixed with `--pin PUBLISHER=KEY`;
- `--revoke-publisher` / `--revoke-key` reject identities;
- `--registry-admin-token` protects live pin/revoke endpoints;
- `--publisher-store PATH` enables durable accounts, key rotation and a
  hash-chained transparency log.

### Durable accounts, rotation and transparency

`PublisherStore` persists accounts/keys/log atomically. Accepted publishes pin
the embedded key, later packages must use the pinned key, and verification uses
the pinned key rather than trusting the embedded one. `POST
/v1/publishers/{name}/rotate` retires active keys and pins the next generation.
`GET /v1/publisher-accounts` and `GET /v1/publishers/transparency` expose the
durable state; the log chains BLAKE3 payload hashes and is verified on read.

```text
$ saq registry --bind 127.0.0.1:18811 --index examples/registry.toml \
    --publisher-store /tmp/saqima-publisher-e2e/publishers.json \
    --registry-admin-token admin-secret
$ curl -X POST .../v1/publishers/alice/pin ... {"public_key":"1111..."}
$ curl .../v1/publisher-accounts
account_keys 1
$ curl .../v1/publishers/transparency
log_actions ['account-created', 'key-added']
```

### CLI evidence

```text
$ saq registry --index examples/registry.toml --bind 127.0.0.1:18992 \
    --no-pin-first-use --registry-admin-token admin-secret

$ saq package pin --registry-url http://127.0.0.1:18992 \
    --publisher alice --public-key abab...ab --admin-token admin-secret
pinned publisher `alice` to abab...ab

$ saq package pin --registry-url http://127.0.0.1:18992 \
    --publisher alice --public-key abab...ab
Error: http://127.0.0.1:18992/v1/publishers/alice/pin: status code 401

$ saq package revoke --registry-url http://127.0.0.1:18992 \
    --publisher mallory --admin-token admin-secret
revoked publisher `mallory`
registry: pinned=1 revoked_publishers=1 revoked_keys=0
```

### Publish policy tests

```text
$ cargo test -p saqima-registry --quiet
running 15 tests
...............
test result: ok. 15 passed

$ cargo test -p saqima-package --quiet publisher
running 5 tests
.....
test result: ok. 5 passed
```

Coverage:

- `publish_pins_the_first_key_and_rejects_key_changes`
- `revoked_publishers_and_keys_are_rejected`
- `admin_pin_and_revoke_require_a_token`
- `durable_publisher_store_pins_keys_and_survives_restart`
- `durable_revocation_blocks_later_publishes_and_is_logged`
- `durable_rotation_retires_the_old_key`
- `durable_store_rejects_unknown_publishers_when_first_use_is_disabled`
- `malformed_publisher_store_is_reported_at_startup`

The first test publishes with key A, then re-signs the same publisher with key B
and asserts HTTP 400 plus the pinned key in `GET /v1/publishers`. The second
checks revoked publisher and revoked key rejection. The third checks 401
without the admin token, successful pin with it, key-mismatch rejection, and
live revocation visibility.

Limitations: rotation retires the old key immediately (no overlap/grace
window); the transparency log is a local append-only file with no public mirror
or cross-registry distribution. Interface signatures still do not consult the
package publisher store.

## 4aq. Registry artifact blob transport

The registry now has a content-addressed blob store:

```text
PUT /v1/blobs/{blake3-hex}   raw bytes
GET /v1/blobs/{blake3-hex}
```

`PUT` rejects a body whose BLAKE3 digest differs from the path. Package
metadata may declare:

```text
artifacts[] { kind, target, abi, content_hash }
```

A publish that declares artifacts is rejected unless every blob is already
present. The artifact list is part of the signed package payload, so changing a
digest invalidates the signature.

### CLI transport

```text
$ saq registry --index examples/registry.toml --bind 127.0.0.1:18993
$ printf 'saqima-object-bytes' > /tmp/blob-input
$ saq package upload --registry-url http://127.0.0.1:18993 \
    --file /tmp/blob-input
uploaded 19 bytes as 93861fe94dc312c99c4693da8d5504d72e4093cfa9840d8186246e082d4e9df8

$ saq package download --registry-url http://127.0.0.1:18993 \
    --hash 93861fe9... --output /tmp/blob-output
downloaded 19 bytes to /tmp/blob-output
$ cmp /tmp/blob-input /tmp/blob-output && echo match
match

$ saq package download --registry-url http://127.0.0.1:18993 \
    --hash 0000... --output /tmp/blob-missing
Error: .../v1/blobs/0000...: status code 404
```

### Vendoring binaries

`saq package vendor --registry-url URL` downloads each declared artifact,
verifies its digest, and writes:

```text
vendor/packages/<name>-<version>/artifacts/<hash>
```

`VendorBundle::load` re-hashes vendored artifact files. A tampered or missing
declared artifact is rejected by `vendor_packages_with_blobs`.

### Evidence

```text
$ cargo test -p saqima-registry --quiet
running 10 tests
..........
test result: ok. 10 passed

$ cargo test -p saqima-package --quiet
running 32 tests
................................
test result: ok. 32 passed
```

### Target/optimization selection

`RegistryIndex::artifact_for(name, version, target, optimization)` scores exact
target/optimization matches above `any`/`default` fallbacks. The CLI exposes it:

```text
$ saq package artifacts --registry registry.toml --package math --version 1.2.0 \
    --target aarch64-apple-darwin --optimization release
artifact: kind=object target=aarch64-apple-darwin optimization=release abi=1.0
          hash=2222...
```

Coverage:

- `blob_store_roundtrips_and_rejects_tampering`
- `publish_requires_declared_artifact_blobs`
- `vendor_writes_and_verifies_binary_artifacts`
- `selects_artifacts_by_target_and_optimization`
- `package_artifacts_cli_selects_target_and_optimization`

Limitations: the blob store is in registry memory, has no GC/retention policy,
capability/quota or streaming limit. `package vendor` still downloads every
declared artifact; selecting a single artifact for the vendor download path is
not exposed yet. Binary artifacts without declared blobs still come from the
Global Manager CAS.

## 4ar. Client package reference reporting

Clients report package dependencies to the manager:

```text
POST   /v1/clients/{id}/packages
GET    /v1/clients/{id}/packages
DELETE /v1/clients/{id}/packages/{name}/{version}
GET    /v1/package-references
```

The row stores name/version/source plus optional source/interface hashes. Package
references are separate from artifact roots: deleting a client removes its
package rows, leases and pin roots; it never removes another client's reference.

### CLI evidence

```text
$ saq client register --server http://127.0.0.1:18994 \
    --path /tmp/refs-demo/repo --kind native
{ "client_id": "57cdae85-...", "lease_expires_at": ... }

$ saq client package-add --client-id 57cdae85-... --package math \
    --version 1.2.0 --source registry+test --source-hash 1111...1111
{ "client_id": "57cdae85-...", "name": "math", "version": "1.2.0",
  "source": "registry+test", "source_hash": "1111...1111", ... }

$ saq client package-list
math 1.2.0 clients=1

$ saq client package-remove --client-id 57cdae85-... \
    --package math --version 1.2.0
removed: true
$ saq client package-list
# empty
```

### Evidence

```text
$ cargo test -p saqima-db --quiet
running 18 tests
..................
test result: ok. 18 passed

$ cargo test -p saqima-server --quiet
running 17 tests
.................
test result: ok. 17 passed
```

Module references use `POST/GET/DELETE /v1/clients/{id}/modules` with
`content_hash`/`interface_hash`/`binary_hash`; `GET /v1/module-references`
aggregates clients per module. A second pass releases clients that stay suspect
past `--suspect-grace`:
package rows, pins/roots and leases are removed and the client becomes
`offline`. Coverage includes `suspect_clients_are_released_after_grace`.

Coverage:

- `client_package_references_are_counted_and_released`
- `client_package_references_are_reported_and_released`
- `suspect_clients_are_released_after_grace`
- `client_module_references_are_counted_and_released`
- `client_module_references_are_reported_and_released`

The server test registers a client, adds a package, checks aggregate usage,
rejects a bad hash, removes the reference, re-adds it, deletes the client, and
asserts the aggregate is empty.

Limitations: package references are metadata only; they do not trigger
source/binary fetching, module-level references, package-level GC or automatic
pin release beyond the existing client-owned roots.

## 4as. Scheduler priority classes

Queued actions carry `background`, `foreground` or `interactive` priority.
Claims sort by `priority DESC, created_at ASC`; a deduplicated action keeps the
highest priority requested by any waiter.

```text
$ saq build examples/hello.sqi --remote --server ... \
    --priority interactive
```

### Evidence

```text
$ cargo test -p saqima-db --quiet claims_follow_priority
running 1 test
.
test result: ok. 1 passed
```

The test queues background, foreground and interactive actions in that order and
asserts claims return interactive, foreground, background.

### Priority preemption

When no worker is idle and a queued action outranks a running one, the manager
sets `preempt_requested`; the worker heartbeat returns it, the worker kills the
`worker-exec` process group, and `POST /v1/actions/{key}/preempt` requeues the
action. Retried work keeps its original priority, so foreground work is claimed
before the lower-priority action resumes.

```text
$ cargo test -p saqima-db --quiet preemption_flags
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-server --quiet preemption_endpoint
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-worker --quiet cancel
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-cli --test remote_preemption --quiet
running 1 test
.
test result: ok. 1 passed; finished in 20.28s
```

The CLI integration test runs a real manager, worker and two `saq build`
processes. The background build is executing when the foreground build queues;
the worker reports `worker preempted:`, the background action has
`attempts >= 2` and ends `done`, and both binaries run and return 42. The child
primitive kills the whole process group and captures up to 1 MiB of partial
stdout/stderr.

Coverage:

- `preemption_flags_and_requeues_lower_priority_work`
- `preemption_endpoint_requeues_lower_priority_work`
- `captures_output_without_preemption`
- `cancellation_kills_a_long_child_and_keeps_partial_output`
- `priority_preemption_kills_and_requeues_a_running_background_build`

Limitations: preemption is cooperative at the worker heartbeat interval
(~500 ms), actions that never claim (pure clients) cannot be preempted, and a
killed build's partial work is discarded rather than resumed.

## 4at. Worker completion callbacks

Queued actions may carry `callback_url`. On completion or failure the manager
POSTs:

```json
{"action_key":"...","state":"done","worker_id":"...","attempts":1,
 "error":null,"finished_at":...,"priority":"foreground"}
```

Delivery uses a 2 s timeout, persists each attempt in `callback_outbox`, and
retries with 1s/2s/3s/4s backoff before marking the delivery failed after five
attempts. `callback_token` is sent as `Authorization: Bearer`. Pending rows
survive a manager restart, and a failed webhook never changes the stored action
or the completion response.

### Evidence

```text
$ cargo test -p saqima-server --quiet completion_callbacks
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-server --quiet callback_urls_must
running 1 test
.
test result: ok. 1 passed
```

The first test runs an HTTP callback that fails the first request and succeeds
on retry. The second rejects `file://` callback URLs and verifies completion
still succeeds when the callback host is unreachable. A third test captures the
Bearer header, then forces a delivery to an unreachable host and reopens the
manager, asserting the outbox still has a pending callback.

Limitations: callbacks use a per-action bearer token rather than request
signing; the outbox is SQLite-backed but has no admin UI/dead-letter replay, and
delivery ordering across actions is not guaranteed.

## 4au. Server configuration file and size limits

`server.toml` values are loaded over defaults; explicit CLI flags override them.
`--max-cache-bytes` makes `POST /v1/gc` purge trash until the CAS fits.
`--log-file` + `--max-log-bytes` rotate the manager log to `<name>.1`.

### Evidence

```text
$ cargo test -p saqima-server --quiet config_file_applies
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-server --quiet gc_enforces
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-cli --quiet rotating_log
running 1 test
.
test result: ok. 1 passed
```

`gc_enforces_max_cache_bytes` uploads two objects, sets a smaller limit, runs
`{"apply":true,"purge_trash":false}` and asserts `cas.total_size() <=` the
limit. `rotating_log_writer_rotates_at_the_configured_size` writes past the
limit and verifies the old file moved to `server.log.1` and the live file holds
only the last write.

`scripts/check.sh` starts a manager from a config file, checks `/health`, then
stops it.

Limitations: config-file values are only loaded at startup; cache enforcement
runs only during GC, not after every upload; log rotation replaces a single
`.1` file (no numbered history/compression), and stdout logging has no size
limit.

## 4aw. Structured-concurrency scopes and Send checking

`scope { ... }` is a lexical task scope. Spawned tasks are registered with the
scope and joined at block exit; explicit `await`/`cancel` remains valid because
task handles are reference-counted (owner + scope entry) and state destruction
is idempotent.

```saqima
async fn step() -> i32 {
    await yield_now();
    println_i32(7);
    1
}
async fn work() -> i32 {
    scope {
        let task = spawn(step());
        1
    }
}
```

```text
$ saq build examples/scope.sqi --optimization release \
    --root /tmp/scope-root --output /tmp/scope-bin
$ /tmp/scope-bin
7
$ echo $?
0
```

`7` is printed even though `task` is never explicitly awaited; without scope
joining, executor shutdown would cancel it at the yield point.

### Send checking

`spawn` requires every argument to be `Send`:

```text
async fn read(resource: &Resource) -> i32 { ... }
spawn(read(&resource))
Error[SAQ1055]: spawned task argument of type `&Resource` is not `Send`
```

Primitives, `String`, arrays of `Send`, `Task`, and structs/enums with `Send`
fields are accepted. Generic parameters need a `Send` bound. References, raw
pointers, function values and non-`Send` `dyn` values are rejected.

### Evidence

```text
$ cargo test -p saqima-codegen-llvm --quiet structured_scope
running 8 tests
........
test result: ok. 8 passed

$ cargo test -p saqima-typeck --quiet send_spawn
running 2 tests
..
test result: ok. 2 passed

$ cargo test --workspace --quiet
tests=589
```

Coverage:

- `structured_scope_joins_spawned_tasks`
- `structured_scope_returns_its_block_value`
- `structured_scope_parent_cancel_propagates`
- `structured_scope_parent_cancel_runs_drop_glue`
- `structured_scope_await_and_mid_suspension_cancel`
- `structured_scope_await_if_match_for`
- `structured_scope_cancel_inside_if`
- `structured_scope_cancel_inside_for`
- `rejects_non_send_spawn_arguments`
- `accepts_send_spawn_arguments_and_scopes`

`scripts/check.sh` builds `examples/scope.sqi`, runs it and asserts the scoped
task printed `7`.

Limitations: normal scope exit joins children; `await` inside scope bodies is
lowered and the scope handle persists across suspension points, and parent
cancellation while suspended cancels/reaps the children. `await` inside
`if`/`match`/array-`for` scope bodies is lowered with persisted branch/loop
state; non-array async iteration is still unsupported. `Send` is a conservative
syntactic/field check, not a full auto-trait/negative-impl system.

## 4ax. Server/client audit and hardening

This pass reviewed every server/client path in `draft/goal.md` and fixed the
lifecycle and reference-graph defects found by the audit.

Regression coverage added for:

- suspect grace measured from `suspect_at` rather than the last heartbeat;
- repo roots never expiring and pin-disable GC policy;
- artifact upsert preserving the action key/recompute cost and read tracking;
- WAL-safe `restore_artifact_hash` and shared-hash CAS retention;
- artifact target/optimization/compiler variants, dependency edges and reverse
  lookup;
- package artifact availability and `prepare` queueing;
- module reconciliation removing files deleted from a native repository;
- worker heartbeats extending action leases and expired leases rejecting
  completion;
- duplicate actions not adopting a callback token without a callback URL;
- body-size/config validation, monitor/metrics/dashboard fields and client
  digest verification;
- bounded sandbox log tails and log growth.

Evidence:

```text
$ cargo test -p saqima-db -p saqima-client -p saqima-server -p saqima-worker --lib
saqima-db:     37 passed
saqima-client:  5 passed
saqima-server: 39 passed
saqima-worker:  6 passed

$ cargo clippy -p saqima-db -p saqima-client -p saqima-server -p saqima-cli \
      -p saqima-worker --all-targets -- -D warnings
Finished `dev` profile ... (no warnings)
```

Offline fallback:

```text
$ saq build examples/hello.sqi --server http://127.0.0.1:1 ...
server unavailable (transport error: ... Connection refused); building locally
without shared cache
backend: llvm (clang)
cache: miss
$ ./hello; echo $?
42
```

Shared cache and variant metadata:

```text
$ saq build examples/hello.sqi --server http://127.0.0.1:18791 --root root-a
server cache: miss
server artifact: binary:aed975...
server root: 5dcc...
$ saq build examples/hello.sqi --server http://127.0.0.1:18791 --root root-b
server cache: hit (aed975...)
$ ./root-b-output; echo $?
42
$ curl /v1/artifacts/<binary>/variants
[{"target":"aarch64-apple-darwin","optimization":"release",
  "compiler_version":"saqc 0.1.0 (aarch64-apple-darwin)","abi_version":1,
  "interface_hash":"96ade0...","source_hash":"05d47d...","action_key":"49b637..."}]
```

Remote worker path:

```text
$ saq build ... --remote --server http://127.0.0.1:18792 \
      --require-capability sched --min-cpus 2 --min-memory-mb 1024 \
      --require-sandbox
remote action: queued (49b637...)
$ saq worker ... --capability sched --cpus 4 --memory-mb 4096 --sandbox --once
worker claim: 49b637... (attempt 1)
worker complete: 49b637... (bdd721...) state=done
$ ./remote-bin; echo $?
42
```

Client protocol:

```text
$ saq client register --server http://127.0.0.1:18790 --path .
{"client_id":"85a973ed-...","lease_expires_at":1796037314}
$ saq client heartbeat ... -> {"lease_expires_at":1796037314}
$ saq client package-add --package math --version 1.0.0 --target ...
$ saq client package-list ... -> "math 1.0.0 ... target=aarch64-apple-darwin"
$ saq client module-add --module demo.math --content-hash aaaa...
$ saq client module-list -> "demo.math clients=1"
$ curl /v1/monitor -> {"status":"ok","cas_bytes":0,"warnings":[], ...}
$ saq client remove ... -> removed: true
```

## 4ay. Download strategy, client capabilities and offline builds

The remaining draft-facing server/client gaps were implemented and covered:

```text
$ cargo test -p saqima-server --lib download_strategy
test tests::download_strategy_selects_the_expected_registry_artifacts ... ok
$ cargo test -p saqima-server --lib package_prepare_fetches_registry_artifacts_by_strategy
test tests::package_prepare_fetches_registry_artifacts_by_strategy ... ok
$ cargo test -p saqima-server --lib local_docker_mounts_are_scanned_by_the_manager
test tests::local_docker_mounts_are_scanned_by_the_manager ... ok
$ cargo test -p saqima-server --lib alert_webhook_receives_warning_and_recovery_once
test tests::alert_webhook_receives_warning_and_recovery_once ... ok
$ cargo test -p saqima-db --lib client_capabilities_and_mounts_roundtrip_and_release
test tests::client_capabilities_and_mounts_roundtrip_and_release ... ok
$ cargo test -p saqima-cli --bin saq offline_
test tests::offline_lockfile_build_uses_cached_package_sources ... ok
test tests::offline_vendor_project_build_stages_dependency_sources ... ok
```

Server download strategy:

```text
download_strategy = "host_platform"   # source_only | host_platform | all
POST /v1/clients/{id}/packages/math/1.0.0/prepare
  {"download_strategy":"host_platform","optimization":"release"}
-> {"state":"ready","downloaded":1,"selected":1,...}
```

The manager fetches declared registry artifacts into the CAS, records their
target/optimization/ABI variants and links binaries to source/interface
objects. `source_only` and `all` are selected in unit tests; the manual fetch
path is exercised against an in-process registry HTTP server.

Client capabilities and Docker mounts:

```text
$ saq client register --kind local-docker --sandbox docker \
    --mount /Users/me/project:/workspace --outbound-only
-> client registered; manager scans the host side of the mount
```

Offline project build from a signed vendor bundle or cached lockfile metadata:

```text
$ saq build ./offline-app --offline --vendor vendor
offline vendor: ... (packages=1, signed=0, artifacts=0)
offline dependencies: 1 package(s), 1 source file(s)
module codegen: ir reused=0 emitted=2 objects reused=0 compiled=2
$ ./offline-bin; echo $?
42

$ saq build ./offline-lock-app --offline --lockfile saqima.lock \
    --package-cache .saqima/package-cache
offline lockfile: ... (packages=1)
offline dependencies: 1 package(s), 1 source file(s)
```

Runtime logs and alerting:

```text
GET /v1/logs?limit=5&q=metrics&level=info -> request entries
alert_webhook <- {"status":"warning","warnings":["cache is over ..."]}
alert_webhook <- {"status":"ok","warnings":[]}
```

## 4az. Cost-aware GC, watermarks and 100-agent quotas

Cost-aware scoring and tenant enforcement are covered by:

```text
$ cargo test -p saqima-db --lib cost_aware_score
test tests::cost_aware_score_uses_reuse_network_and_rarity ... ok
$ cargo test -p saqima-db --lib client_usage
test tests::client_usage_counts_roots_references_and_projected_artifacts ... ok
$ cargo test -p saqima-server --lib watermark
test tests::watermark_targets_follow_soft_high_and_hard_limits ... ok
test tests::maintenance_applies_the_hard_cache_watermark ... ok
$ cargo test -p saqima-server --lib per_client_quotas
test tests::per_client_quotas_reject_excess_roots_and_report_usage ... ok
```

The score is `reuse_probability * (recompute + network_fetch + rarity) / bytes`;
recent access, recorded registry fetch cost, reverse dependency fan-in and
kind rarity all affect eviction order. Watermarks select the soft/high/hard
GC target from `max_cache_bytes`; maintenance measured a 1,200-byte CAS and
reduced it to at most 900 bytes with the hard watermark at 90%.

The 100-agent simulation is a single end-to-end server test:

```text
$ cargo test -p saqima-server --lib hundred_agents
test tests::hundred_agents_deduplicate_build_and_hit_shared_cache_with_quotas ... ok
```

It verifies:

- 100 clients concurrently queue the same ActionKey;
- exactly one action record exists with `waiters == 100`;
- one worker claim → one binary publication → one completion;
- all 100 clients hit `/v1/artifacts/by-action` successfully;
- all 100 tenants can root the shared artifact within quota;
- one tenant adding a second artifact receives `507 client_quota_exceeded`;
- final stats: `clients=100`, `artifacts=2`, `roots=100`,
  `pending_actions=0`.

## 4ba. Runtime cache and log limits

The web UI/API requirement is covered by a server test that changes both
limits without restarting the manager:

```text
$ cargo test -p saqima-server --lib runtime_config
test tests::runtime_config_updates_cache_and_log_limits ... ok
```

The test:

- reads `GET /v1/config` with both limits unset;
- applies `PUT /v1/config {"max_cache_bytes":10,"max_log_bytes":2048}`;
- confirms `GET /v1/monitor` and `GET /v1/config` expose the new values;
- publishes two 8-byte objects and runs `POST /v1/gc`, which reduces the CAS
  to at most 10 bytes using the runtime limit;
- clears both limits with `0`, restoring the unlimited state.

The same controls are present in the dashboard's **Runtime limits** form. The
CLI rotating writer reads the runtime log limit on every write, so a changed
`max_log_bytes` rotates the live file without a restart.

## 4bb. Vendor artifact filtering

`saq package vendor` now selects declared artifacts before downloading blobs:

```text
$ cargo test -p saqima-package --lib vendor_policy
test cache::tests::vendor_policy_filters_artifacts_by_platform_and_kind ... ok
```

The test builds a signed registry with host, foreign-platform and interface
artifacts. A `host_platform` policy vendors the host object plus the interface
and skips the foreign blob; a `source_only` policy vendors only the interface
artifact. CLI flags map to the same policy: `--download-strategy
source_only|host_platform|all`, `--target TRIPLE`, and `--optimization PROFILE`.

## 4bc. Default optimization and package target defaults

The manager now applies item 6/7 defaults when a package request omits them:

```text
$ cargo test -p saqima-server --lib default_optimization
test tests::default_optimization_applies_when_package_omits_profile ... ok
```

The test sets `default_optimization = "o3"` and
`default_compiler_version = "saqc test (host)"`, posts a package reference with
no target/optimization/compiler version, and verifies the stored record uses the
manager host triple, `o3`, and the concrete compiler fingerprint;
`GET /v1/config` reports both defaults. Package prepare falls back in the same
order: request, package reference, manager default.

## 4bd. Per-action maximum compiler threads

`ActionRequirements` now carries `max_threads` through the API, SQLite schema
14, scheduler admission and the worker child environment:

```text
$ cargo test -p saqima-common scheduling
test scheduling::tests::max_threads_is_a_worker_capacity_requirement ... ok
$ cargo test -p saqima-db --lib max_threads
test tests::max_threads_limits_claiming_workers_and_survives_roundtrip ... ok
$ cargo test -p saqima-server --lib worker_resources_gate
test tests::worker_resources_gate_action_admission_and_report_blocked_actions ... ok
$ cargo test -p saqima-cli --bin saq compiler_thread_limit
test tests::compiler_thread_limit_is_propagated_to_child_env ... ok
```

A non-zero `max_threads` requires a worker with at least that many CPUs; the
claim report explains the rejection. The DB merge keeps the largest requested
value, and the worker exports `SAQ_MAX_THREADS`, `RAYON_NUM_THREADS` and
`OMP_NUM_THREADS` to the compiler subprocess.

## 4be. Remote client inventory

Remote clients now serve an authenticated inventory endpoint:

```text
$ cargo test -p saqima-client --lib inventory_scan
test tests::inventory_scan_reports_modules_and_locked_packages ... ok
$ cargo test -p saqima-cli --bin saq inventory_endpoint
test tests::client_inventory_endpoint_requires_a_bearer_token ... ok
$ cargo test -p saqima-server --lib remote_inventory
test tests::remote_inventory_is_authenticated_and_reconciled ... ok
```

`saq client serve` exposes `GET /health` and `GET /v1/inventory`; the latter
requires `Authorization: Bearer <token>` when `--token` is set. The manager
sends `client_inventory_token`, parses the module/package payload, synchronizes
adds/removals, and renews the lease. A 404 falls back to the legacy health
probe; 401/403 is logged and does not renew.

Remaining explicit deferrals are TLS termination/mutual client auth, a
packaged agent SDK, and multi-package workspace resolution (docs/17 section F).

## 4bf. Real-process 10-client repository test

`scripts/e2e-10-clients.sh` starts a real manager and worker, creates ten
repositories containing the same `shared` module, and runs ten concurrent
`saq build --remote` commands. A fresh probe repository then verifies the
server cache without the worker.

```text
$ scripts/e2e-10-clients.sh
server action: state=done waiters=10 attempts=1
binary: all 10 executables identical and return 42
server stats after builds: {"active_leases":10,"artifacts":2,"clients":10,
  "module_references":10,"roots":11,...}
artifacts: [{"kind":"binary","state":"ready"},{"kind":"source","state":"ready"}]
module references after one delete: [{"module":"shared","clients":9}]
cache probe: server cache hit (client ...)
server stats after client deletes: {"active_leases":0,"clients":11,
  "module_references":0,"roots":1,...}
server stats after GC: {"artifacts":0,"clients":11,"module_references":0,
  "roots":0,"total_bytes":0,...}
PASS: 10 clients shared one compile, cache hit verified, deletion and GC
released all state.
```

The remaining one root before GC is the stopped worker's short result lease;
the GC expire pass removes it. `DELETE /v1/clients/{id}` marks clients offline
and releases their roots/references rather than deleting the client history row.
The worker result lease can be shortened with
`SAQ_WORKER_RESULT_LEASE_SECS` for deterministic tests.

## 5. Global Manager end-to-end

Server started with:

```bash
saq server --bind 127.0.0.1:17878 \
  --db /tmp/saqima/manager.db \
  --cas /tmp/saqima/cas
```

Transcript (abridged):

```text
GET /health
{"module_abi_version":1,"runtime_abi_version":1,"service":"saqima-global-manager","status":"ok","version":"0.1.0"}

POST /v1/clients
{"client_id":"baf39a60-...","lease_expires_at":1795931274}

POST /v1/clients/{id}/heartbeat
{"lease_expires_at":1795931274}

PUT /v1/artifacts/76ab...?kind=source&recompute_cost_ms=7
{"content_hash":"76ab...","size":289}

GET /v1/artifacts/76ab.../meta
{"id":"source:76ab...","kind":"source","size":289,"state":"ready","recompute_cost_ms":7,...}

GET /v1/artifacts/76ab...
<289 bytes>  -> FETCH_OK (cmp with source)

POST /v1/roots  {"kind":"pin",...}
{"root_id":"012de764-...","expires_at":0}

POST /v1/gc  {"apply":true}
{"candidates":0,"trashed":0,...}

DELETE /v1/roots/{id}
{"removed":true}

POST /v1/gc  {"apply":true,"purge_trash":false}
{"candidates":1,"trashed":1,...}

GET /v1/stats
{"clients":1,"active_leases":1,"artifacts":1,"trash_artifacts":1,"roots":0,...}
```

This proves the core loop:

1. a client registers and receives a lease;
2. an artifact is published and hash-verified;
3. a pin root protects it from GC;
4. removing the root makes it collectable;
5. GC moves it to trash without deleting it immediately.

### Shared compiler cache

With the server running:

```text
$ saq build examples/hello.sqi --root cacheA --server http://127.0.0.1:17879 \
      --output hello1 --run
server cache: miss
cache: miss
server artifact: binary:5cba7366...
server root: a1d534a6...
exit code: 42

$ saq build examples/hello.sqi --root cacheB --server http://127.0.0.1:17879 \
      --output hello2 --run
server cache: hit (5cba7366...)
exit code: 42
```

The second build uses a different local cache root, so the hit can only come
from the Global Manager. This is the "build once, share everywhere" loop.

Package resolution is also end-to-end:

```text
$ saq package resolve examples/saqima.toml \
      --registry examples/registry.toml --output /tmp/saqima.lock
resolved 3 package(s)
  core 1.0.0
  math 1.2.0
  network 2.0.0
```

The registry service is runnable and publishable:

```text
$ saq registry --index examples/registry.toml --bind 127.0.0.1:17881
GET /health -> {"service":"saqima-registry","status":"ok"}
GET /v1/packages/math/1.2.0 -> {name:"math",version:"1.2.0",...}
POST /v1/packages {name:"extra",version:"1.0.0",...} -> 201 Created
```

## 6. Link and documentation checks

```text
37 markdown files checked
all relative links resolve
27 workspace crates
~61,700 lines of Rust
```

## 7. What this does not prove

- explicit lifetime parameters/labels, higher-ranked lifetimes and two-phase
  borrows;
- supertrait upcasting beyond the declared closure;
- answer-type polymorphism, continuations that escape their handle, nested
  multi-shot fibers for different effects, and a stable cross-version
  continuation protocol;
- structured-concurrency scopes, `Send` checking, user-defined async
  destructors, panic propagation and resuming a fiber on another thread/task;
- linker-version-sensitive link caching (the link key covers object identities,
  codegen options and compiler version, but not the external linker version),
  and GC for relocatable bundles;
- a fully independent canonical IR type system (`IrProgram` shares `Ty`,
  layout and signature types with `saqima-typeck`);
- priority preemption and push/callback notifications;
- cross-compiler-version ABI conformance.

Those are tracked in [`14-roadmap.md`](14-roadmap.md) and
[`16-open-decisions.md`](16-open-decisions.md).

## 4bf. Process model, cancellation and exit status

`process { ... }` is a structured process scope. `process_spawn` registers a
child with the runtime's current scope. Spawned tasks capture that scope,
retain it, and restore it around every poll, so a task that migrates to another
executor worker still sees the same lexical process scope. Block exit marks the
scope closed, sends SIGTERM, waits up to 250 ms, then SIGKILL and reaps; the
scope memory stays alive until all capturing tasks release it. A child spawned
after closure is cancelled immediately. Handles are reference-counted between
the user and the scope, so `free` is safe before or after exit. Codegen also
closes active process scopes before an early `return`.

New builtins:

```text
process_cancel(handle, grace_ms) -> i32
process_kill(handle) -> i32
process_exit_code(handle) -> i32
process_termination_signal(handle) -> i32
process_is_running(handle) -> bool
```

`exit_code` is `-1` while running or after a signal; `termination_signal` is
`0` for a normal exit, the signal number for a signaled child, and `-1` while
running. Invalid handles return `-1`/`false`.

```text
$ saq build /tmp/projproc --optimization debug \
      --root /tmp/projproc/cache --output /tmp/projproc/app
...
output: /tmp/projproc/app
$ /tmp/projproc/app; echo $?
42
```

The project spawns `/usr/bin/false` (exit 1), cancels `/bin/sleep 5`, checks
signal/status values and exits a process scope containing another sleeper.

```text
$ cargo test -p saqima-codegen-llvm --quiet process_lifecycle
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-codegen-llvm --quiet process_scope_terminates
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-driver --quiet builds_and_runs_process_cancel
running 1 test
.
test result: ok. 1 passed  (child pid gone at scope exit)

$ cargo test -p saqima-typeck --quiet process_scope
running 1 test
.
test result: ok. 1 passed
```

### Process effect

Every process builtin and `std.process` wrapper requires `!{Process}`. The
checker reports `SAQ1035` once per function, applies the rule to private
functions too, and propagates the effect through wrapper calls.

```text
$ cargo test -p saqima-typeck --quiet without_the_process
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-driver --quiet rejects_process_wrapper
running 1 test
.
test result: ok. 1 passed
```

`process_try_wait_into` takes the same path; the source check emits:

```text
Error[SAQ1035]: process operations require `!{Process}` on the enclosing function
```

### Argv vectors, cwd, environment and stderr

```text
process_spawn_argv(program, args, cwd, env) -> u64
process_try_read_stderr_line(handle) -> i32
process_stderr_line(handle) -> String
```

`args` and `env` are newline-separated vectors; each argument line preserves
spaces. A non-empty `env` replaces the environment but automatically inherits
`PATH` unless `PATH=...` is supplied. For arbitrary entries (including literal
newlines), `new_process_vector()`/`ProcessVector::push` build a length-prefixed
vector consumed by `process_spawn_vectors`; each entry is `u32 length + bytes`.
stderr has its own nonblocking pipe and line buffer.

The project test spawns:

- `printf("[%s]", "a b")` to prove exact argv splitting;
- `/bin/sh -c "echo boom >&2"` to read stderr;
- `/bin/pwd` with cwd `/`;
- `/usr/bin/env` with `SAQ_PROCESS_TEST=works`;
- a missing program, expecting exit status 127.

A second project test builds an argv vector whose single entry contains
`line1\nline2`, verifies printf preserved it as one argument across two output
lines, and checks that an environment vector with only `SAQ_VECTOR_ENV=works`
still exposes `PATH` and returns 42.

```text
$ cargo test -p saqima-driver --quiet builds_and_runs_process_argv
running 1 test
.
test result: ok. 1 passed
```

Coverage: `process_lifecycle_reports_exit_codes_and_signals`,
`process_scope_terminates_and_reaps_children_at_block_exit`,
`process_scope_follows_tasks_and_reaps_late_children`,
`process_scope_cleans_up_on_early_return`,
`builds_and_runs_process_cancel_scope_and_exit_status`,
`builds_and_runs_process_argv_env_cwd_and_stderr`,
`builds_and_runs_process_vectors_with_newlines_and_path`,
`accepts_process_scope_and_lifecycle_builtins`,
`rejects_invalid_process_builtin_arguments`,
`rejects_process_builtins_without_the_process_effect`,
`rejects_process_wrapper_calls_without_the_process_effect`.

Limitations: ProcessVector entries cannot contain an embedded NUL because
Saqima strings are NUL-terminated; environment replacement is a `KEY=VALUE`
vector and only PATH is inherited automatically.


## 4bg. WinDbg async/process pretty printers

`crates/saqima-dbg/windbg/` contains:

- `saqima.natvis`: `async.*` state/flags/result/children, `Child` handle and
  `saq_process` pid/state/status/signal/refs summaries;
- `saqima.js`: `!saqima_state <task>` and `!saqima_process <child-or-handle>`
  function aliases;
- `README.md`: `.natvis`/`.scriptload` loading and usage.

```text
0:000> .scriptload C:\saqima\crates\saqima-dbg\windbg\saqima.js
0:000> !saqima_state task
Saqima async state=2 flags=1 result=0 children=[0x...]
0:000> !saqima_process child
Saqima process pid=8124 state=running status=0 signal=0 refs=1 user_freed=0
```

### Evidence

```text
$ cargo test -p saqima-dbg --quiet windbg
running 1 test
.
test result: ok. 1 passed

$ node --check crates/saqima-dbg/windbg/saqima.js
node_check=0

$ python3 -c "import xml.etree.ElementTree as ET; ET.parse('crates/saqima-dbg/windbg/saqima.natvis')"
natvis_xml=ok
```

The Rust test checks the JS aliases and fields, balanced delimiters/strings,
NatVis types and optional children, and README commands. Actual WinDbg execution
requires a Windows target with `--debug-format pdb`.

Limitations: the process summary requires the runtime `saq_process` type from a
PDB build; `Child` member metadata is shallow, so pass a raw handle if the
wrapper cannot be inspected.

## 4bh. Reactor/timer runtime and real `std.math`

Reactor readiness:

```text
tcp_stream_wait_readable(handle, millis) -> 1 ready / 0 timeout / -1 invalid
tcp_stream_wait_writable(handle, millis)
unix_stream_wait_readable / wait_writable
```

They use `poll(2)` with `POLLIN`/`POLLOUT` (plus HUP/ERR) and are exposed as
`TcpStream::wait_readable/wait_writable` and Unix equivalents. The timer
primitive `timer_sleep_ms(millis)` clamps the duration and uses `nanosleep`.

`std.math` is a real module now:

- Rust: `crates/saqima-std/src/math.rs` (`gcd`, `lcm`, `is_prime`, `clamp`);
- Saqima: `libs/saqima-std/src/math.sqi` (`gcd`, `is_prime`, `clamp`, `abs`).

### Evidence

```text
$ cargo test -p saqima-codegen-llvm --quiet timer_primitive
running 1 test
.
test result: ok. 1 passed  (elapsed >= 100 ms for a 120 ms timer)

$ cargo test -p saqima-driver --quiet builds_and_runs_tcp_reactor
running 1 test
.
test result: ok. 1 passed  (no-data timeout, writable, readable, line read)

$ cargo test -p saqima-driver --quiet builds_and_runs_std_math
running 1 test
.
test result: ok. 1 passed  (gcd/prime/clamp/abs return 42)

$ cargo test -p saqima-std --quiet
running 2 tests
..
test result: ok. 2 passed
```

Limitations: the reactor covers TCP/Unix stream readiness; UDP/files/process
readiness use their existing polling helpers. `timer_sleep_ms` is async-only
and always parks the task on the timer queue (see 4bp/4bu); synchronous calls
are rejected. Async `sleep_ns` remains clock-polling. Panic strategy is
covered in 4bi and the allocator interface in 4bj.

## 4bi. Panic strategy: unwind and abort

`saq build/run --panic unwind|abort` maps to `CodegenOptions.panic_abort`.

- `unwind` (default): `panic("msg")` calls `saq_panic`, which longjmps to the
  active guard. Sync main uses `saq_panic_guard`/`_void`; async main uses
  `saq_panic_guard_async_i32`/`_void`; worker tasks use `task_poll_guarded`.
  Panics in spawned tasks set a process-wide flag and make main exit 101.
- `abort`: calls `saq_panic_abort`; stderr gets `panic: msg` and the process
  aborts with SIGABRT.

### Evidence

```text
$ saq build --help | grep -A1 -- --panic
--panic <PANIC>
    Panic strategy: unwind (exit 101) or abort (SIGABRT)

$ saq build /tmp/panic.sqi --panic unwind ... && /tmp/panic-unwind
unwind=101
panic: cli-boom

$ saq build /tmp/panic.sqi --panic abort ... && /tmp/panic-abort
abort=134
panic: cli-boom

$ cargo test -p saqima-codegen-llvm --quiet compiles_assertions_and_panic
running 1 test
.
test result: ok. 1 passed
```

The test covers: normal assert/no panic, sync unwind exit 101, sync abort
SIGABRT, async-main panic exit 101, and a panic inside a spawned worker task
propagating to exit 101.

Assertions use the same strategy: `assert`/`assert_eq_i32` call `saq_panic`
or `saq_panic_abort` with `assertion failed`. The test also covers an
assertion failing inside a spawned task and propagating to exit 101.

Limitations: unwinding is implemented with `setjmp`/`longjmp` at process/task
boundaries, not a resumable language-level `catch`.

## 4bj. Allocator interface: modes, tracking, failure injection and arenas

`saq build/run` accepts:

```text
--allocator system|tracking
--allocator-fail-after N
```

`CodegenOptions.allocator` carries the selection into the generated main
wrapper, which calls `saq_allocator_configure(mode, fail_after)` before the
entry point. Language builtins:

```text
alloc(size) -> u64
dealloc(handle)
realloc(handle, size) -> u64
ptr_store_i32(handle, value)
ptr_load_i32(handle) -> i32
allocator_live_bytes() -> i64
allocator_live_count() -> i64
arena_new() / arena_alloc(arena, size) / arena_used_bytes(arena)
arena_reset(arena) / arena_free(arena)
```

System mode delegates to `malloc`/`free`/`realloc` and reports zero live
counters. Tracking mode stores an allocation header, counts live bytes and
allocations, and aborts on invalid/double frees. `fail_after = N` allows the
first `N` allocation calls and returns `0` for subsequent calls. Custom
allocators register through `saq_allocator_set_hooks`.

### Evidence

```text
$ saq build --help | grep -A3 -- '--allocator'
      --allocator <ALLOCATOR>
          Allocator: system or tracking

          Possible values:
      --allocator-fail-after <ALLOCATOR_FAIL_AFTER>
          Fail allocation calls at or after this zero-based index (testing)

$ saq build /tmp/alloc-demo.sqi --allocator tracking ...
build=0
$ /tmp/alloc-demo-bin
run=42            # tracked 1 live block/16 bytes, realloc to 64 preserved 42, arena worked

$ saq build /tmp/alloc-fail.sqi --allocator tracking --allocator-fail-after 2 ...
build=0
$ /tmp/alloc-fail-bin
run=42            # first two allocations succeeded, third returned 0

$ cargo test -p saqima-codegen-llvm --quiet allocator
running 3 tests
...
test result: ok. 3 passed

$ cargo test -p saqima-codegen-llvm --quiet arena_allocation
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-cli --quiet allocator
running 2 tests
..
test result: ok. 2 passed
```

The codegen tests cover tracking plus realloc content preservation, failure
injection with cleanup, system-mode read/write without counters, and arena
reset/reuse. The CLI tests cover flag parsing and a real tracking plus
fail-after executable.

Limitations: tracking covers the language allocation builtins, not every
internal runtime allocation; the hook table is process-global. Explicit
`dealloc` does not change the static ownership model (there is no linear/unique
pointer type yet).

## 4bk. Real `std.io` and `std.time` modules

`libs/saqima-std/src/io.sqi` provides line-oriented file IO:

```text
open(path, "r"|"w"|"a") -> File
File::try_read_line / async read_line -> Line { status, text }
File::try_write_line / async write_line
File::flush / File::close
Line::is_line / is_pending / is_eof
```

Reads and writes use `wait_io` file readiness. The Rust surface has
`read_lines`, `write_lines` and `append_lines`.

`libs/saqima-std/src/time.sqi` provides `now_ns`, `now_ms`, `elapsed_ms`,
`deadline_after_ms`, `is_past`, and async `sleep_ns`/`sleep_ms` backed by the
runtime timer queue. The Rust surface adds `measure_ns`.

The project test also exposed and fixed two real bugs:

- imported async methods were lowered as synchronous calls because
  `async_call_target` did not search `external_method_bodies`; cross-module
  `File::read_line` now uses `_create/_poll/_result`;
- consecutive file and TCP line reads shared one buffer, so earlier `Line`
  values changed after later reads; both handles now keep a four-line history.

### Evidence

```text
$ cargo test -p saqima-std --quiet
running 6 tests
......
test result: ok. 6 passed

$ cargo test -p saqima-driver --quiet builds_and_runs_std_io
running 1 test
.
test result: ok. 1 passed   # write 2 lines, append 1, read 3 + EOF, compare text

$ cargo test -p saqima-driver --quiet builds_and_runs_std_time
running 1 test
.
test result: ok. 1 passed   # 30 ms timer, deadline and elapsed checks

$ cargo test -p saqima-driver --quiet tcp
running 2 tests
..
test result: ok. 2 passed
$ cargo test -p saqima-driver --quiet unix
running 2 tests
..
test result: ok. 2 passed
```

Limitations: `File::close` is explicit (no `Drop` glue in the Saqima module);
only the four most recent line payloads stay stable; `collections` is still
planned.

## 4bl. Generic enum methods and `std.core`

`libs/saqima-std/src/core.sqi` now defines real `Option<T>` and `Result<T, E>`
library types (not compiler magic) with methods:

```text
Option<T>:  is_some, is_none, unwrap_or, unwrap
Result<T,E>: is_ok, is_err, unwrap_or, unwrap
```

Two compiler fixes were required:

1. **Methods on enums.** `collect_methods` previously rejected any `impl`
   whose target was not a struct (`impl target ... is not a struct`). It now
   accepts `Ty::Enum`/`Ty::Generic` enum heads and stores their methods through
   the same `method_defs` table as struct methods.
2. **Expected type propagation into calls.** `check_expr` passed `None` as the
   expected type for every `Expr::Call`, so `Result<T, E>` could not infer the
   parameter not present in the variant payload. It now forwards `expected`,
   which lets `let value: Result<i32, i32> = Result::Ok(42)` infer both
   parameters.

`crates/saqima-std/src/core.rs` re-exports Rust `Option`/`Result` and mirrors
the helper surface with `option_is_some`, `option_unwrap_or`, `result_is_ok`
and `result_unwrap_or`.

### Evidence

```text
$ cargo test -p saqima-std --quiet
running 8 tests
........
test result: ok. 8 passed

$ cargo test -p saqima-driver --test std_modules --quiet
running 3 tests
...
test result: ok. 3 passed   # core, io and time project tests

$ cargo test -p saqima-typeck --quiet
running 149 tests
...
test result: ok. 149 passed

$ cargo test -p saqima-codegen-llvm --quiet
running 119 tests
...
test result: ok. 119 passed
```

The compiled core test exercises every method on fresh `Option`/`Result`
values: `is_some`, `is_none`, `unwrap_or` on both variants, and `unwrap`.

Limitations: methods consume `self` (reference-receiver matching on generic
enums is not lowered yet), so a value cannot be checked and then unwrapped;
`?` propagation and `ok`/`err` conversions are not implemented.

## 4bm. Growable `std.collections` (`I32Vec`, `I32Queue`)

`libs/saqima-std/src/collections.sqi` adds real growable collections backed by
the language allocator:

```text
I32Vec:   i32_vec_new, len, capacity, is_empty, get, set, push, pop, clear, free
I32Queue: i32_queue_new, len, capacity, is_empty, front, push, pop, clear, free
```

`I32Vec` starts at capacity 4 and doubles with `realloc`. `I32Queue` grows by
allocating a fresh buffer, copying live entries at `head..head+len`, then
freeing the old buffer; a non-wrapping `head` index keeps FIFO order. Both use
`alloc`/`realloc`/`dealloc`, so tracking mode reports zero live allocations
after `free`.

`crates/saqima-std/src/collections.rs` mirrors the surface with `Vec<i32>` and
`VecDeque<i32>`.

### Evidence

```text
$ cargo test -p saqima-std --quiet
running 10 tests
..........
test result: ok. 10 passed

$ cargo test -p saqima-driver --test std_modules --quiet
running 4 tests
....
test result: ok. 4 passed   # collections, core, io, time

$ saq build /tmp/collproj --allocator tracking ...
$ /tmp/collproj/app
run=42    # 40 vec pushes across 5 growth steps, set/pop/clear,
          # 10 queue pushes across 2 growth steps, FIFO pops,
          # allocator_live_count() == 0 after free
```

The compiled test pushes 40 values (capacity 4 → 8 → 16 → 32 → 64), checks
`get`/`set`/`pop`/`clear`, then exercises queue growth and FIFO ordering. The
driver test runs it with `AllocatorMode::Tracking` and asserts no stderr.

Limitations: both collections are i32-specialized; generic `Vec<T>`/`Queue<T>`
and iterators are still planned. `free` is explicit; there is no `Drop` glue
for these handles yet.

## 4bn. `?` propagation, `ok`/`err` and reference receivers

`std.core` now exposes borrowing predicates and conversions:

```text
Option<T>:   is_some(&self), is_none(&self), unwrap_or(self), unwrap(self)
Result<T,E>: is_ok(&self), is_err(&self), unwrap_or(self), unwrap(self),
             ok(self) -> Option<T>, err(self) -> Option<E>
```

`?` propagates `Err`/`None` when the enclosing function returns the same
`Result`/`Option` type:

```text
fn double(value: i32) -> Result<i32, i32> {
    let parsed = parse(value)?;
    Result::Ok(parsed * 2)
}
```

Four compiler fixes were required:

1. `check_expr` now propagates the expected type into match expressions and
   `check_match` forwards it to each arm; `check_block` accepts an expected
   type for its tail, so `Result::Err(_) => Option::None` infers `Option<T>`.
2. `collect_methods` accepts enum `impl` targets (from 4bl) and the codegen
   `gen_match` now loads a `&Enum` scrutinee before dispatching patterns.
3. The type checker accepts `Ty::Generic` as well as `Ty::Enum` for `?`, and
   supports both `Ok`/`Err` and `Some`/`None` result-like enums.
4. `collect_instantiations` now queues parameter/return types from external
   function and method bodies, so a module that only declares an imported
   function returning `Result<i32, i32>` still emits the concrete enum layout.

### Evidence

```text
$ saq build /tmp/coreprobe --optimization debug ...
build=0
$ /tmp/coreprobe/app
run=42    # by-ref predicates, ok/err conversions, Result `?`, Option `?`,
          # success and failure paths all verified

$ cargo test -p saqima-driver --test std_modules --quiet
running 4 tests
....
test result: ok. 4 passed

$ cargo test -p saqima-typeck --quiet
running 150 tests
...
test result: ok. 150 passed

$ cargo test -p saqima-codegen-llvm --quiet
running 119 tests
...
test result: ok. 119 passed

$ cargo test -p saqima-std --quiet
running 10 tests
...
test result: ok. 10 passed
```

The compiled core test checks both success and failure paths for `Result` and
`Option`, including `?` propagation from a nested function.

Limitations: `?` requires the same `Result`/`Option` return type (no
error-type conversion). `unwrap_or`/`unwrap`/`ok`/`err` consume `self`;
reference matching copies the scrutinee, so it is only appropriate for
copy-like payloads.

## 4bo. Resumable `catch` panic recovery

`catch { body } with message { handler }` catches unwind-mode panics, runs the
handler with the panic message, and resumes execution after the catch
expression.

Semantics:

```text
- body completes normally -> body value is the catch result
- body panics            -> handler runs; its value is the catch result
- nested catches         -> thread-local frame stack (max 64)
- abort mode             -> catch is bypassed; SIGABRT still terminates
```

Lowering:

- `@setjmp` (declared `returns_twice`) into a 512-byte aligned buffer in the
  current function;
- `saq_panic_push_frame(buffer)` before the body, `saq_panic_pop_frame()` on
  normal completion or in the handler branch;
- `saq_panic_message()` supplies the handler parameter;
- body and handler store into one result slot and branch to a merge label.

Early exits (`return`, `break`, `continue`, `?`) pop the active catch frames
before leaving. `catch` is also supported inside `async fn`, including awaits
in the body/handler; the state machine re-establishes frames per poll.

### Evidence

```text
$ saq build /tmp/catchproj --optimization debug ...
build=0
$ /tmp/catchproj/app
run=42
caught-boom       # handler received the panic message
```

The manual program checks a normal body (`10`), a panicking body (`30` after
handler), an assertion body (`5 after handler`), and nested catches (`4` after
inner and outer panics).

```text
$ cargo test -p saqima-codegen-llvm --quiet catch
running 3 tests
...
test result: ok. 3 passed   # normal/nested/assert, abort SIGABRT, O2

$ cargo test -p saqima-typeck --quiet catch
running 2 tests
..
test result: ok. 2 passed   # type mismatch, return/? /async rejection

$ cargo test -p saqima-typeck --quiet
running 152 tests
...
test result: ok. 152 passed

$ cargo test -p saqima-codegen-llvm --quiet
running 122 tests
...
test result: ok. 122 passed
```

The O2 test verifies the `returns_twice` setjmp declaration survives release
optimization.

Limitations: the body stack unwinds; the handler cannot resume at the panic
site, only continue after the catch expression. Catch is available in both
synchronous and async functions; statement-granularity resume is covered in
4ch and 4ci.

## 4bp. Non-blocking awaited `timer_sleep_ms`

`timer_sleep_ms(millis).await` is now a first-class async suspension:

```text
- create a timer with saq_timer_after_ns(millis * 1_000_000)
- store the timer handle in the await child slot
- call saq_task_park_timer(timer)
- return 2 (parked) from poll; the worker picks up another task
- timer thread wakes the task; poll resumes at the await site, frees the timer
  and continues after the call
```

A bare call is an implicit await; `.await` is accepted but not required.
Synchronous calls are rejected, and the backend no longer has a blocking
`timer_sleep_ms` lower path.

### Evidence

Deterministic worker test: four 200 ms sleepers are spawned ahead of a ticker
on a two-worker executor (`SAQ_WORKERS=2`). The ticker yields once and must
observe the sleepers' flag still clear. With a blocking sleep the ticker
cannot run until a worker frees and the flag is already set; with parked tasks
the ticker runs immediately.

```text
$ cargo test -p saqima-codegen-llvm --quiet async_timer_sleep
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-codegen-llvm --quiet timer_primitive
running 1 test
.
test result: ok. 1 passed
```

Manual async program:

```text
$ saq build /tmp/timerproj --optimization debug ...
build=0
$ SAQ_WORKERS=2 /tmp/timerproj/app
run=42
```

The timer handle is stored in the state machine's await child slot, so the
resume branch does not reference a non-dominating SSA value. Cancellation frees
the parked timer through the timer queue's owner bookkeeping.

Limitations: the awaited form requires `.await`; a bare call in async code
still uses the blocking primitive. Generic containers and iterators remain
planned.

## 4bq. Generic `Vec<T>` and iteration in `std.collections`

`libs/saqima-std/src/collections.sqi` now includes a monomorphized
`Vec<T>`:

```text
Vec<T>:
  len, capacity, is_empty
  push(value), get(index), set(index, value), pop()
  clear, free
  for value in &vec { ... }   // index-order iteration
```

The struct is a `{ u64 }` handle wrapper. The runtime `saq_vec` stores
`elem_size`, `len`, `cap` and a byte buffer; codegen monomorphizes each method
for the concrete `T`. Runtime functions:

```text
saq_vec_new(elem_size)
saq_vec_push / saq_vec_get_into / saq_vec_set / saq_vec_pop_into
saq_vec_len / saq_vec_capacity / saq_vec_clear / saq_vec_free
saq_vec_get_ptr
```

`for` lowering supports arrays and both `Vec<T>` and `&Vec<T>`; vector
iteration extracts the handle, reads the length and loads elements through
`saq_vec_get_ptr`. The Rust surface adds `collections::Vec<T>` with
`IntoIterator` for owned, shared and mutable references.

### Evidence

```text
$ saq build /tmp/vecproj3 --allocator tracking ...
build=0
$ /tmp/vecproj3/app
run=42
```

The compiled test pushes 20 `i32`s (growth 4 -> 32), checks `get`/`set`/`pop`,
iterates `&values` for a sum of 431, clears, frees, and verifies
`allocator_live_count() == 0`.

```text
$ cargo test -p saqima-driver --test std_modules --quiet
running 5 tests
.....
test result: ok. 5 passed

$ cargo test -p saqima-std --quiet
running 12 tests
............
test result: ok. 12 passed

$ cargo test -p saqima-typeck --quiet
running 152 tests
...
test result: ok. 152 passed

$ cargo test -p saqima-codegen-llvm --quiet
running 123 tests
...
test result: ok. 123 passed
```

Limitations: storage is a byte copy, so element `Drop` glue is not run on
`clear`/`free`; `get` returns a zeroed `T` for an invalid index; `for` over
`Vec<T>` is synchronous only; the handle wrapper has no `Drop` impl (call
`free`).

## 4br. Generic `Queue<T>` and the `Iterator` trait

`std.collections` now has:

```text
trait Iterator {
    type Item;
    fn next(&mut self) -> Option<Self::Item>;
}
```

- `VecIter<T>` and `QueueIter<T>` are non-owning index iterators over the
  backing `saq_vec` handle.
- `Queue<T>` wraps `Vec<T>` plus a head index; `push`, `front`, `try_pop`,
  `iter`, `clear`, `free`; `impl<T> Iterator for Queue<T>` drains FIFO.
- `queue_of(sample)` supplies the element type.

Two cross-module fixes were needed:

1. `Externals::merge` is now idempotent for identical entries, so importing
   `core` directly and transitively through `collections` no longer reports
   `duplicate imported type Option`.
2. The project codegen closure copies all struct/enum definitions into every
   module, so a module that only declares an imported function returning
   `I32Queue` still emits `%struct.I32Queue`.

### Evidence

```text
$ saq build /tmp/queuedemo --allocator tracking ...
build=0
$ /tmp/queuedemo/app
run=42
```

The compiled test exercises `QueueIter::next` for 1/2/3 then `None`, drains a
`Queue<T>` through its own `Iterator` impl, iterates `VecIter<T>`, and checks
`allocator_live_count() == 0` after freeing.

```text
$ cargo test -p saqima-driver --test std_modules --quiet
running 6 tests
......
test result: ok. 6 passed

$ cargo test -p saqima-std --quiet
running 15 tests
...............
test result: ok. 15 passed

$ cargo test -p saqima-typeck --quiet
running 152 tests
...
test result: ok. 152 passed

$ cargo test -p saqima-codegen-llvm --quiet
running 123 tests
...
test result: ok. 123 passed
```

Limitations: `VecIter`/`QueueIter` carry a raw handle rather than a borrow, so
freeing the container during iteration is unchecked; iterators are
index-based and have no `map`/`filter` adapters; queue storage is not compacted
during pops.

## 4bs. `?` error-type conversion via `into_error`

`?` now supports differing error types with an explicit inherent hook:

```sqi
impl ParseError {
    pub fn into_error(self) -> AppError {
        AppError { code: self.code, empty: self.empty }
    }
}

fn run(value: i32) -> Result<i32, AppError> {
    let parsed = parse_number(value)?; // ParseError -> AppError
    Result::Ok(parsed * 2)
}
```

Type checking:

- if the inner and enclosing `Result` types are identical, existing propagation
  is unchanged;
- otherwise the success types must match exactly and
  `E1::into_error(self) -> E2` must exist, take the inner error by value and
  return the enclosing error type; generic converters are rejected;
- no hook produces `SAQ1017` with the expected signature.

Codegen `gen_try`:

- extracts the inner `Err` payload using `enum_payload_layout`;
- calls the converter symbol directly;
- builds the enclosing `Result::Err` (tag + payload) and returns it.

### Evidence

```text
$ saq build /tmp/errconv --optimization debug ...
build=0
$ /tmp/errconv/app
run=42
```

The program converts both a payload error (`ParseError { code: 5 }` ->
`AppError { code: 5 }` -> 5) and an empty error (-> 7), plus a success path (42).

```text
$ cargo test -p saqima-codegen-llvm --quiet try_converts_error
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-typeck --quiet try_
running 6 tests
......
test result: ok. 6 passed

$ cargo test -p saqima-typeck --quiet
running 155 tests
...
test result: ok. 155 passed

$ cargo test -p saqima-codegen-llvm --quiet
running 124 tests
...
test result: ok. 124 passed
```

The negative tests cover a missing hook and a hook returning the wrong type
(`SAQ1017`).

Limitations: conversion is an explicit inherent `into_error` by value, not a
blanket `From`/`Into` trait; success types must match exactly; enum-in-enum
payloads are still unsupported, so the verified example uses struct errors.

## 4bt. Async `catch` with awaitable bodies and handlers

`catch` is now supported inside `async fn`; the body and handler may `await`.

Implementation:

- `TypedExprKind::Catch` carries hidden `state: LocalId` and `result: LocalId`
  locals, which live in the async task state;
- `_create` initializes each catch state to 0;
- the poll prologue checks each catch phase; phase 1 (body active) allocates a
  fresh `jmp_buf`, calls `@setjmp`, branches to the handler on panic and
  otherwise pushes the panic frame;
- every async suspension/return pops the active catch frames before `ret`;
- catch entry performs the same prologue inline, stores phase 1, runs the body
  and stores the result/phase 3 on normal completion;
- the handler label pops the body frame, stores phase 2, binds
  `saq_panic_message()`, and runs the handler (which may await);
- nested catches push multiple frames and a panic reaches the innermost
  handler.

### Evidence

```text
$ saq build /tmp/asynccatch --optimization debug ...
build=0
$ /tmp/asynccatch/app
async-boom
run=42
```

The async program checks a successful awaited body (3), a panic after an await
caught by the handler (7), and a handler that awaits (9). A second nested
program checks inner and outer async catches: `run=42`.

```text
$ cargo test -p saqima-codegen-llvm --quiet async_catch
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-typeck --quiet checks_async_catch
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-typeck --quiet
running 156 tests
...
test result: ok. 156 passed

$ cargo test -p saqima-codegen-llvm --quiet
running 126 tests
...
test result: ok. 126 passed
```

Limitations: the catch body stack still unwinds; by default the handler resumes
execution after the catch expression. Synchronous handlers can opt into
statement-granularity resume with `resume()` (see 4ch). Async `?` inside a catch
is still blocked by the separate async-`Result` return limitation. The panic
frame stack holds up to 64 frames.

## 4bu. Async-only `timer_sleep_ms` (implicit await)

`timer_sleep_ms` is now async-only:

- a bare call in an async function counts as an await site and performs the
  same timer-queue park as `timer_sleep_ms(ms).await`;
- synchronous functions are rejected with `SAQ1033`;
- the backend's synchronous `gen_builtin` arm returns an error instead of
  calling the old blocking primitive.

### Evidence

```text
$ saq build /tmp/timerbare --optimization debug ...
build=0
$ SAQ_WORKERS=1 /tmp/timerbare/app
run=42
```

The program spawns a 200 ms bare-timer sleeper and a ticker on a **single
worker**. The ticker yields once and must see the sleeper's flag clear; if the
sleep blocked the worker, the ticker could not run until the flag was set and
the program would return 1.

```text
$ cargo test -p saqima-codegen-llvm --quiet timer
running 3 tests
...
test result: ok. 3 passed   # awaited, single-worker bare, duration

$ cargo test -p saqima-typeck --quiet rejects_timer_sleep
running 1 test
.
test result: ok. 1 passed   # SAQ1033 in sync fn

$ cargo test -p saqima-typeck --quiet
running 158 tests
...
test result: ok. 158 passed

$ cargo test -p saqima-codegen-llvm --quiet
running 127 tests
...
test result: ok. 127 passed
```

Limitations: `timer_sleep_ms` still cannot be used inside a synchronous helper
called from async code; that helper must be made async or use an explicit
scheduling boundary.

## 4bv. Catch-frame cleanup for early exits

`return`, `break`, `continue` and `?` are now allowed inside catch bodies and
pop the correct number of panic frames:

- loops record the catch depth at entry in `loop_catch_depths`;
- `break`/`continue` pop `current_depth - loop_depth`, so a loop inside a catch
  keeps its frame while a loop outside the catch pops the catch frame;
- `return` and `?` pop every active catch frame before `ret`;
- async returns/suspensions use the same total depth (`sync + async`);
- `?` in a sync catch returns from the function after popping; cleanup was
  verified by calling the function twice and then catching a later panic.

### Evidence

```text
$ saq build /tmp/catchearly ...
build=0
$ /tmp/catchearly/app
run=42
```

The sync program checks `return 7` inside a catch, `break` from a catch inside a
loop followed by a panic caught by an outer catch, `continue` iteration, and
`?` returning `Err(5)` twice before a later panic is still caught.

```text
$ saq build /tmp/asyncearly2 ...
build=0
$ /tmp/asyncearly2/app
run=42
```

The async program checks return, break and continue inside catches with awaits
elsewhere in the functions.

```text
$ cargo test -p saqima-codegen-llvm --quiet catch_early
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-typeck --quiet checks_catch_early
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-typeck --quiet
running 158 tests
...
test result: ok. 158 passed

$ cargo test -p saqima-codegen-llvm --quiet
running 129 tests
...
test result: ok. 129 passed
```

Async functions can now return `Result`; `?` inside an async catch stores the
function result in task state, finishes the poll and pops all catch frames.
Catch still resumes after the expression by default; synchronous statement-level
`resume()` is covered in 4ch.

## 4bw. Async `Result` returns, async catch `?` and nested enum payloads

Three limitations were removed:

1. `type_size_align` now sizes `Ty::Enum` and generic enum types using
   `enum_payload_layout` (tag + 4-byte gap + payload, aligned to the payload
   alignment), so enums can be payloads of other enums/structs/async state.
2. Async functions may return `Result`; a `?` in async code uses a new
   `emit_async_try` lowering:
   - on `Ok`, extract the payload and continue;
   - on `Err`, convert if needed, store the function result into the task
     result slot, set the result ownership bit, pop active catch frames and
     finish the poll with `ret 1`.
3. Async `?` inside a catch body now pops the catch frame before returning,
   verified by catching a later panic.

`async_await_expr`, `async_slots_expr` and `async_catches_expr` now recurse into
`Try`, so `fail().await?` counts its await site and works.

### Evidence

```text
$ saq build /tmp/asyncearly ...
build=0
$ /tmp/asyncearly/app
5
5
42
33
7
40
run=42
```

This checks: async `?` returns `Err(5)` twice, async break/continue/return
inside catches, and a later panic still caught by an outer catch.

```text
$ saq build /tmp/asyncparts/q2 ...
build=0
$ /tmp/asyncparts/q2/app
run=42
```

An async function returns `Result<i32, i32>` and propagates `Err` through `?`.

```text
async_catch_try_early_exit_pops_frames ... ok
nested_enum_payloads_roundtrip ... ok
checks_async_catch_try_early_exit ... ok
```

```text
$ cargo test -p saqima-typeck --quiet
running 158 tests
...
test result: ok. 158 passed

$ cargo test -p saqima-codegen-llvm --quiet
running 131 tests
...
test result: ok. 131 passed
```

Limitations: direct recursive enums (an enum containing itself without an
indirection) would recurse during layout and are not supported; 128-bit enum
payloads are still rejected.

## 4bx. `Queue<T>` front compaction and `Vec::truncate`

`std.collections::Queue<T>` now compacts its consumed front instead of letting
the backing vector grow forever:

```text
Queue<T>:
  len, backing_len, capacity, is_empty
  push, front, try_pop, compact, iter, clear, free
Vec<T>:
  truncate(len)
```

- `try_pop` advances `head`; once `head >= 2` and `head * 2 >= backing_len`,
  `compact` copies the live elements to the front, calls `vec_truncate(live)`
  and resets `head = 0`.
- `Vec::truncate` lowers to a new runtime `saq_vec_truncate(handle, len)` that
  clamps to the current length without freeing the buffer.
- `backing_len`/`capacity` expose the raw backing length and allocated
  capacity so tests can check that a long push/pop workload is bounded.

The Rust mirror uses `Vec<T>` + head with the same threshold and exposes
`backing_len`, `compact` and `try_pop`.

### Evidence

```text
$ saq build /tmp/queuecompact --allocator tracking ...
build=0
$ /tmp/queuecompact/app
64          # initial backing length
64          # initial capacity
16          # backing length after 48 of 64 pops (compact fired twice)
run=42
```

The compiled test pushes 64 values, pops 48 while checking FIFO order, asserts
the backing length is at most 32 and smaller than the initial length, drains
the remaining 16, and checks `allocator_live_count() == 0`.

```text
$ cargo test -p saqima-std --quiet
running 16 tests
................
test result: ok. 16 passed

$ cargo test -p saqima-driver --test std_modules --quiet
running 7 tests
.......
test result: ok. 7 passed   # includes builds_and_runs_std_queue_compaction_module
```

Limitations: compaction is O(live) and only fires at the half-consumed
threshold; the backing allocation itself is not shrunk (capacity remains the
high-water mark) and `Vec<T>` still has no element `Drop` glue.

## 4by. Function pointers, indirect calls and map/filter pipelines

First-class function pointers were missing (`first-class function values` codegen
error); `map`/`filter` needed them. This round adds both.

Compiler:

- `TypedExprKind::IndirectCall` / `IrExprKind::IndirectCall { callee, args }`
  represent calls through a value; the type checker creates them when the
  callee has type `fn(...) -> ...`.
- `IrExprKind::Function(name)` lowers to the LLVM function constant
  `@symbol` (module resolved through the resolved-function/external tables).
  Generic function values are monomorphized at use sites; async function
  values are still rejected (see 4cl).
- indirect calls evaluate the callee to `ptr` and emit
  `call <ret> <callee>(<args>)`.
- name resolution, dependency collection, borrow checking, drop/local traversal,
  LSP hover and IR printing recurse into the callee and arguments.

`std.collections`:

```text
VecIter<T>::map(fn(&T) -> T)    -> Pipeline<T>
VecIter<T>::filter(fn(&T)->bool) -> Pipeline<T>
QueueIter<T>::map/filter        -> Pipeline<T>
Pipeline<T>::map/filter         -> Pipeline<T>
```

`Pipeline<T>` stores a cursor plus four inline `Stage<T>` slots
(`Empty`/`Map`/`Filter`); no heap allocation and no `Drop` needed. Stages run in
order; a failed filter skips the remaining stages and pulls the next element.
`map` preserves the element type and takes `&T`; closures are still absent.

Rust mirrors the behavior with native `Iterator::map`/`filter` over
`collections::Vec<T>::iter()` and `Queue<T>::iter()`.

### Evidence

```text
$ saq build /tmp/adapters --optimization debug --allocator tracking ...
build=0
$ /tmp/adapters/app
run=42
```

The compiled test checks map sum 30, filter sum 6, filter→map sum 18, a
four-stage filter→map→filter→map sum 14, direct `next()` values 2/4, queue map
sum 20, queue filter sum 6, and `allocator_live_count() == 0` after freeing the
containers (pipelines allocate nothing).

```text
$ cargo test -p saqima-std --quiet
running 18 tests
..................
test result: ok. 18 passed

$ cargo test -p saqima-driver --test std_modules --quiet
running 8 tests
........
test result: ok. 8 passed

$ cargo test -p saqima-typeck --quiet
running 159 tests
...
test result: ok. 159 passed

$ cargo test -p saqima-codegen-llvm --quiet
running 132 tests
...
test result: ok. 132 passed
```

Limitations: closures were not supported at this point (added later), generic
function values are covered in 4cl, and async function values are still
rejected. Pipelines hold at most four stages and map preserves the element type;
iterator borrow lifetimes were added later.

## 4bz. Struct-variant enums and generic unit-variant inference

Enums now support all three draft variant forms at construction and pattern
level:

```text
enum Shape {
    Circle { radius: i32 },
    Rect { width: i32, height: i32 },
    Empty,
}

let shape = Shape::Circle { radius: 2 };
match shape {
    Shape::Circle { radius } => ...,
    Shape::Rect { width, height } => ...,
    Shape::Empty => ...,
}
```

Compiler changes:

- `VariantInfo` gains `field_names` (serde default). The checker records names
  for struct variants; the interface already encoded `"field: Type"` strings,
  so the driver parses names back when importing `.smi` files and the binary
  codec is unchanged.
- `check_struct_init` detects `Enum::Variant { ... }` with a two-segment path
  and builds `EnumInit` with fields reordered into declaration order; it infers
  generic arguments from field types and reports `SAQ1007` (unknown/duplicate
  field), `SAQ1008` (missing field) and `SAQ1004` (type mismatch).
- `check_pattern` maps `Enum::Variant { name: pattern, .. }` to
  `TypedPattern::EnumVariant` in declaration order, filling omitted fields with
  wildcards; codegen's existing positional payload binder is reused.
- `check_user_call` now propagates a fully concrete parameter type as the
  expected type for arguments. This lets `take(Wrapper::Empty)` infer
  `Wrapper<i32>` while generic parameters (`fn f<T>(T)`) still infer from the
  argument.

Enum payload layout is unchanged (declaration order, existing alignment rules),
so no new backend paths were needed.

### Evidence

```text
$ saq build /tmp/structvariant ...       run=42   # non-generic struct variants
$ saq build /tmp/svgeneric ...          run=42   # generic struct variant + `..`
$ saq build /tmp/svproject ...          run=42   # cross-module via .smi
```

The cross-module program constructs `Shape::Circle`/`Shape::Rect` in the app,
calls a library `area(Shape)` that matches them, and matches in the app too.

```text
$ cargo test -p saqima-codegen-llvm --quiet compiles_struct_variant_enums
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-typeck --quiet struct_variant
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-driver --test struct_variants --quiet
running 1 test
.
test result: ok. 1 passed   # including a cached second build

$ cargo test -p saqima-typeck --quiet
running 161 tests
...
test result: ok. 161 passed

$ cargo test -p saqima-codegen-llvm --quiet
running 133 tests
...
test result: ok. 133 passed
```

Limitations: duplicate field checks apply to construction, while patterns with
missing fields become wildcards; nested payload patterns are covered in 4cc.

## 4ca. 128-bit enum payloads and multi-arm match lowering

`i128`/`u128` are now valid enum payloads:

```text
enum Big { Value(i128), Small(i32), Empty }
enum Boxed { Wrap(Big), None }
struct Holder { tag: i32, big: Big }
```

Layout:

- `type_size_align` returns `(16, 16)` for `i128`/`u128`.
- Enum payload fields are emitted as `[N x i8]` (alignment <= 4),
  `[N x i64]` (alignment 8) or `[N x i128]` (alignment 16). The payload base
  is byte 8 for <= 4-byte alignment and is aligned to 8 or 16 otherwise, so
  `type_size_align` and the LLVM struct layout agree for nested enums, structs
  and async state.

The wider payload exposed a match-lowering bug: the test for arm `i+1` was
emitted after arm `i`'s terminating `br`, so it was unreachable and every
non-first tag fell into the second arm. `gen_match`/`emit_async_match` now
allocate a test label and a body label per arm and branch
`test(i) -> body(i) | test(i+1)`; catch-all arms still terminate the chain.

### Evidence

```text
$ saq build /tmp/i128enum --optimization debug ...
build=0
$ /tmp/i128enum/app
run=42
```

The program stores a `1 << 100` i128 in a tuple variant, a struct variant, a
nested enum and a struct field, then extracts every value via `match` and
compares it with the original.

```text
$ cargo test -p saqima-codegen-llvm --quiet 128_bit
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-codegen-llvm --quiet match_selects
running 2 tests
..
test result: ok. 2 passed    # sync and async 3-variant matches

$ cargo test -p saqima-typeck --quiet 128_bit
running 2 tests
..
test result: ok. 2 passed    # positive + type mismatch

$ cargo test -p saqima-typeck --quiet
running 163 tests
...
test result: ok. 163 passed

$ cargo test -p saqima-codegen-llvm --quiet
running 136 tests
...
test result: ok. 136 passed
```

Limitations: integer literals were still stored as `i64` at this point; 4cj
widened them to 128 bits. Direct recursive enum payloads get a diagnostic and
are supported through `Box<T>` (see 4cb).

## 4cb. `Box<T>` and boxed recursive enums

Direct recursive enums previously overflowed the compiler stack during layout.
This round adds a built-in owning indirection:

```text
box_new(value) -> Box<T>       allocate sizeof(T), store value
box_get(&Box<T>) -> T          load through the box
box_take(Box<T>) -> T          load, then free the allocation
box_free(Box<T>)               free the allocation
```

- `Ty::Generic("Box", [T])` is recognized by type resolution; `llvm_ty` maps it
  to `ptr` and `type_size_align` to `(8, 8)`.
- `collect_instance` queues `T` for layout/debug purposes but does not register
  a `Box` struct/enum, so recursive instantiations terminate.
- `box_new` uses `saq_alloc`; allocation failure calls `saq_panic` or
  `saq_panic_abort` according to the panic strategy.
- `box_get` expects `&Box<T>` (so the box can be read repeatedly); `box_take`
  consumes and frees it. Automatic box drop glue is covered in 4ck.
- `struct_layout`/`enum_payload_layout` keep an active-key stack. An unboxed
  cycle now fails with
  `direct recursive enum 'Bad'; wrap the field in Box<Bad>` instead of
  overflowing the compiler stack.

### Evidence

```text
$ saq build /tmp/boxlist --allocator tracking ...
build=0
$ /tmp/boxlist/app
run=42

$ saq build /tmp/boxtree --allocator tracking ...
build=0
$ /tmp/boxtree/app
run=42

$ saq build /tmp/badrec ...
build=1
Error: code generation failed: unsupported code generation:
direct recursive enum `Bad`; wrap the field in `Box<Bad>`
```

`/tmp/boxlist` builds a 4-node `List` with `Cons(i32, Box<List>)`, measures it
through a `&List` using `box_get`, then sums it with `box_take`; tracking mode
reports zero live allocations. `/tmp/boxtree` does the same for a struct-variant
`Tree` with two `Box<Tree>` children.

```text
$ cargo test -p saqima-codegen-llvm --quiet boxed_recursive
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-codegen-llvm --quiet rejects_direct_recursive
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-typeck --quiet box
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-std --quiet
running 19 tests
...................
test result: ok. 19 passed
```

The Rust surface re-exports `std::boxed::Box` and tests a recursive
`List { Cons(i32, Box<List>), Nil }` plus nested `Box<Box<i32>>`.

Limitations: `box_get` returns a copy whose owned fields may alias the original
(those copies are excluded from automatic drop); recursion through raw pointers
rather than `Box<T>` is not supported. Automatic box drop is covered in 4ck.

## 4cc. Recursive nested payload patterns

Match patterns now recurse instead of rejecting nested payload patterns:

```sqi
struct Point { x: i32, y: i32 }
enum Inner { A(i32), B }
enum Outer { Wrap(Inner), Pair(Point), Empty }

match outer {
    Outer::Wrap(Inner::A(value)) => ...,
    Outer::Wrap(Inner::B) => ...,
    Outer::Pair(Point { x, y }) => ...,
    Outer::Empty => ...,
}
```

Implementation:

- `emit_pattern_check` walks a pattern against a memory place and a type.
  - enum variants load the tag and branch to a nested test block or the next
    arm; payload fields are addressed through the variant layout offsets;
  - struct patterns inspect fields by name through `struct_layout`;
  - integer/bool subpatterns compare and branch to the next arm on mismatch;
  - binding/wildcard always succeed.
- `emit_nested_pattern_checks` chains multi-field checks so every field must
  match before the arm body is entered.
- `bind_pattern_value` recursively loads nested enum/struct bindings from the
  computed payload/field offsets.
- Top-level struct patterns and `&Struct` scrutinees are now lowered (the
  scrutinee is spilled to an alloca and references are loaded first).
- The old `emit_pattern_branch`/`bind_enum_payloads` helpers, which only
  handled one level and rejected `IrPattern::Struct`, were removed.

### Evidence

```text
$ saq build /tmp/nestedpat ...
build=0
$ /tmp/nestedpat/app
run=42
```

The program matches nested enum variants, a nested enum with an integer
subpattern (`Inner::A(0)` vs `Inner::A(_)`), a struct inside an enum payload,
a top-level struct pattern, and a `&Point` scrutinee.

```text
$ saq build /tmp/nestedasync ...
build=0
$ /tmp/nestedasync/app
run=42
```

The async version awaits inside nested-pattern arms.

```text
$ cargo test -p saqima-codegen-llvm --quiet nested_payload
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-typeck --quiet nested_payload
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-typeck --quiet
running 167 tests
...
test result: ok. 167 passed

$ cargo test -p saqima-codegen-llvm --quiet
running 140 tests
...
test result: ok. 140 passed
```

Negative tests cover a nested struct field that does not exist (`SAQ1007`) and
a nested variant with the wrong arity (`SAQ1005`).

Limitations: or-patterns are not supported; match guards are covered in 4cd.

## 4cd. Match guards, including awaited async guards

Guards were type-checked but rejected by codegen. They are now lowered:

- After `emit_pattern_check` succeeds and `bind_pattern_value` stores the
  pattern bindings, an arm with `if guard` evaluates the guard.
- A true guard enters the arm body; a false guard branches to the next arm's
  test label (or the merge label for the last arm).
- `catch_all` is only set for wildcard/binding arms **without** a guard, so
  `n if n > 10 => ..., n if n > 0 => ..., _ => ...` tests all arms.
- Async matches use `emit_async_expr_value` for guards. Because a guard may
  `await`, the match scrutinee is stored in a task-state slot
  (`async_slots_expr` allocates it before the result slot) instead of a poll
  stack alloca. The slot pointer is emitted before the state switch, so it
  dominates resume labels and the value survives across polls.
- Async traversal (`async_await_expr`, `async_slots_expr`,
  `async_catches_expr`, `count_scopes_expr`) now visits guards as well as arm
  bodies.

### Evidence

```text
$ saq build /tmp/guards ...
build=0
$ /tmp/guards/app
run=42
```

The sync program checks guarded enum payload arms (`Number::Value(value) if
value > 10`), `&&` guards, wildcard guard chains (`n if n > 10`, `n if n > 0`,
`_`), nested pattern guards (`Outer::Wrap(Inner::A(value)) if ...`) and
struct-payload guards (`Outer::Pair(Point { x, y }) if x > y`).

```text
$ saq build /tmp/guardsasync ...
build=0
$ /tmp/guardsasync/app
run=42
```

The async program awaits inside a guard (`positive(value).await`) and inside a
guarded arm body.

```text
$ cargo test -p saqima-codegen-llvm --quiet with_guard
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-typeck --quiet match_guard
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-typeck --quiet
running 169 tests
...
test result: ok. 169 passed

$ cargo test -p saqima-codegen-llvm --quiet
running 142 tests
...
test result: ok. 142 passed
```

The negative type test uses a non-`bool` guard (`SAQ1004`).

Limitations: guards cannot bind new locals; or-patterns are covered in 4ce.

## 4ce. Or-patterns

Or-patterns are supported at every pattern position:

```sqi
match value {
    Number::Value(0) | Number::Value(1) => 10,
    Outer::Wrap(Inner::A(v) | Inner::B(v)) => v,
    Point { x: 0 | 1, y } => y,
    _ => 0,
}
```

Parser/AST: `Pattern::Or(Vec<Pattern>, Span)` is parsed by a wrapper around the
primary pattern parser, so `|` works in match arms, tuple-variant payloads and
struct fields.

Type checking:

- the first alternative creates the binding locals;
- every later alternative is checked against the same scrutinee type with the
  shared binding map, so it reuses those `LocalId`s;
- alternatives must bind exactly the same names; missing/extra names report
  `SAQ1007`, same name with a different type reports `SAQ1004`;
- duplicate names within one pattern are rejected (`SAQ1007`).

Codegen:

- `IrPattern::Or` tests alternatives in order; an alternative match branches to
  the arm body, failures continue to the next alternative and finally the next
  arm;
- pattern binding is performed inside `emit_pattern_check` along the matched
  path (the separate binding pass was removed), so shared locals receive the
  values from the alternative that matched;
- guards run after the check/bind pass and therefore see or-pattern bindings;
  async guards still work because the scrutinee lives in task state.

### Evidence

```text
$ saq build /tmp/orpat ...
build=0
$ /tmp/orpat/app
run=42

$ saq build /tmp/orpatasync ...
build=0
$ /tmp/orpatasync/app
run=42
```

The sync program covers literal alternatives, enum payload alternatives
sharing a binding, struct-field or-patterns and guards after alternatives. The
async program adds awaited guards and awaited arm bodies.

```text
$ cargo test -p saqima-codegen-llvm --quiet or_patterns
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-typeck --quiet or_patterns
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-typeck --quiet
running 171 tests
...
test result: ok. 171 passed

$ cargo test -p saqima-codegen-llvm --quiet
running 144 tests
...
test result: ok. 144 passed
```

Negative tests cover mismatched binding names, mismatched binding types and a
duplicate binding in one pattern.

Limitations: or-patterns do not bind different names per alternative; nested
`@` subpatterns remain unimplemented (the parser accepts them but typeck only
binds the outer name).

## 4cf. Capture-by-value closures

Closures are now parsed and lowered end to end:

```sqi
let base = 10;
let add_base = |x: i32| -> i32 { x + base };
let twice = |x: i32| -> i32 { add_base(x) * 2 };
for value in values.iter().map(|x| *x * 2) { ... }
```

Frontend:

- `Expr::Closure { params: Vec<ClosureParam>, ret: Option<Type>, body, span }`;
  `|x: T, y: T| -> U { ... }`, `|x| expr` and `|| expr` parse in expression
  position. `|` also remains the or-pattern token in patterns.
- The checker resolves annotated parameter/return types, or takes them from an
  expected `fn(...)` type. Unannotated closures without an expectation report
  `SAQ1004`; arity/type mismatches are `SAQ1004`/`SAQ1005`.
- Capture analysis scans the checked body for `LocalId`s below the closure's
  snapshot and copies their current types. Captured locals are copied by value
  into the record; the body is remapped so its locals are `captures..., params...`.
- Non-capturing closures with an expected function type become
  `TypedExprKind::Function(closure_fn)`. Capturing closures in a `fn(...)`
  position are rejected with a message to bind them with `let`.

Lowering:

- Each closure emits a private `TypedFunction` named `__saq_closure_<offset>_call`
  with parameters `captures...` then the declared parameters.
- The value is a synthesized private struct
  `__saq_closure_<offset> { code: fn(captures..., params...) -> ret, cap0, ... }`
  initialized with the function constant and the captured values.
- Calling a closure value uses the existing indirect-call path: the checker
  stores the record in a temporary, calls `Field { code }` with the capture
  fields followed by the arguments, and codegen emits `call <ret> <callee>(...)`.
- `check_method_call` now propagates a concrete substituted parameter type to
  arguments, so `values.iter().map(|x| *x * 2)` infers `fn(&i32) -> i32` from
  the generic `map` signature.

### Evidence

```text
$ saq build /tmp/closure1 ...
build=0
$ /tmp/closure1/app
run=42

$ saq build /tmp/closure2 ...        # std.collections map/filter
build=0
$ /tmp/closure2/app
run=42

$ saq build /tmp/closure3 ...
build=0
$ /tmp/closure3/app
run=42
```

`/tmp/closure1` covers a non-capturing typed closure, a capturing closure, a
closure with `return` inside the body, a non-capturing closure passed to
`fn(i32) -> i32`, and a closure body that is a block.
`/tmp/closure2` uses `values.iter().map(|x| *x * 2)` and `.filter(...)`.
`/tmp/closure3` covers closure-to-closure calls, a zero-parameter closure,
struct parameters and nested closures capturing the outer closure's captures.

Negative evidence: `values.iter().map(|x| *x * factor)` with captured `factor`
fails with `SAQ1004: capturing closures cannot be used where fn(...) is
expected`.

```text
$ cargo test -p saqima-codegen-llvm --quiet closures
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-typeck --quiet closures
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-driver --test std_modules --quiet closure
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-typeck --quiet
running 173 tests
test result: ok. 173 passed

$ cargo test -p saqima-codegen-llvm --quiet
running 145 tests
test result: ok. 145 passed
```

Limitations: closures are synchronous only; captures are by value (no capture
by reference), closures cannot be passed where `fn(...)` is expected once they
capture, they are private/not part of stable ABI, and there is no automatic
`Drop` for captured owned values.

## 4cg. Iterator and aggregate borrow lifetimes

Iterators previously stored a raw handle (`ptr: u64`), so this was accepted and
read freed memory:

```sqi
let mut iter = values.iter();
values.free();
iter.next();          // use-after-free
```

`VecIter<T>`/`QueueIter<T>` now contain an owner reference:

```sqi
pub struct VecIter<T> {
    owner: &Vec<T>,
    len: i32,
    index: i32,
}
```

`Queue::iter` builds a `VecIter` over `&self.items`, and `Pipeline<T>` keeps the
same borrow transitively. The reference is compile-time-only and is a pointer
in the lowered struct.

Borrow checker:

- `ty_contains_borrow` recursively detects `&T`/`*T`, arrays, and structs/enums
  with borrowing fields, substituting generic arguments; `Box<T>` is opaque and
  a visited-key set stops recursive expansion. Locals of such types are
  reference-like for NLL (`local_is_ref`, alias classes, loan liveness).
- `collect_borrow_sources`/`pending_sources` transfer loans when a borrowing
  aggregate is moved into a new binding or consumed by a method returning
  another borrowing aggregate (for instance `cursor.map(f) -> Pipeline<T>`).
- A borrow expression (`&place`, `&mut place`) now emits a `Use` of its root
  local. Without this, `iter.next()` borrowed `iter` without marking it live,
  so the loan died immediately after its definition.
- `Vec<T>`/`Queue<T>` are owning handles and are no longer `Copy`, so
  `free(self)` is a real move and conflicts with live loans.
- Project checks re-run the ownership pass after `all_structs` are merged, so
  private fields of imported iterator types are visible; previously the
  importing module only saw the public `.smi` surface.
- Return checking rejects a borrowing aggregate that holds a loan on a local,
  while allowing loans on parameters (`fn iter(&self) -> VecIter<T>`).

### Evidence

```text
$ saq build /tmp/itlife-ok --optimization debug ...
build=0
$ /tmp/itlife-ok/app
run=42
```

The positive program iterates a vector, frees it after the iterator's last use,
iterates a queue, runs a `map` pipeline, frees it afterwards, and returns 42.

```text
$ saq build /tmp/borrow-free ...
Error[SAQ1013]: cannot move `values` while it is borrowed

$ saq build /tmp/borrow-move ...
Error[SAQ1013]: cannot move `values` while it is borrowed

$ saq build /tmp/borrow-queue ...
Error[SAQ1013]: cannot move `queue` while it is borrowed

$ saq build /tmp/borrow-pipeline ...
Error[SAQ1013]: cannot move `values` while it is borrowed

$ saq build /tmp/borrow-retiter ...
Error[SAQ1020]: cannot return a reference to local `values`
```

The same rules apply to user-defined borrowing views: moving a non-`Copy`
`Wrapper` while a `View { data: &Wrapper }` is live is `SAQ1013`, while using
the view first and moving afterwards is accepted.

```text
$ cargo test -p saqima-typeck --quiet borrowing_views
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-typeck --quiet moving_an_owner
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-typeck --quiet returning_a_view
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-driver --test borrow_lifetimes --quiet
running 3 tests
...
test result: ok. 3 passed

$ cargo test -p saqima-typeck --quiet
running 176 tests
...
test result: ok. 176 passed

$ cargo test -p saqima-codegen-llvm --quiet
running 145 tests
...
test result: ok. 145 passed
```

Limitations: this round still relied on inferred lifetimes; explicit lifetime
parameters and outlives bounds were added later in 4co. The analysis is
flow-sensitive within one function and conservative at complex CFG joins; Box
drop glue was added later in 4ck, while general synchronous aggregate drop glue
remains partial.

## 4ch. Synchronous catch `resume()` at statement granularity

`catch` handlers may now call `resume()` to continue inside the catch body
instead of returning the handler's value and leaving the catch:

```sqi
var total = 0;
let _ = catch {
    total = total + 1;
    panic("boom");
    total = total + 2;
} with message {
    total = total + 10;
    resume();
};
// total == 13
```

Semantics and lowering:

- `resume()` in a catch handler is type-checked as `!` (it does not return) and
  is distinct from algebraic-effect `resume` because it takes no argument.
- A resumable catch body must have type `()` and must not declare locals
  (`SAQ1028`); only outer `var`s may be updated. This keeps the resumed frame
  well-defined: all locals are allocated in the function entry block and any
  statement containing a declaration is rejected up front.
- The synchronous lowering described here was extended to async catches in
  4ci; async bodies and handlers may suspend around the panic.
- Codegen lowers a resumable catch body to a small state machine inside the
  existing `setjmp` frame:
  - `state` starts at 0 and is set to `i + 1` before top-level statement `i`;
  - `dispatch` switches to the current statement, the tail, or `done`;
  - a panic longjmps to the handler; `resume()` branches to a re-entry label
    that re-pushes the panic frame and dispatches to `i + 1`;
  - a top-level statement that panics is abandoned, so resumption is
    statement-granularity, not a continuation of the interrupted expression;
  - a handler that returns without `resume()` keeps the previous behavior: its
    value is the catch result and the rest of the body is skipped.
- The handler is emitted with a `catch_resume_target`; the existing
  `IrExprKind::Resume` lowering branches there instead of calling the effect
  runtime. Nested effect handlers are unaffected because effect `resume` is
  only valid in an effect-handler method.

### Evidence

```text
$ saq build /tmp/catchresume ...
build=0
$ /tmp/catchresume/app
13
run=42
```

The body increments `total`, panics, and would add 2; the handler adds 10 and
resumes, then the remaining statement adds 2.

```text
$ saq build /tmp/catchresume-if ...
build=0
$ /tmp/catchresume-if/app
16
run=42
```

The panic is inside a top-level `if`; resume continues after the `if`.

```text
$ saq build /tmp/catchresume-neg1 ...
Error[SAQ1028]: a resumable catch body cannot declare locals; ...

$ saq build /tmp/catchresume-neg2 ...
Error[SAQ1005]: panic `resume` takes no arguments, found 1
```

The async variant is covered in 4ci; the earlier rejection was removed.

The old non-resumable behavior is unchanged:

```text
$ saq build /tmp/catchold ...
build=0
$ /tmp/catchold/app
11
run=42        # handler value 7 is the catch result; body stops at the panic
```

```text
$ cargo test -p saqima-codegen-llvm --quiet resumable_catch
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-typeck --quiet resumable_catch
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-typeck --quiet
running 178 tests
...
test result: ok. 178 passed

$ cargo test -p saqima-codegen-llvm --quiet
running 146 tests
...
test result: ok. 146 passed
```

Limitations: resumption is statement-granularity; a panicking top-level
statement is not re-entered, its result is unavailable, and a body that declares
locals cannot be resumed. Async resumption is covered in 4ci.

## 4ci. Async catch `resume()` across polls

The statement-level panic resume from 4ch now works in async functions, including
awaits before and after the panic:

```sqi
async fn recover() -> i32 {
    var total = 0;
    let _ = catch {
        total = total + 1;
        await yield_now();
        if total == 1 { panic("boom"); }
        total = total + 2;
        await yield_now();
        total = total + 4;
    } with message {
        await yield_now();
        total = total + 10;
        resume();
    };
    total              // 17
}
```

Task-state lowering:

- `AsyncCatchInfo`/`AsyncCatchPlan` now carry the catch's `resumable` flag.
- Resumable catches allocate a `resume_state: i32` task-state local. The
  existing catch `state` local remains the phase: `1` = body, `2` = handler,
  `3` = done. The prologue `catch_check` tests `state == 1` on every poll and
  re-creates the `setjmp` buffer and panic frame before dispatching to the
  saved poll/await state.
- `resume_state` is `100 + statement index`. Each top-level body statement
  stores the next index before running. A panic longjmps to the handler; the
  handler runs (and may await); `resume()` branches to `resume_reentry`, which
  restores `state = 1`, allocates a fresh `setjmp` buffer (the previous poll's
  stack buffer may be gone), pushes the frame and dispatches on `resume_state`.
- A body that suspends again after resume is protected because `state` is `1`
  when the next poll starts, so `catch_check` re-establishes the frame.
- Panic in the body tail stores `101 + count` before running; resumption then
  skips the tail and finishes the catch, matching the sync lowering.
- A handler that returns without `resume()` keeps the existing async behavior:
  its value becomes the catch result and the body stops at the panic.

### Evidence

```text
$ saq build /tmp/acatch1 ...
build=0
$ /tmp/acatch1/app
13
run=42          # no awaits, handler resume

$ saq build /tmp/acatch2 ...
build=0
$ /tmp/acatch2/app
113
run=42          # body await before panic, handler await before resume

$ saq build /tmp/acatch3 ...
build=0
$ /tmp/acatch3/app
17
run=42          # awaits before/after panic and in the handler

$ saq build /tmp/acatch-tail ...
build=0
$ /tmp/acatch-tail/app
13
run=42          # panic in the body tail; resume skips the tail
```

```text
$ cargo test -p saqima-codegen-llvm --quiet resumable_async
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-typeck --quiet resumable
running 3 tests
...
test result: ok. 3 passed

$ cargo test -p saqima-typeck --quiet
running 179 tests
...
test result: ok. 179 passed

$ cargo test -p saqima-codegen-llvm --quiet
running 147 tests
...
test result: ok. 147 passed
```

Negative tests still cover a resumable body declaring locals (`SAQ1028`),
`resume` with arguments (`SAQ1005`), and the async body-local case (`SAQ1028`).

Limitations: resumption remains statement-granularity (the interrupted
top-level statement is abandoned and its value is unavailable), resumable bodies
cannot declare locals, and a panic raised in the handler itself is not
re-caught by the same catch.

## 4cj. 128-bit integer literals

Integer literals were parsed into `i64`, so anything larger silently became
`0`. The literal pipeline now carries 128-bit values:

```sqi
let max_u: u128 = 340282366920938463463374607431768211455;
let hex_u: u128 = 0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF;
let max_i: i128 = 170141183460469231731687303715884105727;
let min_i: i128 = -170141183460469231731687303715884105728;
let u64_max: u64 = 18446744073709551615;
```

Frontend:

- `TypedExprKind::Int`/`IrExprKind::Int` and the pattern variants store
  `i128` bits instead of `i64`.
- `parse_int_literal_u128` strips `_`, handles `0x`/`0b`/`0o` prefixes and
  parses into `u128`; an unparsable value is `SAQ1004` instead of silently
  becoming zero.
- `check_literal` range-checks the magnitude against the expected integer type
  (`SAQ1004`). Without an expectation it keeps `i32` when the value fits, then
  falls back to `i64`, `i128` and `u128`.
- Negative literals are folded in `check_unary` before codegen: the magnitude
  is checked against the signed type's `max + 1`, so `i128::MIN` is accepted
  while `-1` in a `u128` context is rejected.
- `retype_int_literal` validates literals that initially default to `i32` but
  are later given a concrete type by call arguments, struct fields, binary
  operands, closure arguments or `coerce_to`.
- Match patterns use the same `u128` parser and range check against the
  scrutinee type.
- `u128` values above `i128::MAX` are stored as their two's-complement `i128`
  bits; the type distinguishes signedness, and LLVM receives the corresponding
  `i128` constant.

### Evidence

```text
$ saq build /tmp/i128lit ...
build=0
$ /tmp/i128lit/app
run=42
```

The program compares `u128::MAX` decimal and hex literals, `i128::MAX` decimal
and hex, `i128::MIN`, `u64::MAX`, and an unannotated 128-bit literal.

```text
$ saq build /tmp/i128pat ...
build=0
$ /tmp/i128pat/app
run=42
```

This covers `u128`/`i128` literals inside enum payloads, match patterns,
function returns and return-type expectations.

Out-of-range diagnostics:

```text
$ saq check /tmp/litneg-u128
Error[SAQ1004]: integer literal `340282366920938463463374607431768211456`
                does not fit in 128 bits

$ saq check /tmp/litneg-i128
Error[SAQ1004]: integer literal `170141183460469231731687303715884105728`
                does not fit in `i128`

$ saq check /tmp/litneg-u64
Error[SAQ1004]: integer literal `18446744073709551616` does not fit in `u64`

$ saq check /tmp/litneg-u8
Error[SAQ1004]: integer literal `256` does not fit in `u8`

$ saq check /tmp/litneg-neg
Error[SAQ1004]: integer literal `-1` does not fit in `u128`
```

```text
$ cargo test -p saqima-codegen-llvm --quiet 128_bit_integer
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-typeck --quiet 128_bit_integer
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-typeck --quiet out_of_range
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-typeck --quiet
running 181 tests
...
test result: ok. 181 passed

$ cargo test -p saqima-codegen-llvm --quiet
running 148 tests
...
test result: ok. 148 passed
```

Limitations: integer type suffixes are still consumed but ignored by the
frontend (the expected type comes from context); unannotated negative literals
default to `i32` and need an annotation for wider values; literal typing does
not perform arbitrary-precision arithmetic or constant folding.

## 4ck. Automatic drop glue for `Box<T>`

Un-moved boxes are now deallocated automatically:

```sqi
fn make() {
    let boxed = box_new(1);
    let _ = box_get(&boxed);
}   // saq_dealloc(boxed)

fn main() -> i32 {
    {
        let list = build_list(4);   // recursive List with Box tails
    }
    let live = allocator_live_count();   // 0
    if live == 0 { 42 } else { 1 }
}
```

Implementation:

- `DropPlan` gains a `boxed: Option<Ty>` case. `drop_plan(Box<T>)` is always
  droppable; `emit_drop_plan` loads the pointer, checks the ownership bit when
  one is supplied, drops the pointee through a generated
  `__saq_drop_<T>(ptr)` callback when `T` itself needs drop glue, then calls
  `saq_dealloc`.
- `drop_callback` inserts the callback name before emitting its body, so
  recursive types such as `List::Cons(i32, Box<List>)` generate a recursive
  runtime call instead of recursing at compile time.
- Sync scope exit collects the `let` locals declared directly in each
  `IrBlock`, drops them in reverse declaration order, and marks them moved so
  the function-end drop does not run twice. Function return still drops all
  active locals/params through `emit_sync_drops`.
- Async drop bits already cover every type with a `DropPlan`; `Box` locals and
  results now receive bits and are deallocated when a task finishes, returns or
  is destroyed. `box_take`/`box_free` clear the bit when they consume a box.
- A local initialized from `box_get` is treated as an alias: `box_get` returns
  a copy of `T`, which may alias owning box fields. `box_get_aliased_locals`
  scans the body and excludes those locals from sync/async drop glue, avoiding
  double frees for patterns such as `box_get(&tail)` over a boxed list.

### Evidence

```text
$ saq build /tmp/boxdrop1 --allocator tracking ...
build=0
$ /tmp/boxdrop1/app
run=42          # function-end drop, no explicit free

$ saq build /tmp/boxdrop2 --allocator tracking ...
build=0
$ /tmp/boxdrop2/app
run=42          # inner block scope exit

$ saq build /tmp/boxdrop3 --allocator tracking ...
build=0
$ /tmp/boxdrop3/app
run=42          # recursive boxed List dropped from an inner block

$ saq build /tmp/boxdrop4 --allocator tracking ...
build=0
$ /tmp/boxdrop4/app
run=42          # Box<Box<i32>>, box_take results and aliased box_get

$ saq build /tmp/boxdrop5 --allocator tracking ...
build=0
$ /tmp/boxdrop5/app
run=42          # Box stored in a struct field

$ saq build /tmp/boxdrop6 --allocator tracking ...
build=0
$ /tmp/boxdrop6/app
run=42          # Box returned from a function and dropped at scope exit

$ saq build /tmp/boxdrop7 --allocator tracking ...
build=0
$ /tmp/boxdrop7/app
run=42          # explicit box_free/box_take do not get dropped twice

$ saq build /tmp/boxdrop-async --allocator tracking ...
build=0
$ /tmp/boxdrop-async/app
run=42          # async task completion drops its Box local
```

```text
$ cargo test -p saqima-codegen-llvm --quiet drops_boxes
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-typeck --quiet using_a_box_after
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-typeck --quiet
running 182 tests
...
test result: ok. 182 passed

$ cargo test -p saqima-codegen-llvm --quiet
running 150 tests
...
test result: ok. 150 passed
```

Negative tests cover `box_get` after `box_take`/`box_free` (`SAQ1013`).

Limitations: `box_get` copies that contain owning boxes are aliases, not new
owners; moving such an alias into another owner can still double-free. The
codegen-order-based sync tracking described here was replaced by runtime ownership
flags and break/continue scope cleanup in 4cm.

## 4cl. Generic function values

A generic function has no address until its type arguments are known. The
compiler now monomorphizes at the use site:

```sqi
fn id<T>(value: T) -> T { value }

let f: fn(i32) -> i32 = id;
let g = id::<i64>;
let h = make_id();          // fn make_id() -> fn(i32) -> i32 { id }
```

Frontend:

- `TypedExprKind::GenericFunction { module, name, type_args }` records the
  definition and chosen type arguments.
- `check_path` detects a function with `generic_params` and either:
  - unifies the signature with an expected `Ty::Fn` (parameters and return),
    or
  - resolves explicit turbofish arguments (`id::<i64>`); the parser now accepts
    `::<...>` in paths.
- Missing expectations, arity/type mismatches and still-generic type arguments
  are `SAQ1004`. Async generic values are covered in 4cn.
- Generic bounds are checked for the inferred concrete arguments and effects
  are recorded at value creation.

Codegen:

- `rewrite_expr` turns `IrExprKind::GenericFunction` into
  `IrExprKind::Function(specialized)` through `FunctionResolver::specialize`.
- The resolver queues a concrete body, substitutes parameter/local/result
  types and emits it in the local module, so the value is an ordinary function
  pointer to `@saq_<local>_<specialized>`.
- Imported generic definitions use the same path; the project supplies the
  external generic body and the specialization is emitted into the importing
  module.
- The value then flows through the existing indirect-call, struct-field and
  return-value paths.

### Evidence

```text
$ saq build /tmp/genfn ...
build=0
$ /tmp/genfn/app
run=42
```

Covers `let f: fn(i32) -> i32 = id`, a second `i64` instantiation, passing `id`
to an `fn(i32) -> i32` parameter, storing it in a struct field, and an indirect
call through the field.

```text
$ saq build /tmp/genfn-explicit ...
build=0
$ /tmp/genfn-explicit/app
run=42          # id::<i32>

$ saq build /tmp/genfn-ret ...
build=0
$ /tmp/genfn-ret/app
run=42          # generic value returned from a function

$ saq build /tmp/genfn-import ...
build=0
$ /tmp/genfn-import/app
run=42          # imported lib::id specialized in app.main
```

Negative diagnostics:

```text
$ saq check /tmp/genfn-noexpect
Error[SAQ1004]: generic function `id` needs a concrete `fn(...)` type or
                explicit type arguments

$ saq check /tmp/genfn-mismatch
Error[SAQ1004]: generic function `id` has type `fn(i32) -> i32`, not
                `fn(i32) -> i64`

Async generic values were later implemented in 4cn; the earlier rejection was
removed.

$ saq check /tmp/genfn-genericouter
Error[SAQ1004]: generic function `id` needs concrete type arguments; generic
                function values inside generic functions are not supported yet
```

```text
$ cargo test -p saqima-codegen-llvm --quiet generic_function_values
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-typeck --quiet generic_function_values
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-driver --test generic_function_values --quiet
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-typeck --quiet
running 184 tests
...
test result: ok. 184 passed

$ cargo test -p saqima-codegen-llvm --quiet
running 151 tests
...
test result: ok. 151 passed
```

Limitations: explicit type arguments must use the `::<...>` turbofish form;
`id<T>` is still parsed as a comparison. Generic function values that still
contain type parameters are rejected. Effects are recorded where the value is
created, not where the indirect call happens. Async values are covered in 4cn.

## 4cm. Path-sensitive, scope-complete synchronous drop glue

Synchronous drops previously used codegen-time `moved`/`initialized` sets. A
move in one branch marked the local moved for the whole function, so the other
branch leaked; `break`/`continue` skipped inner-scope drops. Box and user-defined
aggregate drops now use runtime ownership flags:

```text
%sync_flags = alloca i32      ; one bit per droppable local
store i32 0, ptr %sync_flags
```

- `sync_drop_bits` assigns a bit to each droppable non-alias local (Box, structs
  with custom `Drop`/droppable fields, enums with droppable payloads).
- The bit is set on `let` initialization, on droppable parameters at function
  entry, and after assignment. Loading a droppable local by value clears it
  (move). `box_take`/`box_free` therefore transfer ownership correctly.
- `emit_sync_drop_local` tests the bit, drops through the type's `DropPlan`
  (custom Drop, fields, enum payloads, Box dealloc), then clears the bit.
  Branch merges are naturally path-sensitive because the flag lives in memory.
- Assignment to a droppable local drops the previous value before storing the
  new one (self-assignment is skipped).
- `sync_block_scopes` records the locals declared by each `IrBlock`.
  `loop_scope_depths` marks the scope depth outside the current loop;
  `break`/`continue` drop every inner scope down to that depth. Array and
  `Vec<T>` `for` bodies push the loop variable into an extra scope, set its bit
  per iteration and drop it on normal iteration exit, continue, or break.
- `sync_active` is false while emitting async functions, so fallback `gen_expr`
  paths in async lowering cannot accidentally use the synchronous flags.

### Evidence

```text
$ saq build /tmp/droppath1 --allocator tracking ...
build=0
$ /tmp/droppath1/app
0
0
run=42          # move on one branch, keep/drop on the other; both released
```

```text
$ saq build /tmp/droppath2 --allocator tracking ...
build=0
$ /tmp/droppath2/app
run=42          # Box break and continue inner-scope cleanup
```

```text
$ saq build /tmp/droppath3 --allocator tracking ...
build=0
$ /tmp/droppath3/app
7
7
run=42          # custom Drop: moved into consume vs dropped in the other branch
```

```text
$ saq build /tmp/droppath4 ...
build=0
$ /tmp/droppath4/app
1
2
run=42          # assignment drops the old Resource, then the new one at scope exit
```

```text
$ saq build /tmp/droppath5 ...
build=0
$ /tmp/droppath5/app
1
2
run=42          # continue drops the iteration-local Resource
```

Negative test: using a box after a branch moved it reports
`SAQ1013: cannot borrow moved value`.

```text
$ cargo test -p saqima-codegen-llvm --quiet sync_drop_flags
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-codegen-llvm --quiet break_and_continue
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-typeck --quiet branch_moves
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-typeck --quiet
running 185 tests
...
test result: ok. 185 passed

$ cargo test -p saqima-codegen-llvm --quiet
running 153 tests
...
test result: ok. 153 passed
```

Limitations: the ownership mask is an `i32`, so at most 31 droppable locals are
tracked per function (the async drop mask has the same limit); `box_get`
aliases are still excluded from ownership; and dropping a field moved out of a
still-owned aggregate is not modeled separately. Async functions retain their
existing task-state drop-bit machinery.

## 4cn. Async generic function values

An async function value has a different ABI from a plain function: the concrete
body is a `_create`/`_poll`/`_result`/`_destroy` state machine. The value is now
exposed through a generated wrapper:

```sqi
async fn id<T>(value: T) -> T {
    await yield_now();
    value
}

fn main() -> i32 {
    let f: fn(i32) -> i32 = id;   // generic async value
    f(42)                          // blocking bridge -> 42
}
```

Type checking:

- `check_generic_function_value` no longer rejects `signature.is_async`.
- The value type stays `fn(params) -> R` (where `R` is the async function's
  result type), inferred from the expected `fn(...)` type or `id::<T>`.
- Existing generic-value errors still apply: missing expectation, arity/type
  mismatch, unresolved type parameters, and generic values with still-generic
  type arguments.

Codegen:

- The generic body is monomorphized first via `FunctionResolver::specialize`,
  so the concrete async function has its own task state machine.
- `gen_expr Function` detects an async definition (local, imported or a
  specialization) and emits/caches a wrapper
  `__saq_async_value_<module>__<fn>`:
  ```text
  define R @wrapper(params) {
    %task = call ptr @f_create(params)
    poll until @f_poll(%task) == 1
    %value = call R @f_result(%task)   ; omitted for ()
    call void @f_destroy(%task)
    ret R %value
  }
  ```
- The wrapper is emitted after the state-machine functions and is a normal
  function pointer for struct fields, call arguments, return values and
  indirect calls. Imported async generic functions specialize their body into
  the importer and get the same wrapper.

### Evidence

```text
$ saq build /tmp/agenfn1 ...
build=0
$ /tmp/agenfn1/app
run=42
```

`i32`, `i64` and `id::<u8>` instantiations of one async generic function.

```text
$ saq build /tmp/agenfn2 ...
build=0
$ /tmp/agenfn2/app
run=42          # async main calling an async generic value

$ saq build /tmp/agenfn3 ...
build=0
$ /tmp/agenfn3/app
run=42          # async generic value returned from a function

$ saq build /tmp/agenfn-import ...
build=0
$ /tmp/agenfn-import/app
run=42          # imported async generic value

$ saq build /tmp/agenfn-plain ...
build=0
$ /tmp/agenfn-plain/app
run=42          # non-generic async value uses the same wrapper

$ saq build /tmp/agenfn-unit ...
build=0
$ /tmp/agenfn-unit/app
done
run=42          # unit-returning async value
```

```text
$ cargo test -p saqima-codegen-llvm --quiet async_generic_function
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-typeck --quiet async_generic_function
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-driver --test generic_function_values --quiet
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-typeck --quiet
running 186 tests
...
test result: ok. 186 passed

$ cargo test -p saqima-codegen-llvm --quiet
running 154 tests
...
test result: ok. 154 passed
```

Limitations: an indirect async function-value call runs the blocking
`create → poll → result → destroy` bridge and returns `R`; it does not return
`Task<R>` and does not yield to the caller's executor. The wrapper follows the
v0 sync-call bridge, so it is useful for adapting async functions to
callbacks/adapters but cannot be awaited as a task value. Async generic values
inside generic functions still require concrete type arguments.

## 4co. Explicit lifetime parameters and bounds

Lifetime syntax now has a semantic path instead of being parsed and discarded:

```sqi
fn first<'a>(a: &'a i32, b: &'a i32) -> &'a i32 { b }
fn rebind<'a: 'b, 'b>(a: &'a i32) -> &'b i32 { a }
fn keep<'a, T: 'a>(value: &'a T) -> &'a T { value }
struct Pair<'a> { left: &'a i32, right: &'a i32 }
```

Frontend:

- `Type::Ref` stores an optional lifetime; `&'a T` and `&'a mut T` preserve it.
- `GenericParam` gains `lifetime_bounds`; `parse_generics` accepts `'a`, `'a: 'b`
  and `T: 'a`.
- Type checking splits lifetime parameters from type parameters:
  `FnSig.lifetime_params`, `StructInfo.lifetime_params`,
  `EnumInfo.lifetime_params`. Calls no longer try to infer `'a` as a type
  argument.
- Declarations are validated: duplicate lifetime parameters, undeclared
  lifetimes in references, and undeclared lifetime bounds report `SAQ1004`.
- Interface formatting/parsing preserves `&'a T`; imported signatures and
  methods split lifetime parameters in the driver, so cross-module calls work.
- `TypedParam.lifetime`, `TypedFunction.return_lifetime` and
  `TypedFunction.lifetime_bounds` carry the erased metadata to borrow checking.

Borrow checking:

- A returned reference with an explicit return lifetime must originate from a
  parameter whose declared lifetime outlives it (`lifetime_outlives`, including
  transitive `'a: 'b` bounds and `'static`). Direct returns and returned local
  aliases are both checked; mismatches report
  `SAQ1020: returned reference has lifetime 'a, but its source parameter has
  lifetime 'b`.
- Storage-lifetime rules for locals remain unchanged, and elided lifetimes keep
  using NLL inference.

### Evidence

```text
$ saq build /tmp/lifetimegood ...
build=0
$ /tmp/lifetimegood/app
run=42          # first/reborrow with matching explicit lifetimes

$ saq build /tmp/lifetimeimport ...
build=0
$ /tmp/lifetimeimport/app
run=42          # imported lib::first<'a> via .smi lifetime metadata

$ saq build /tmp/lifetimestruct ...
build=0
$ /tmp/lifetimestruct/app
run=42          # struct Pair<'a>

$ saq build /tmp/lifetimebounds ...
build=0
$ /tmp/lifetimebounds/app
run=42          # 'a: 'b and T: 'a bounds
```

Negative diagnostics:

```text
$ saq check /tmp/lifetimebad
Error[SAQ1020]: returned reference has lifetime `'a`, but its source parameter
                has lifetime `'b`

$ saq check /tmp/lifetimeundecl
Error[SAQ1004]: undeclared lifetime `'missing`

$ saq check /tmp/lifetimeboundsbad
Error[SAQ1004]: undeclared lifetime bound `'missing`
```

```text
$ cargo test -p saqima-codegen-llvm --quiet explicit_lifetimes
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-typeck --quiet explicit_lifetimes
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-driver --test explicit_lifetimes --quiet
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-typeck --quiet
running 188 tests
...
test result: ok. 188 passed

$ cargo test -p saqima-codegen-llvm --quiet
running 155 tests
...
test result: ok. 155 passed
```

Limitations: higher-ranked lifetimes (`for<'a>`) are not supported. Use-site
lifetime arguments on named types were added later in 4cq. Struct/enum lifetime
parameters are validated at declaration but not tracked as part of the value
type at construction; NLL still governs those references. The explicit outlives
rule covers returned references, not arbitrary variance/field projections.

## 4cp. Unsafe blocks, unsafe functions and FFI

Unsafe is now enforced rather than just recorded in metadata. Calls to
`unsafe fn` (including `unsafe extern "C"` FFI declarations) require an
enclosing unsafe context; ordinary C-runtime intrinsic calls remain safe:

```sqi
unsafe fn danger(value: i32) -> i32 { value }
unsafe fn read(ptr: *const i32) -> i32 { *ptr }  // raw deref allowed in unsafe fn
fn safe_read(ptr: *const i32) -> i32 { *ptr }    // SAQ1036: needs unsafe

fn main() -> i32 {
    unsafe { danger(40) }
}
```

Frontend:

- `Expr::UnsafeBlock { block, span }` parses `unsafe { ... }`; formatter, lint
  and LSP traverse it.
- Type checking tracks `unsafe_depth`. An `unsafe fn` body starts at depth 1;
  each `unsafe` block increments/decrements it.
- `FnSig.is_unsafe` and `TypedFunction`/`IrFunction.is_unsafe` carry the flag.
  Local functions, methods and trait/effect methods populate it; interface
  formatting already emits `unsafe ` and the importing driver parses it.
- Checks (`SAQ1036: this operation requires an unsafe block`):
  - direct calls to `unsafe fn`;
  - method calls to unsafe methods;
  - calls to `unsafe extern "C"` / `#[ffi(C)]` declarations;
  - raw-pointer dereferences (`*ptr` where `ptr: *const/*mut T`);
  - creating a function value from an unsafe function outside an unsafe context.
- Calling an unsafe function inside an `unsafe fn` body is allowed; nested
  `unsafe` blocks are accepted.
- `examples/ffi.sqi` now wraps its `abs` call in `unsafe { ... }`.

### Evidence

```text
$ saq build /tmp/unsafegood ...
build=0
$ /tmp/unsafegood/app
run=42          # unsafe { danger() }

$ saq build /tmp/unsafebad ...
Error[SAQ1036]: this operation requires an `unsafe` block

$ saq build /tmp/unsaferaw ...
build=0         # unsafe fn body dereferences a raw pointer
run=0

$ saq build /tmp/unsaferawbad ...
Error[SAQ1036]: this operation requires an `unsafe` block

$ saq build /tmp/unsafeouter ...
build=0
$ /tmp/unsafeouter/app
run=42          # unsafe fn body calls another unsafe fn

$ saq build /tmp/ffiunsafe ...
build=0
run=42          # ordinary extern "C" abs inside an unsafe block

$ saq build /tmp/ffiunsafebad2 ...
Error[SAQ1036]: this operation requires an `unsafe` block
# unsafe extern "C" abs called without unsafe
```

```text
$ cargo test -p saqima-codegen-llvm --quiet unsafe_blocks
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-typeck --quiet unsafe_contexts
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-typeck --quiet unsafe_operations
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-driver --test unsafe_functions --quiet
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-typeck --quiet
running 190 tests
...
test result: ok. 190 passed

$ cargo test -p saqima-codegen-llvm --quiet
running 156 tests
...
test result: ok. 156 passed
```

Limitations: raw pointer values cannot yet be created from references or
integers beyond the existing numeric-cast rules, so most raw-pointer programs
are FFI-shaped; unsafe blocks do not carry extra ABI/runtime state, and C
exports/contracts remain pending.

## 4cq. Use-site lifetime arguments on named types

Named types now accept explicit lifetime arguments:

```sqi
struct Pair<'a> { left: &'a i32, right: &'a i32 }
fn get<'a>(pair: Pair<'a>) -> &'a i32 { pair.left }
fn use_static(pair: Pair<'static>) -> i32 { *pair.right }
```

Frontend:

- `Path` gains `lifetime_args: Vec<String>` (serde default).
- `parse_type_args` accepts a mix of lifetime arguments and type arguments
  (`Pair<'a, T>`); parser paths keep the two lists separate.
- Type checking validates:
  - the number of lifetime arguments when any are supplied;
  - that a type with no lifetime parameters does not receive lifetime arguments;
  - that each lifetime is declared in the current function/type scope or is
    `'static`/`'_`.
- Lifetime arguments are erased from `Ty` (they do not affect layout, equality,
  dispatch or codegen), but they remain in interface signatures.
- AST/interface formatting emits `Pair<'a>`; the driver's interface parser
  splits lifetime arguments from type arguments and reconstructs
  `Struct`/`Enum` (no type args) or `Generic` (with type args).

### Evidence

```text
$ saq build /tmp/lifetimetype ...
build=0
$ /tmp/lifetimetype/app
run=40          # Pair<'_> at a value annotation and Pair<'a> in a function

$ saq build /tmp/lifetypeimport ...
build=0
$ /tmp/lifetypeimport/app
run=40          # imported Pair<'a>/Pair<'static> signatures

$ saq build /tmp/lifetimetypecount ...
Error[SAQ1004]: type `Pair` expects 1 lifetime argument(s), found 2
```

The driver lifetime test now uses `Pair<'a>` and `Pair<'static>` across
`lib.sqi` and `app.main`, including a library function
`first_pair<'a>(pair: Pair<'a>) -> &'a i32`.

```text
$ cargo test -p saqima-codegen-llvm --quiet use_site_lifetime
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-typeck --quiet use_site_lifetime
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-typeck --quiet bad_use_site_lifetime
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-driver --test explicit_lifetimes --quiet
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-typeck --quiet
running 192 tests
...
test result: ok. 192 passed

$ cargo test -p saqima-codegen-llvm --quiet
running 157 tests
...
test result: ok. 157 passed
```

Limitations: lifetime arguments are annotations/validation only; they are not
part of the erased `Ty`, so constructing `Pair<'static>` from non-static
references is not rejected by this rule (NLL still checks actual borrows).
Higher-ranked lifetimes remain unsupported.

## 4cr. Synchronous `requires` / `ensures` contracts

Design-by-contract clauses from the draft are now parsed, checked and lowered:

```sqi
fn divide(a: i32, b: i32) -> i32
    requires b != 0
    ensures result * b == a
{
    a / b
}
```

Frontend:

- `FnDef.contract: Contract { requires: Vec<Expr>, ensures: Vec<Expr> }`
  (serde default, omitted when empty).
- The parser accepts repeated `requires <expr>` / `ensures <expr>` clauses
  between the signature and the body. Contract expressions are parsed with
  struct-init suppression so the body `{` cannot be swallowed as a struct
  literal (`ensures result > a { a }`).
- The formatter emits each clause on its own line and is idempotent.
- Type checking adds the clauses to `TypedFunction`:
  - `requires` is checked in parameter scope;
  - `ensures` binds `result` to the declared return type before checking;
  - non-`bool` clauses report `SAQ1038`;
  - async functions and body-less declarations with clauses report `SAQ1028`.
- Contract expressions participate in body-cache dependency tracking and
  `shift_function_spans`.
- Contracts are not part of `.smi`: they are implementation checks in the
  defining module, while callers only see the ordinary signature.

IR/codegen:

- `IrFunction` carries `requires`, `ensures` and `contract_result` (the local
  id bound to `result`).
- Checks are emitted after parameter stores, so `requires` can read parameters:
  ```text
  br i1 %cond, label %pass, label %fail
  fail:
    call void @saq_panic(ptr @.str.requires)
    unreachable
  pass:
  ```
  `requires failed in <function>` / `ensures failed in <function>` follow the configured
  panic strategy, so they are catchable with `catch` and become SIGABRT under
  `--panic abort`.
- `ensures` runs on the tail expression, every explicit `return`, and the
  implicit unit return. The returned operand is first stored into the
  `contract_result` local, which is excluded from sync/async drop flags so the
  contract slot does not double-drop a droppable return value.
- Generic functions substitute contract expressions before emission; imported
  function bodies keep their checks when linked into the importing module.

### Evidence

```text
$ saq build /tmp/contracts1 ...
build=0
$ /tmp/contracts1/app
42
7
8
run=42
```

`divide(42, 1)` satisfies both clauses; `divide(1, 0)` fails `requires`;
`wrong(3)` fails `ensures`; both failures are caught by `catch`.

```text
$ saq build /tmp/contracts2 ...
build=0
$ /tmp/contracts2/app
5
42
run=42
```

Covers a struct field in `requires`, `result.field` in `ensures`, a droppable
return value, and an `ensures` failure on an early `return`.

```text
$ saq build /tmp/contracts-generic ...
build=0
$ /tmp/contracts-generic/app
run=42
```

Shows `ensures result.value == value` on a generic wrapper after
monomorphization.

```text
$ saq check /tmp/contract-nonbool
Error[SAQ1038]: `requires` expression must have type `bool`, found `i32`

$ saq check /tmp/contract-async
Error[SAQ1028]: contracts on async functions are not supported yet

$ saq check /tmp/contract-extern
Error[SAQ1028]: contracts require a function body

$ saq check /tmp/contract-unknown
Error[SAQ1002]: unknown name `missing`
```

```text
$ cargo test -p saqima-format --quiet contracts
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-typeck --quiet contracts
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-codegen-llvm --quiet runtime_contracts
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-driver --test contracts --quiet
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-typeck --quiet
running 194 tests
...
test result: ok. 194 passed

$ cargo test -p saqima-codegen-llvm --quiet
running 158 tests
...
test result: ok. 158 passed
```

Limitations: contracts are synchronous only; async `requires`/`ensures` and
contracts on trait methods or foreign declarations are rejected. `ensures` also
runs on error/`?` returns, so it must account for every return value. Contract
expressions are type-checked but not run through the borrow/drop CFG, and they
are not part of `.smi` or canonical ABI. Struct invariants and compile-time
verification remain pending.

## 4cs. C-exported Saqima definitions

The draft's `#[ffi(C)] pub extern "C" fn` form now works end to end:

```sqi
#[ffi(C)]
pub extern "C" fn add(a: i32, b: i32) -> i32 { a + b }

#[ffi(C)]
pub extern "C" fn peek(ptr: *const i32) -> i32 { unsafe { *ptr } }

#[ffi(C)]
pub extern "C" fn notify(value: i32) { println_i32(value); }
```

Frontend:

- A C ABI function with a body is no longer rejected. It is checked as a
  normal Saqima function (so internal calls, contracts and `unsafe` all work)
  and marked `is_ffi_export` on `TypedFunction`/`IrFunction` (serde default,
  omitted when false).
- Declarations without a body keep the previous behaviour: module is set to
  `__c`, the symbol is declared unmangled and calls require `unsafe` when the
  declaration is `unsafe`.
- Export validation reuses the declaration rules: only `C`, no generics,
  async, effects, `self` or `mut` parameters, and only C-safe 8/16/32/64-bit
  integers, `usize`/`isize`, floats, raw pointers and references (`SAQ1029`).
  Exported definitions must additionally be `pub`, and `main` cannot be
  exported (`SAQ1029`).
- A public C-exported function is still a normal item in `.smi`; importers see
  the ordinary signature and call its mangled symbol.

Codegen:

- The Saqima body keeps its internal symbol (`saq_<module>_<name>`). After all
  functions are emitted, an unmangled C wrapper named after the function is
  emitted:

  ```text
  define i32 @add(i32 %arg0, i32 %arg1) {
  entry:
    %result = call i32 @saq_demo_add(i32 %arg0, i32 %arg1)
    ret i32 %result
  }
  ```

- Unit results call the internal function and `ret void`; pointer/reference
  parameters become `ptr`. Duplicate exports within a module and `main` are
  rejected defensively in codegen too.
- Exported names live in the final link's C namespace, so they must be unique
  across modules; that global collision is reported by the linker.

### Evidence

```text
$ saq build /tmp/cexport-proj ...
build=0
$ /tmp/cexport-proj/app
run=42
```

`lib.sqi` exports `add`/`peek`/`notify`; `app.main` calls `add` normally.

```text
$ nm -g cache/project-modules/obj/<lib>.o
0000000000000068 T _add
0000000000000078 T _notify
0000000000000088 T _peek
```

A C caller linking the module object and runtime:

```c
extern int add(int, int);
extern int peek(const int *);
extern void notify(int);

int main(void) {
    int value = 40;
    notify(value + 2);
    if (add(value, 2) != 42) { return 1; }
    if (peek(&value) != 40) { return 2; }
    return 42;
}
```

```text
$ clang module.o c_main.o runtime/multishot.c runtime/tasks.c -o c_app -pthread
$ ./c_app
42
c_run=42
```

The C caller exercises value parameters, a raw-pointer parameter, a unit
return, the unmangled wrapper symbols and the exported body's `println_i32`.

Negative diagnostics:

```text
$ saq check /tmp/cexport-nonpub
Error[SAQ1029]: C ABI exported functions must be public

$ saq check /tmp/cexport-main
Error[SAQ1029]: the `main` function cannot be a C export
```

```text
$ cargo test -p saqima-typeck --quiet c_ffi
running 6 tests
......
test result: ok. 6 passed

$ cargo test -p saqima-codegen-llvm --quiet exports_c_abi
running 1 test
.
test result: ok. 1 passed
```

The codegen test generates the wrapper IR, compiles the module object, compiles
and links a C `main`, runs it, and asserts exit code 42 and stdout `42\n`.

Limitations: exported wrappers only cover the scalar/pointer C-safe surface;
there is no header generation, variadic/callback support, ownership transfer
metadata or stable plugin ABI. Panics/contract failures inside an exported
body unwind into the C caller, which is not a stable cross-language contract.
C symbol names are the function names, so global uniqueness is required.

## 4ct. Higher-ranked lifetimes

`for<'a>` binders now work on function-pointer types and where predicates:

```sqi
struct Holder { f: for<'a> fn(&'a i32) -> &'a i32 }

fn identity<'a>(value: &'a i32) -> &'a i32 { value }
fn apply(f: for<'a> fn(&'a i32) -> &'a i32, value: &i32) -> i32 { *f(value) }
fn make() -> for<'a> fn(&'a i32) -> &'a i32 { identity }
fn use_where<T>(value: T) -> T where for<'a> T: Marker { value }
```

Frontend:

- `Type::Fn` gains `for_lifetimes: Vec<String>` (serde default).
- `WherePredicate` gains `for_lifetimes` (serde default).
- The parser accepts `for<'a, 'b>` before `fn(...)` types and before the type
  of a where predicate. `for` before any other type is a parse error; nested
  binders are rejected.
- The AST and interface formatters emit the binder, and the driver's interface
  parser recognizes `for<...> fn(...)` so imported signatures round-trip.
- `format_type` for references now preserves explicit lifetimes in the source
  formatter instead of dropping `'a`.

Type checking:

- A `for<'a>` binder extends the lifetime scope for the nested function
  parameters/return type or the where predicate. Every referenced lifetime in
  that scope must be bound or declared by the enclosing function/type
  (`SAQ1004`).
- Duplicate binder names and binders that shadow an outer lifetime are
  `SAQ1004`. Binder names are validated but erased from `Ty`.
- Use-site lifetime arguments nested under a bound function type use the same
  extended scope, so `for<'a> fn(Pair<'a>)` validates.
- Simple `T: Trait` where predicates are merged into
  `FnSig.generic_bounds`, so call-site bound checking now enforces them
  (`SAQ1018` when a concrete argument does not implement the trait). HRTB
  lifetime arguments on the bound are validated in the binder scope.
- Codegen sees the usual erased `Ty::Fn`; the binder and lifetime arguments
  have no runtime or ABI representation.

### Evidence

```text
$ saq build /tmp/hrtb1 ...
hrtb_build=0
$ /tmp/hrtb1/app
hrtb_run=42
```

Covers a `for<'a> fn` type annotation, a struct field, a parameter, a function
return type, an indirect call through each, and a `where for<'a> T: Marker`
bound whose satisfaction is checked (`need(1)` fails while `need(Value)` works).

`/tmp/hrtb1` computes
`apply(identity, &x) + *f(&x) + *(holder.f)(&x) + *g(&x) + wrapped.v - 127`.

```text
$ saq build /tmp/hrtb-import ...
build=0
$ /tmp/hrtb-import/app
run=42
```

The imported `.smi` signature is:

```text
fn apply(f: for<'a> fn(&'a i32) -> &'a i32, value: &i32) -> i32
```

Negative diagnostics:

```text
$ saq check /tmp/hrtb-undecl
Error[SAQ1004]: undeclared lifetime `'b`

$ saq check /tmp/hrtb-shadow
Error[SAQ1004]: higher-ranked lifetime `'a` shadows an outer lifetime

$ saq check /tmp/hrtb-dup
Error[SAQ1004]: duplicate higher-ranked lifetime `'a`

$ saq check /tmp/hrtb-parse
Error: parse error ... `for<...>` binders are only supported on function pointer types

$ saq check /tmp/hrtb-wherebound
Error[SAQ1018]: type `i32` does not implement trait `Marker`

$ saq check /tmp/hrtb-whereundecl
Error[SAQ1004]: undeclared lifetime `'missing`
```

```text
$ cargo test -p saqima-typeck --quiet higher_ranked
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-codegen-llvm --quiet higher_ranked
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-format --quiet higher_ranked
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-driver --test higher_ranked_lifetimes --quiet
running 1 test
.
test result: ok. 1 passed
```

Limitations: the binder is validation-only and erased, so arbitrary
inter-parameter higher-ranked relationships are not proved by the borrow
checker; the checker enforces declaration/escape rules and NLL storage rules.
`dyn for<'a> Trait<'a>` and higher-ranked impl headers are not parsed yet.
Where-clause bounds are merged for local/imported body checking only when the
predicate target is a simple generic parameter; predicates on compound types
are validated but not enforced. Trait method declarations and extern
declarations do not run the body-oriented lifetime validator.

## 4cu. Struct invariants

Named-field structs can declare invariants after their fields:

```sqi
struct Range {
    start: i32,
    end: i32,
    invariant { self.start <= self.end }
}
```

Frontend:

- `StructDef` gains `invariants: Vec<Block>`; the parser accepts one or more
  `invariant { ... }` clauses only after all fields.
- The formatter emits invariants after fields and remains idempotent.
- Type checking binds `self` to the struct type and checks each clause:
  - the block must be a single expression without statements (`SAQ1028`);
  - it must have type `bool` (`SAQ1038`);
  - it may not declare or reference locals other than `self` (`SAQ1028`);
  - generic structs and tuple structs report `SAQ1028` for now.
- Typed invariants and the `self` local id are stored on `StructInfo`; they are
  implementation detail and are not serialized into `.smi`.

Codegen:

- `StructInit` already builds the value in an alloca; invariant checks run
  after all fields are stored and before the value is loaded. `self` is mapped
  to that slot for the invariant expression.
- Direct assignments are checked after the store:
  - assignment to a whole struct local;
  - field assignment, using the containing struct's slot/pointer;
  - index/deref assignment where the assigned place is a struct.
- A failed check calls `saq_panic`/`saq_panic_abort` with
  `invariant failed in <Struct>`, so `catch` can recover.
- Project codegen merges all modules' `StructInfo` values, so constructing an
  imported struct in another module still runs the defining module's invariant.

### Evidence

```text
$ saq build /tmp/invariant1 ...
build=0
$ /tmp/invariant1/app
0
run=26
```

The program covers a successful construction, a failing construction caught by
`catch` (7), a whole-struct assignment whose new value fails construction (8),
a failing field assignment (9), and a succeeding field assignment (0). The
return value is `ok.end + failures = 2 + 7 + 8 + 9 = 26`.

```text
$ saq build /tmp/invariant-import ...
build=0
$ /tmp/invariant-import/app
run=17
```

`lib::make` and the importing module's `Range { ... }` both run the invariant;
the failures return 7 and 8 and the good value contributes `end == 2`.

Negative diagnostics:

```text
$ saq check /tmp/inv-nonbool
Error[SAQ1038]: struct invariant must have type `bool`, found `i32`

$ saq check /tmp/inv-stmts
Error[SAQ1028]: a struct invariant must be a single expression without statements

$ saq check /tmp/inv-generic
Error[SAQ1028]: struct invariants on generic structs are not supported yet

$ saq check /tmp/inv-order
Error: parse error ... fields must be declared before struct invariants
```

```text
$ cargo test -p saqima-typeck --quiet struct_invariants
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-codegen-llvm --quiet struct_invariants
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-format --quiet struct_invariants
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-driver --test struct_invariants --quiet
running 1 test
.
test result: ok. 1 passed
```

Limitations: invariants are limited to non-generic named-field structs and a
single boolean expression with no local declarations. Checks run after
construction and direct assignments, but not after `&mut` method calls or
mutations through references (field assignment through `&mut` is itself not
supported by the checker yet). Invariant expressions are type-checked but not
effect- or borrow-analyzed, are not part of `.smi`, and cannot be verified at
compile time. Async construction/assignment uses the same codegen path but is
not separately covered yet.

## 4cv. Async `requires` / `ensures`

Async functions now accept contracts:

```sqi
async fn divide(a: i32, b: i32) -> i32
    requires b != 0
    ensures result * b == a
{
    await yield_now();
    await yield_now();
    a / b
}
```

Frontend:

- The `contracts on async functions are not supported yet` rejection was
  removed. Async contracts are checked in the async function's parameter scope;
  `ensures` still binds `result` to the return type.
- Contract expressions are marked while checking; `await` inside a clause
  reports `SAQ1028` with `contract expressions cannot use await` because
  clauses are evaluated synchronously at the poll boundaries.
- Non-`bool` clauses and body-less declarations still report `SAQ1038` /
  `SAQ1028`.

Codegen:

- `requires` is emitted at the poll's `start` label, i.e. only for the initial
  task state. Subsequent resume states jump directly to their await labels, so
  the clauses are not re-evaluated on every poll.
- `ensures` is emitted at both async completion paths:
  - explicit `return`: the value is stored into `contract_result`, the clauses
    run, then the value is stored into the task result slot;
  - function tail: the tail value is stored into `contract_result`, the
    clauses run, then it is stored into the task result slot.
- The `contract_result` local is excluded from the async drop-bit layout, since
  it aliases the value transferred to the task result; the task result bit
  remains responsible for ownership.
- Contract failures call `saq_panic`/`saq_panic_abort`, so an enclosing
  async/sync `catch` recovers normally.

### Evidence

```text
$ saq build /tmp/acontract1 ...
build=0
$ /tmp/acontract1/app
run=42
```

Covers a two-await async function with both clauses, a failing `requires`
caught by `catch` (7), a failing tail `ensures` caught (8), a failing
top-level `return` ensures caught (9), and a successful value (42).

```text
$ saq build /tmp/acontract2 --allocator tracking ...
build=0
$ /tmp/acontract2/app
42
run=42
```

The async function returns a droppable `Holder` and `ensures result.value ==
value`; the result is dropped exactly once (tracking allocator, one `42`
printed), confirming the contract result slot does not double-drop.

```text
$ saq build /tmp/acontract-import ...
build=0
$ /tmp/acontract-import/app
run=42
```

The async contract lives in imported `lib.sqi`; the importing module catches
its `requires` failure.

Negative diagnostic:

```text
$ saq check /tmp/acontract-bad
Error[SAQ1028]: contract expressions cannot use `await`
```

```text
$ cargo test -p saqima-typeck --quiet async_contracts
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-typeck --quiet await_in_contracts
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-codegen-llvm --quiet async_contracts
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-driver --test contracts --quiet
running 2 tests
..
test result: ok. 2 passed
```

Limitations: contracts are evaluated synchronously and cannot `await`;
`requires` on an async function runs when the task is first polled (a task
created but never polled never checks it). Contract expressions are not
borrow/effect-analyzed, body-less declarations with contracts are still
rejected, and there is no compile-time verification. Async contracts on
function values use the same generated body/state machine and are covered by
the body path, not a separate test.

## 4cw. Generic struct invariants

Struct invariants now work on generic structs:

```sqi
struct Tagged<T> {
    tag: T,
    value: i32,
    invariant { self.value >= 0 }
}
```

Type checking:

- The generic-struct rejection was removed.
- `self` is bound as `Ty::Generic(Name, [Param...])`, so field access and
  expression checking use the declared generic parameters.
- The invariants are stored once on `StructInfo`; the `self` local id remains
  symbolic and is bound to the concrete struct slot during codegen.
- Tuple structs are still rejected (`SAQ1028`); generic invariants that would
  require operations on a bare type parameter still need a concrete field or
  an applicable trait bound.

Codegen:

- `emit_struct_invariants(name, slot, type_args)` builds a substitution
  `generic_param -> concrete type` from the construction's `type_args`.
- Each invariant expression is cloned and passed through `substitute_expr`
  before evaluation, and `self` is mapped to `Ty::Generic(Name, type_args)`.
- Construction uses the `StructInit.type_args` chosen by inference
  (`Tagged<i32>`, `Tagged<i64>`, ...).
- Assignment uses the concrete type arguments recovered from the target local
  or the containing struct of a field/index/deref place.
- Generic function bodies are monomorphized before emission, so constructions
  inside them receive the concrete type arguments and run the substituted
  invariant.

### Evidence

```text
$ saq build /tmp/ginvariant1 ...
build=0
$ /tmp/ginvariant1/app
run=33
```

Covers two instantiations (`Tagged<i32>`, `Tagged<i64>`), a failing
construction (7), a failing whole-struct assignment (9), and a failing field
assignment (11); the successful values contribute `2 + 4`, so the result is
`2 + 4 + 7 + 9 + 11 = 33`.

```text
$ saq build /tmp/ginvariant-import ...
build=0
$ /tmp/ginvariant-import/app
run=57
```

`lib::make<T>` returns `Tagged<T>` and the importing module also constructs
`Tagged` directly; both run the defining invariant after monomorphization.
Failures return 7 and 8, with the good `value == 42` contributing 42.

```text
$ cargo test -p saqima-typeck --quiet generic_struct_invariants
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-codegen-llvm --quiet generic_struct_invariants
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-driver --test struct_invariants --quiet
running 2 tests
..
test result: ok. 2 passed
```

Limitations: tuple struct invariants remain unsupported. Generic invariants
must be expressible without requiring unconstrained operations on type
parameters, and they are still not borrow/effect-analyzed or verified at
compile time. Checks remain limited to construction and direct assignments
(no `&mut` method-call mutation). The substituted invariant is evaluated by
cloning the typed expression at runtime-codegen time; this is per construction
site, not a separate monomorphized function.

## 4cx. Tuple struct invariants

Tuple structs can declare invariants between the tuple field list and the
semicolon:

```sqi
struct Range(i32, i32)
    invariant { self.0 <= self.1 };
```

Frontend:

- The parser accepts `struct Name(T, ...) invariant { ... };` (multiple
  clauses allowed). The typed invariants are stored on `StructInfo` like named
  struct invariants.
- Tuple fields are represented as `FieldInfo` entries named `"0"`, `"1"`, ...,
  and `StructInfo.is_tuple` distinguishes tuple from named structs.
- `.0`/`.1` field access parses: after `.` an integer token becomes the field
  name. `self.0` therefore works in invariants and `value.0` works in ordinary
  expressions.
- `Name(expr, ...)` is recognized as tuple-struct construction in call
  position and lowered to the existing `StructInit` path with synthesized
  field names. Arity mismatch reports `SAQ1005`.
- The driver infers `is_tuple` for imported structs from their numeric
  interface field names, so tuple structs round-trip through `.smi`.
- The formatter prints tuple invariants before the closing semicolon and is
  idempotent.

Codegen:

- Tuple construction reuses `StructInit`; field stores and loads use the
  numeric field indices.
- Invariants are evaluated after construction, after whole-struct assignment,
  and after direct tuple-field assignment, using the same substitution and
  panic paths as named/generic invariants.
- Generic tuple structs substitute their type arguments at each use site.

### Evidence

```text
$ saq build /tmp/tinvariant1 ...
build=0
$ /tmp/tinvariant1/app
run=38
```

Covers construction via a function and `Range(3, 2)` failure (7), whole
assignment failure (8), `range.0 = 10` failure (9), and a successful read
`0 + 2`; the result is `2 + 7 + 8 + 9 + 12 = 38`.

```text
$ saq build /tmp/tinvariant2 ...
build=0
$ /tmp/tinvariant2/app
run=33
```

Generic tuple struct `Tagged<T>(T, i32)` with `Tagged<i32>` and `Tagged<i64>`
instantiations; construction/assignment/field failures contribute 7, 9, 11 and
the good values 2 and 4.

```text
$ saq build /tmp/tinvariant-import ...
build=0
$ /tmp/tinvariant-import/app
run=17
```

The tuple struct and its invariant live in `lib.sqi`; both `lib::make` and the
importing module's `Range(3, 2)` are checked.

Negative diagnostic:

```text
$ saq check /tmp/tinvariant-bad
Error[SAQ1005]: tuple struct `Pair` expects 2 value(s), found 1
```

```text
$ cargo test -p saqima-typeck --quiet tuple_struct_invariants
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-codegen-llvm --quiet tuple_struct_invariants
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-format --quiet tuple_struct_invariants
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-driver --test struct_invariants --quiet
running 3 tests
...
test result: ok. 3 passed
```

Limitations: tuple struct destructuring patterns and named-field syntax for
tuple fields are still unsupported; invariants are not borrow/effect-analyzed
or compile-time verified, and mutation through `&mut` method calls remains
unchecked. The interface marks tuple fields public in `.smi` as before.

## 4cy. C callback/function-pointer FFI

C ABI signatures now accept ordinary `fn(...) -> T` callback types:

```sqi
#[ffi(C)]
unsafe extern "C" fn apply(callback: fn(i32) -> i32, value: i32) -> i32;

#[ffi(C)]
unsafe extern "C" fn get_callback() -> fn(i32) -> i32;

#[ffi(C)]
pub unsafe extern "C" fn call(callback: fn(i32) -> i32, value: i32) -> i32 {
    callback(value)
}
```

Frontend:

- `ffi_type_ok` accepts `Ty::Fn` when all callback parameter and return
  types are themselves C-safe (8/16/32/64-bit integers, floats, raw
  pointers, references, `()` return, or nested safe callback types).
- `ffi_llvm_ty`/`llvm_ty` map callback types to `ptr`.
- Any C ABI declaration or exported definition whose signature contains a
  callback parameter or callback return must be declared `unsafe`; otherwise
  `SAQ1029`.
- Non-C-safe callback parameters/returns (`fn(bool) -> i32`,
  `fn(i32) -> bool`, structs, enums, ...) report `SAQ1029`.
- Existing `.smi` type formatting/parsing already handles `fn(...)` types, so
  callback signatures round-trip with public functions.

Codegen:

- C callback parameters/returns are `ptr` in both `declare` and exported
  wrappers.
- A Saqima function value used as a callback is its internal function address
  (or an existing async/value wrapper); C invokes it through the normal C
  function-pointer convention.
- A callback returned by C is an ordinary function-pointer value and flows
  through the existing `IndirectCall` lowering.
- Exported Saqima functions with callback parameters use the unmangled C
  wrapper; the wrapper passes the `ptr` through to the internal body.

### Evidence

```text
$ saq build /tmp/ffi-callback ...
build=0
$ /tmp/ffi-callback/app
callback
run=0
```

The program registers a Saqima `fn done()` with libc `atexit`; libc invokes the
Saqima function when the process exits, so this is a real C-to-Saqima callback
through a C function-pointer parameter.

Negative diagnostics:

```text
$ saq check /tmp/ffi-callback-bad1
Error[SAQ1029]: type `fn(bool) -> i32` is not C ABI safe for parameter `callback`

$ saq check /tmp/ffi-callback-bad2
Error[SAQ1029]: C ABI functions with callback parameters or returns must be declared `unsafe`
```

```text
$ cargo test -p saqima-typeck --quiet c_ffi_callback
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-codegen-llvm --quiet c_callback
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-driver --test ffi_callbacks --quiet
running 1 test
.
test result: ok. 1 passed
```

The codegen tests link a C object that defines
`apply(int (*)(int), int)` and `int (*get_callback(void))(int)`:
`compiles_c_callback_ffi` passes a Saqima `double` to C and calls the
C-returned `triple`; `exports_c_callback_functions` lets a C `main` pass its
`increment` callback into an exported Saqima `apply`. Both return 42.
`builds_and_runs_cross_module_c_callbacks` imports `done` from another module
and registers it with `atexit`.

Limitations: the type system does not track callback provenance, so calling a
C-returned function pointer is not automatically unsafe. Callback signatures
cannot be variadic, carry userdata/context, or use non-C-safe aggregate types;
C header generation and callback lifetime/storage annotations remain pending.
A C ABI function with a callback in its signature is conservatively required to
be `unsafe`, even if it only stores the pointer without calling it.

## 4cz. Variadic C FFI

C ABI declarations can now be variadic:

```sqi
#[ffi(C)]
unsafe extern "C" fn printf(format: String, ...) -> i32;

#[ffi(C)]
unsafe extern "C" fn sum_ints(count: i32, ...) -> i32;
```

Frontend/type checking:

- `FnDef.variadic` and `FnSig.variadic` carry the `...` marker. The parser
  recognizes both `...` tokenizations and requires it after the fixed
  parameters.
- Variadic declarations must be `unsafe`, body-less and have at least one fixed
  parameter (`SAQ1029`). Public variadic declarations are rejected pending
  `.smi` schema support. Variadic parameters on non-C-ABI functions report
  `SAQ1014`.
- Calls allow extra arguments beyond the fixed list. Each extra argument must
  be C ABI safe; non-safe types report
  `SAQ1029: variadic argument N has non-C-ABI-safe type ...`.
- Variadic function values are rejected (`SAQ1014`); only direct calls are
  supported.
- `String`/`str` are now accepted as C ABI pointer types (`char*`), which makes
  libc `printf`-style declarations usable; ownership remains with Saqima.

Codegen:

- Declarations are emitted as `declare <ret> @name(fixed..., ...)`.
- Calls use the explicit varargs function type, e.g.
  `call i32 (ptr, ...) @printf(ptr @.str.0, i32 42)`, which is required for the
  platform varargs ABI.
- Before a variadic call, arguments after the fixed list are promoted:
  `i8`/`i16` -> `i32` (sign extend), `u8`/`u16` -> `i32` (zero extend),
  `f32` -> `f64` (fp extend).
- Runtime-preamble declarations (`printf`, `exit`, `malloc`, `free`) are not
  redeclared when user FFI declarations refer to them.

### Evidence

```text
$ saq build /tmp/variadic1 ...
build=0
$ /tmp/variadic1/app
value=42
run=42
```

This is a real libc `printf` call with a `String` format and an `i32` vararg;
the return value is checked by the program.

Custom C variadic functions are exercised by the codegen test:

```c
int sum_ints(int count, ...);          /* va_arg(ap, int) */
double sum_doubles(int count, ...);    /* va_arg(ap, double) */
```

The Saqima side calls `sum_ints` with plain `i32`s and with `u8`/`i8`
arguments, and `sum_doubles` with `f64` and `f32` arguments; all four paths
produce 42. The generated IR contains
`declare i32 @sum_ints(i32, ...)` and the call uses the corresponding
`call i32 (i32, ...)` type.

Negative diagnostics:

```text
$ saq check /tmp/variadic-unsafe
Error[SAQ1029]: C ABI variadic functions must be declared `unsafe`

$ saq check /tmp/variadic-body
Error[SAQ1029]: C ABI variadic functions must be declarations without a body

$ saq check /tmp/variadic-public
Error[SAQ1029]: public variadic C declarations are not supported yet

$ saq check /tmp/variadic-extra
Error[SAQ1029]: variadic argument 2 has non-C-ABI-safe type `bool`
```

```text
$ cargo test -p saqima-typeck --quiet variadic_c_ffi
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-codegen-llvm --quiet variadic
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-format --quiet variadic
running 1 test
.
test result: ok. 1 passed
```

Limitations: variadic declarations cannot be exported through `.smi` yet
(public declarations are rejected), cannot have bodies, and require at least one
fixed parameter. Extra arguments are only checked for C ABI safety, not against
a format string or other callee-specific schema. Aggregate varargs, `bool`/`char`
varargs, variadic callback signatures and C header parsing remain unsupported.

## 4da. Generated C headers for the FFI surface

`saq header` now type-checks a source file or project and emits a C header for
the `#[ffi(C)]` surface:

```text
$ saq header examples/ffi.sqi --output /tmp/ffi.h
```

The generator includes:

- prototypes for exported `#[ffi(C)] pub extern "C" fn` definitions using their
  unmangled C symbol names;
- prototypes for `extern "C"`/`#[ffi(C)]` declarations, including `...`
  variadic declarations;
- deduplicated callback typedefs such as
  `typedef int32_t (*saq_callback_0)(int32_t);`;
- fixed-width integer types, `float`/`double`, `const char *` for
  `String`/`str`, `void *`/`const void *` for pointers/references;
- `#include <stdint.h>`, `#include <stddef.h>`, include guards and a C++
  `extern "C"` block.

Generated sample for a module `demo` with `add`, an `apply` callback export,
`get_callback`, and a variadic `printf` declaration:

```c
/* Generated by Saqima. Do not edit. */
#ifndef SAQIMA_DEMO_H
#define SAQIMA_DEMO_H

#include <stdint.h>
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef int32_t (*saq_callback_0)(int32_t);

int32_t add(int32_t arg0, int32_t arg1);
int32_t apply(saq_callback_0 arg0, int32_t arg1);
saq_callback_0 get_callback(void);
int32_t printf(const char * arg0, ...);

#ifdef __cplusplus
}
#endif

#endif /* SAQIMA_DEMO_H */
```

### Evidence

```text
$ saq header /tmp/header1/main.sqi
/* Generated by Saqima. Do not edit. */
#ifndef SAQIMA_DEMO_H
...
int32_t add(int32_t arg0, int32_t arg1);
int32_t apply(saq_callback_0 arg0, int32_t arg1);
saq_callback_0 get_callback(void);
int32_t printf(const char * arg0, ...);
...
#endif /* SAQIMA_DEMO_H */
```

```text
$ cargo test -p saqima-codegen-llvm --quiet c_header
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-cli --test c_header --quiet
running 2 tests
..
test result: ok. 2 passed

$ cargo test -p saqima-cli --test c_header
...
prints_ffi_header_to_stdout ... ok
writes_ffi_header_to_output_file ... ok
```

Limitations: the generator only covers C-safe function signatures; structs,
enums, generics and non-FFI items are omitted/rejected. It generates prototypes
but does not parse/import existing C headers, and public variadic declarations
remain blocked by the `.smi` schema. C keywords are not remapped, and
ownership/provenance/panic semantics are not encoded in the header.

## 4db. Public variadic C declarations in `.smi`

A public `#[ffi(C)]` variadic declaration now crosses the module interface:

```sqi
// lib.sqi
#[ffi(C)]
pub unsafe extern "C" fn printf(format: String, ...) -> i32;
```

```sqi
// app.main
import lib;

fn main() -> i32 {
    let written = unsafe { printf("value=%d\n", 42) };
    if written == 9 { 42 } else { 1 }
}
```

Frontend/interface:

- Public variadic C declarations are no longer rejected.
- `format_fn_signature` emits `extern "C"` for body-less declarations and
  appends `...` after the fixed parameters, for example:
  ```text
  unsafe extern "C" fn printf(format: String, ...) -> i32
  ```
  This uses the existing signature string, so the binary `.smi` layout/schema is
  unchanged.
- The driver recognizes the `extern "C"` declaration marker, sets the imported
  `FnSig.module` to `"__c"` (raw C symbol), and reconstructs `variadic: true`
  from the parameter list. Unsafe detection continues to work with the
  `unsafe ` prefix.
- `exports_from_program` now includes public `ffi_functions`, so project
  dependency export tables do not lose C declarations after a successful check.

Codegen:

- Imported variadic signatures emit `declare <ret> @name(fixed..., ...)`; the
  preamble `printf`/`exit`/`malloc`/`free` declarations are not duplicated.
- Calls to imported variadic functions use the explicit
  `(fixed..., ...)` function type and the same default argument promotions as
  local declarations.
- Extra argument safety is checked by the importing module as well, because the
  reconstructed `FnSig` carries the fixed params and `variadic` flag.

### Evidence

```text
$ saq build /tmp/variadic-import ...
build=0
$ /tmp/variadic-import/app
value=42
run=42
```

`lib.sqi` only declares `printf`; `app.main` imports it and performs the real
libc call with an `i32` vararg.

```text
$ saq interface /tmp/variadic-import/lib.sqi | grep signature
"signature": "unsafe extern \"C\" fn printf(format: String, ...) -> i32",
```

Cross-module negative:

```text
$ cargo test -p saqima-driver --test c_variadic_interface --quiet
running 3 tests
...
test result: ok. 3 passed
```

The tests cover the positive build/run, the exact `.smi` signature, and a
`printf("x", true)` call from the importer rejected as `SAQ1029` with
`non-C-ABI-safe` text.

```text
$ cargo test -p saqima-typeck --quiet variadic_c_ffi
running 2 tests
..
test result: ok. 2 passed
```

Limitations: `extern "C"`/variadic/unsafe metadata is carried in the signature
string rather than a dedicated interface field, so the binary schema remains
unchanged but consumers must parse the signature prefix/suffix. Public variadic
C declarations still require a body-less `unsafe` declaration with at least one
fixed parameter. Header import, plugin ABI and full conformance remain pending.

## 4dc. ABI-safe C header import

`saq header-import` parses a focused, ABI-safe subset of a C header and emits a
Saqima binding module:

```text
$ saq header-import /tmp/cimport/libc_ffi.h \
    --output /tmp/cimport/ffi_libc.sqi --module ffi_libc
```

Generated module:

```sqi
// Generated by Saqima from C header `/tmp/cimport/libc_ffi.h`.
// Declarations are emitted as unsafe C ABI bindings.
module ffi_libc;

#[ffi(C)]
pub unsafe extern "C" fn abs(arg0: i32) -> i32;

#[ffi(C)]
pub unsafe extern "C" fn strlen(arg0: String) -> usize;

#[ffi(C)]
pub unsafe extern "C" fn printf(arg0: String, ...) -> i32;
```

Importer:

- Strips comments and preprocessor directive lines.
- Splits top-level declarations and ignores typedefs, aggregates and inline
  definitions.
- Recognizes scalar/pointer/`const char *`/inline function-pointer parameters,
  fixed and variadic prototypes.
- Maps LP64 scalar types and fixed-width integer typedefs; `size_t`/`ssize_t`
  map to `usize`/`isize`; C strings map to `String`.
- Emits every accepted declaration as `pub unsafe extern "C"` with `arg0`/
  `arg1` names, so calls require unsafe.
- Skips unsupported declarations with `// Skipped:` comments; `--strict`
  turns any skipped function-like declaration into a CLI error.

Because the output is an ordinary Saqima module, the project resolver, `.smi`
pipeline, public variadic round-trip and codegen treat it like any other import.

### Evidence

```text
$ saq header-import /tmp/cimport/libc_ffi.h     --output /tmp/cimport/ffi_libc.sqi --module ffi_libc
bindings: /tmp/cimport/ffi_libc.sqi
```

```sqi
module app.main;
import ffi_libc;

fn main() -> i32 {
    let a = unsafe { abs(-42) };
    let b = unsafe { strlen("abc") };
    let c = unsafe { printf("value=%d\n", 42) };
    if a == 42 && b == 3 as usize && c == 9 { 42 } else { 1 }
}
```

```text
$ saq build /tmp/cimport ...
build=0
$ /tmp/cimport/app
value=42
run=42
```

The generated `ffi_libc` module is imported normally; the calls resolve libc
symbols through the existing C ABI path (`abs`, `strlen`, variadic `printf`).

```text
$ cargo test -p saqima-driver --lib --quiet c_header_import
running 3 tests
...
test result: ok. 3 passed

$ cargo test -p saqima-cli --test c_header_import --quiet
running 2 tests
..
test result: ok. 2 passed
```

The unit tests cover scalar/pointer/variadic prototypes, inline function-pointer
parameters, and unsupported aggregate/bool/static-inline declarations. The CLI
test generates bindings, builds and runs the project above, and verifies
`--strict` rejects a header containing a struct-returning function.

Limitations: this is not a full C frontend. Preprocessor conditionals/macros,
`#include` resolution, typedef resolution beyond built-in scalar names, structs/
enums/unions by value, function-pointer return types, attributes with complex
macro expansions and C++ headers are unsupported. LP64 type widths are assumed.
Skipped declarations are comments unless `--strict` is used.

## 4dd. Trait-impl specialization

Trait coherence now distinguishes three relations between two impls of the same
trait: disjoint, one-way specialization and ambiguous overlap. A strictly more
specific impl overrides a general impl for matching receivers; equivalent and
incomparable overlaps remain `SAQ1031` errors.

Implementation:

- `ty::impl_covers` matches a general impl pattern against a specific pattern
  after alpha-renaming impl parameters; `impl_allows_specialization` requires
  exactly one direction to hold.
- Coherence (`checker.rs`) and cross-module `Externals::merge` allow a
  specialization pair and still reject duplicate/equivalent patterns.
- Method lookup (`checker.rs`) chooses the most specific imported or local
  method pattern instead of the first generic fallback; `Wrapper<i32>::show`
  wins over `Wrapper<T>::show`, and `Wrapper<Inner<T>>::show` wins over
  `Wrapper<T>::show` for nested receivers.
- Codegen (`typed.rs`) uses the same specificity relation for `program_method_key`
  and `FunctionResolver::method_key`, and vtable entries use the actual
  definition module for symbol names. Calls inside generic bodies are
  re-resolved after monomorphization substitutes the receiver type, so a
  generic helper in a dependency dispatches to a concrete specialization.
- Interface import (`externals_from_interface`) reconstructs impl self types,
  impl generics, method signatures and impl-module provenance from
  `InterfaceItem::Impl`, so interface-only imports can select concrete
  specializations during type checking; codegen and vtable linking use the
  project body closure.
- Trait impl methods are exported even without an explicit `pub`, matching
  their role as part of the trait contract.

Example:

```sqi
trait Show { fn show(&self) -> i32; }
struct Wrapper<T> { value: T }
struct Inner<T> { value: T }
impl<T> Show for Wrapper<T> { fn show(&self) -> i32 { 1 } }
impl<T> Show for Wrapper<Inner<T>> { fn show(&self) -> i32 { 2 } }
impl Show for Wrapper<i32> { fn show(&self) -> i32 { 42 } }

fn describe<T: Show>(value: T) -> i32 { value.show() }

fn main() -> i32 {
    let generic = Wrapper { value: true };
    let nested = Wrapper { value: Inner { value: true } };
    let specific = Wrapper { value: 7 };
    let dynamic: &dyn Show = &specific;
    if generic.show() == 1
        && nested.show() == 2
        && specific.show() == 42
        && describe(nested) == 2
        && dynamic.show() == 42
    { 42 } else { 1 }
}
```

### Evidence

```text
$ cargo test -p saqima-typeck --quiet
test result: ok. 210 passed; 0 failed

$ cargo test -p saqima-codegen-llvm --quiet
test result: ok. 172 passed; 0 failed

$ cargo test -p saqima-driver --lib --quiet
test result: ok. 112 passed; 0 failed
```

Key tests:

```text
test tests::allows_specialized_generic_and_concrete_impls ... ok
test tests::allows_specialized_method_bearing_impls ... ok
test tests::rejects_incomparable_overlapping_impls ... ok
test tests::externals_merge_allows_specialized_impl_records ... ok
test tests::smi_interface_reconstructs_specialized_impl_methods ... ok
test project::tests::builds_and_runs_cross_module_trait_specialization ... ok
test typed::tests::compiles_trait_impl_specialization ... ok
```

The project test builds a library containing the general, nested-specific and
concrete impls and a generic `show_generic<T>(Wrapper<T>)` helper, plus an app
that uses direct calls, a trait-bound generic function, the imported generic
helper and `&dyn Show`; it asserts exit code 42.

`scripts/check.sh` now builds a specialization fixture, asserts exit 42, and
still checks the duplicate-impl coherence error:

```text
==> trait impl specialization smoke test
...
/tmp/saqima-check-specialization
==> trait coherence smoke test
OK
check_exit=0
total_tests=901
```

Limitations: specificity is structural (no negative bounds or priorities);
associated-type bindings do not participate in ordering; interface-only imports
can select concrete specializations but cannot monomorphize generic method
bodies without the dependency bodies. Incomparable overlaps remain rejected
rather than resolved by declaration order.

## 4de. C export ownership and safety contracts

Exported C definitions now declare how values cross the boundary:

```sqi
#[ffi(C)]
#[ownership(text = borrow_shared, ret = copy)]
#[safety("text must be a valid NUL-terminated string")]
pub extern "C" fn length(text: String) -> i32 { 0 }

#[ffi(C)]
#[ownership(buffer = transfer, ret = copy)]
#[safety("buffer must come from the matching allocator")]
pub unsafe extern "C" fn release(buffer: *mut u8) -> i32 { 0 }
```

`#[ownership]` entries use parameter names (or `argN`) plus `ret`/`return`/
`result`. Kinds are `copy`, `transfer`, `borrow_shared`, `borrow_mut`,
`opaque_handle` and `runtime_owned`.

Checker rules (`SAQ1029`):

- exported definitions require a contract for every non-copy parameter and
  result; scalars and function pointers default to `copy`;
- `copy` is rejected for `String`, pointers and references;
- `borrow_shared` requires `String`/`str`, `*const` or `&`;
- `borrow_mut` requires `*mut` or `&mut`;
- `transfer` requires an owning string or raw pointer;
- unsafe or pointer-bearing exports require a non-empty `#[safety("...")]`;
- unknown parameters, duplicate entries, invalid kinds, empty safety text and
  contracts on non-C functions are rejected;
- declarations may omit the contract for generated header-import bindings, but
  supplied contracts are validated.

The contract is stored on `TypedFunction`, carried through `IrFunction` and
canonical IR, and recorded in `FunctionAbi` as `ownership` (return),
`param_ownership[]` and `safety`. Interface signatures append the attributes,
so `.smi` round-trips preserve them for binary-only consumers. Codegen rejects a C export whose contract
length does not match its parameters, or whose pointer-bearing signature has no
contract. `saq header` prints the contract and uses `borrow_shared` to force a
`const` pointer:

```text
$ saq header /tmp/contract-check/main.sqi
/* ownership: arg0=borrow_shared; return=copy; safety: text must be a valid NUL-terminated string */
int32_t length(const char * arg0);
/* ownership: arg0=borrow_shared; return=copy; safety: ptr must point to a readable i32 */
int32_t peek(const void * arg0);
```

### Evidence

Negative checks:

```text
$ saq check /tmp/contract-check/missing.sqi
missing_exit=1
Error[SAQ1029]: C ABI parameter `ptr` requires an ownership contract

$ saq check /tmp/contract-check/missing_safety.sqi
missing_safety_exit=1
Error[SAQ1029]: C ABI export with unsafe or pointer-bearing values requires #[safety("...")]
```

Tests:

```text
test tests::accepts_c_export_ownership_and_safety_contracts ... ok
test tests::rejects_missing_or_invalid_c_export_contracts ... ok
test tests::abi_descriptor_records_c_export_ownership_contracts ... ok
test tests::smi_interface_preserves_c_export_contracts ... ok
test c_header::tests::emits_ffi_exports_declarations_and_callbacks ... ok
test typed::tests::exports_c_abi_functions ... ok
```

Isolated verification:

```text
$ ./scripts/check.sh
check_exit=0
total_tests=905
```

Limitations: contracts are declarative ABI metadata, not runtime ownership
tracking across the C boundary; C code must still honour the stated
transfers/borrows. String transfer maps to `char *` in the header but the
generated header does not add a destructor. Declarations keep contracts
optional so existing generated header imports remain source-compatible.

## 4df. Stable plugin ABI v1

Plugins are shared libraries exporting one versioned C descriptor:

```text
saq_plugin_descriptor -> SaqPluginDescriptorV1
  magic = 0x53415149504C5547 ("SAQIPLUG")
  struct_size, abi_version = 1
  name, version
  capabilities[]                required host capabilities
  exports[] { name, symbol, abi_version, reserved }
  init(host) -> int
  shutdown()
```

`SaqPluginHostV1` carries the host ABI version, host name and granted
capabilities. The ABI implementation lives in `saqima-abi::plugin`; the loader
is `saqima-runtime::plugin`.

Loading steps:

1. `dlopen` the library and resolve `saq_plugin_descriptor`;
2. validate magic, `struct_size`, ABI version, UTF-8 labels, capabilities,
   export names/symbols and duplicate entries;
3. reject the plugin if a required capability was not granted;
4. resolve every named export with `dlsym`;
5. call `init(&host)`; non-zero status calls `shutdown` and unloads;
6. call `shutdown` exactly once on explicit shutdown or drop.

`LoadedPlugin` exposes the validated descriptor, named export pointers and
`shutdown`/`drop` semantics.

### Evidence

Runtime tests compile real C shared libraries and exercise them:

```text
$ cargo test -p saqima-runtime --lib plugin
running 7 tests
.......
test result: ok. 7 passed; 0 failed
```

ABI validation tests:

```text
$ cargo test -p saqima-abi --lib plugin
running 4 tests
....
test result: ok. 4 passed; 0 failed
```

Covered cases:

- valid plugin with capability `network`; `init` runs, exports `add`/`state`
  are callable (`add(40, 2) == 42`), `shutdown` transitions plugin state;
- missing host capability -> `MissingCapability`;
- descriptor ABI version 2 -> `UnsupportedAbiVersion`;
- descriptor references an unresolved export -> `MissingSymbol`;
- `init` returns 7 -> `InitFailed`;
- library without `saq_plugin_descriptor` -> `MissingSymbol`.

Isolated verification:

```text
$ ./scripts/check.sh
check_exit=0
total_tests=913
```

Limitations: ABI v1 exports are named C symbols without encoded type
signatures; callers use the C calling convention and documentation. The ABI is
language-neutral and tested with C producers; a compiler-emitted `#[plugin]`
packaging shortcut is not part of v1 and remains future tooling.

## 4dg. Associated-type `.smi` conformance and Windows target ABI

### Associated types through interfaces

Interface format minor 1 adds associated-type metadata without changing the
major schema:

- trait `assoc_types` strings keep GAT parameters (`Item<T>`);
- `InterfaceItem::Impl` carries bindings formatted as `Item = i32` or
  `Item<T> = Vec<T>`;
- binary `.smi` tags 5 write the binding list only when `format_minor >= 1`,
  so minor-0 artifacts remain readable;
- the driver reconstructs `trait_assoc_types`, `trait_assoc_type_params` and
  `AssocImpl { pattern, types, templates }` from the interface;
- impl method signatures substitute `Self::Item` / `Self::Item<T>` through the
  reconstructed bindings;
- `parse_interface_type` accepts `Self::Item`, `T::Item`, GAT projections and
  `dyn Trait<Item = i32>` bindings;
- trait supertrait closures include the trait itself, which is required by
  imported `dyn` associated bindings.

Example interface consumer:

```sqi
module app;
import lib;
fn main() -> i32 {
    let number = Number { value: 42 };
    let direct = number.get();
    let dynamic: &dyn Container<Item = i32> = &number;
    let via_dyn = dynamic.get();
    if direct == 42 && via_dyn == 42 { 42 } else { 1 }
}
```

### Windows stable target conformance

`TargetInfo::platform_abi()` maps targets to `SystemV`, `Aapcs64`,
`WindowsX64`, `WindowsArm64` or `Unknown`. Stable admission adds a
`target-platform-abi` rule:

- Windows requires 64-bit pointers, little-endian layout, a `*-windows-*`
  triple and x86_64/aarch64;
- artifact and host must resolve to the same platform ABI;
- malformed Windows targets report `CompatibilityError::PlatformAbi`.

Codegen emits the requested Windows LLVM target triple for both x86_64 and
ARM64; the C export wrapper remains the unmangled C symbol.

### Evidence

```text
$ cargo test -p saqima-driver --lib smi_interface_reconstructs_associated_types_and_gats
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-interface --quiet binary_roundtrips_associated_type_metadata
running 1 test
.
test result: ok. 1 passed

$ cargo test -p saqima-abi --quiet
running 20 tests
....................
test result: ok. 20 passed

$ cargo test -p saqima-codegen-llvm --quiet emits_windows_stable_target_triples
running 1 test
.
test result: ok. 1 passed
```

Key tests:

```text
test tests::smi_interface_reconstructs_associated_types_and_gats ... ok
test artifact::tests::binary_roundtrips_associated_type_metadata ... ok
test tests::windows_targets_are_conformant_and_distinct ... ok
test typed::tests::emits_windows_stable_target_triples ... ok
```

Isolated verification:

```text
$ ./scripts/check.sh
check_exit=0
total_tests=917
```

Limitations: the interface type parser remains narrower than the frontend for
arbitrary source type syntax; Windows conformance covers target metadata,
admission and LLVM IR emission, not Windows SEH/linking/execution. Actual
Windows host/toolchain runs remain platform-layer work.

## 4dh. Compiler-generated plugin packaging

A Saqima module now becomes a stable plugin through `#[plugin]` on one
C-exported init function:

```sqi
#[plugin(
    name = "demo.plugin",
    version = "1.2.3",
    capabilities = "network",
    shutdown = "plugin_shutdown"
)]
#[ffi(C)]
pub extern "C" fn plugin_init() -> i32 { 0 }

#[ffi(C)]
pub extern "C" fn plugin_shutdown() { }

#[ffi(C)]
pub extern "C" fn add(a: i32, b: i32) -> i32 { a + b }
```

Checker rules (`SAQ1029`):

- `#[plugin]` requires a `#[ffi(C)] pub extern "C"` function with a body;
- the init function takes no parameters, returns `i32` and is not async,
  generic or effectful;
- `name` and `version` are required, length/control-character checked;
- capabilities are normalized, validated and duplicate-checked;
- `shutdown` names a `pub extern "C" fn name()` export in the same module;
- only one plugin init is allowed per module.

Codegen emits:

```text
define i32 @__saq_plugin_init_wrapper(ptr %host)
@saq_plugin_capabilities = private unnamed_addr constant [N x ptr] [...]
@saq_plugin_exports = private unnamed_addr constant [M x { ptr, ptr, i32, i32 }] [...]
@saq_plugin_descriptor = global { ... } { magic, 1, name, version,
  capabilities, exports, init wrapper, shutdown }
```

The export table contains the other C exports and excludes the init/shutdown
functions. Plugin modules omit the executable `main` wrapper, so the LLVM
module can be linked as a `.dylib`/`.so`.

### Evidence

Positive/negative checker tests:

```text
$ cargo test -p saqima-typeck --quiet plugin
running 2 tests
..
test result: ok. 2 passed; 0 failed
```

End-to-end codegen test:

```text
$ cargo test -p saqima-codegen-llvm --quiet builds_and_loads_a_saqima_plugin
running 1 test
.
test result: ok. 1 passed
```

The test:

1. typechecks the `#[plugin]` source;
2. emits LLVM IR and checks `@saq_plugin_descriptor` / export table;
3. compiles the IR with `clang -shared -fPIC`;
4. loads the resulting library with `saqima_runtime::plugin::load_plugin`;
5. asserts descriptor name/version/capability, export table contains only
   `add`, and calls `add(40, 2) == 42`;
6. calls plugin shutdown.

Isolated verification:

```text
$ ./scripts/check.sh
check_exit=0
total_tests=920
```

Limitations: packaging emits a shared library from the LLVM plugin surface but
does not add a dedicated `saq plugin build` CLI verb; users can use the codegen
API or link the emitted IR themselves. Windows plugin execution still depends
on the Windows SEH/linking work, and plugin export signatures remain untyped C
symbols.

## 4di. Windows SEH unwind tables and PE cross-link conformance

Windows-targeted codegen now post-processes the emitted module:

- every `define` gets a `uwtable` attribute group;
- LLVM emits `.pdata`/`.xdata` SEH records for functions that can unwind;
- panic/catch frames keep using the CRT `setjmp`/`longjmp` path;
- the target triple remains `x86_64-pc-windows-msvc` or
  `aarch64-pc-windows-msvc`.

Tests:

```text
test typed::tests::windows_objects_emit_seh_unwind_tables_and_link_pe ... ok
test typed::tests::windows_panic_frames_emit_seh_unwind_tables ... ok
```

The first test:

1. emits Windows IR and asserts `attributes #0 = { uwtable }` and
   `define i32 @main() #0 {`;
2. compiles it to COFF with `clang --target=x86_64-pc-windows-msvc -c`;
3. parses the COFF section table and requires `.pdata` and `.xdata`;
4. links a stub runtime object with `lld-link /entry:main
   /subsystem:console /nodefaultlib`;
5. parses the PE header and asserts machine `0x8664` and console subsystem `3`.

The second test compiles a `catch`/`panic` function, asserts the IR calls
`setjmp` and marks functions `uwtable`, and requires `.pdata`/`.xdata` in the
resulting COFF object.

```text
$ ./scripts/check.sh
check_exit=0
total_tests=922
```

The cross-link and SEH object/PE conformance is verified. The Windows
executable/runtime port is not part of this tree; a normal Saqima executable
would require a separate Windows CRT/runtime port.

## 4dj. C header preprocessing

`saq header-import` now preprocesses headers before extracting ABI-safe
declarations. The preprocessor lives in `saqima_driver::c_preprocessor`.

Implemented:

- quoted includes relative to the including file and `-I` include directories;
- angle includes through `-I` plus small built-in `stddef.h`/`stdint.h`/
  `stdbool.h` definitions;
- include guards, `#pragma once`, canonical-path cycle detection and a depth
  limit;
- object-like and function-like macros, `#undef`, `-D NAME[=VALUE]`,
  recursive expansion with a depth limit, basic `#` stringification and `##`
  token pasting;
- nested `#if`/`#ifdef`/`#ifndef`/`#elif`/`#else`/`#endif` with integer/
  boolean expressions and `defined(...)`;
- `#error`/`#warning` and unsupported-directive errors;
- typedef resolution for scalar, pointer, chained, function-pointer and
  aggregate-pointer aliases; array typedefs decay to pointers in parameter
  position.

CLI:

```text
saq header-import /tmp/preproc/api.h \
    -I /tmp/preproc/inc -D SAQ_EXTRA=1 \
    --module demo_ffi --strict
```

Generated bindings from the fixture:

```sqi
#[ffi(C)]
pub unsafe extern "C" fn extra(arg0: i32) -> i32;

#[ffi(C)]
pub unsafe extern "C" fn apply(
    arg0: fn(i32, i32) -> i32,
    arg1: String,
    arg2: u32,
) -> i32;
```

### Evidence

```text
$ cargo test -p saqima-driver --lib --quiet c_header_import
running 8 tests
........
test result: ok. 8 passed; 0 failed

$ cargo test -p saqima-cli --test c_header_import --quiet
running 3 tests
...
test result: ok. 3 passed; 0 failed
```

Covered tests:

- includes + `#pragma once` + include guard + object/function macros +
  `#if/#elif` + typedef aliases;
- typedef chains (`unsigned long -> word -> word2`), `const char *` aliases,
  aggregate-pointer aliases and function-pointer aliases;
- missing include and `#error` rejection;
- nested conditionals and `#undef`;
- repeated include guarded by an include guard;
- CLI `-I` and `-D` preprocessing with `--strict`.

Isolated verification:

```text
$ ./scripts/check.sh
check_exit=0
total_tests=928
```

Limitations: the built-in system header set is small; headers like `stdio.h`
must be supplied through `-I`. The preprocessor handles common macro
stringification/token-pasting but is not a complete C preprocessor (no full
`#if` character constants, `_Pragma` evaluation or C++ preprocessing), and
header import remains a declaration importer rather than a C compiler.

## 4dk. Post-removal syntax and service audit

This pass audited the lexer/parser/type checker and the client, server and
worker after the Windows runtime removal.

### Syntax: malformed float exponents

`1e`, `1e+`, `1e-` and `1e_` used to lex as a float token; the checker then
dropped the trailing text and silently produced `1.0`/`0.0`. The lexer now
requires at least one decimal digit after the exponent marker (and optional
sign), reporting `expected digits after exponent`. Valid `1e9` and `1E+9`
literals are unchanged.

### Project and server source discovery

Project loading walked symlinked directories without a visited set. A source
symlink produced a duplicate module (`duplicate module network`), and a
directory cycle could recurse until the depth limit. Both the project loader
and the server's repository scan now canonicalize visited directories and
files, so each physical source is loaded or reported once.

### Client request timeouts

`HttpGlobalManager` used the process-wide `ureq` helpers, which have no read or
write timeout: a stalled manager could block a CLI forever. It now owns a
`ureq::Agent` with configurable connect/read/write timeouts (30 s default) and
a `with_timeout` constructor. The token constructor keeps the same defaults.

### Worker sandbox name collisions

Sandbox directories were named from the clock and process id only. The clock's
effective resolution is coarser than a nanosecond, so concurrent creates could
reuse a directory and mix action files and logs. Names now include a
process-local atomic sequence.

### Server repository scan

`scan_repository` followed symlinked directories, so a symlink cycle made the
scan hit its depth bound and return `None`, leaving client module references
stale. It also hashed a symlinked `.sqi` file under each relative path, making
the reported checksum depend on directory iteration order. The scan now visits
each canonical directory and file once.

Regression coverage:

- malformed exponents are rejected while `1e9`/`1E+9` still lex;
- a project with a source symlink loads one module;
- a stalled HTTP manager returns a transport error within one second;
- 32 concurrent sandbox creates produce 32 distinct directories;
- a repository with a directory symlink cycle and a duplicated source symlink
  scans to one module.

Evidence:

```text
$ cargo test -p saqima-lexer --lib --quiet rejects_an_exponent_without_digits
test result: ok. 1 passed; 0 failed

$ cargo test -p saqima-client --lib --quiet http_manager_times_out_a_stalled_server
test result: ok. 1 passed; 0 failed

$ cargo test -p saqima-server --lib --quiet scan_repository_ignores_symlink_cycles_and_duplicates
test result: ok. 1 passed; 0 failed

$ cargo test -p saqima-worker --lib --quiet concurrent_sandboxes_never_share_a_directory
test result: ok. 1 passed; 0 failed

$ cargo test -p saqima-lexer -p saqima-parser -p saqima-typeck -p saqima-driver \
    -p saqima-server -p saqima-client -p saqima-worker --quiet
all passed

$ saq check libs/saqima-network
modules: 2
  network  ...  0 diagnostic(s)
  app.main ...  0 diagnostic(s)
diagnostics: none
```

Isolated verification:

```text
$ ./scripts/check.sh
check_exit=0
total_tests=933
```

Limitations: the client timeout is per connect/read/write operation rather
than a whole-request deadline; very slow large downloads can still extend the
total transfer time. Symlinked sources are deduplicated by canonical path;
hard links and bind mounts are still treated as distinct paths.

## 4dl. Compiler conformance suite and checker hardening

A table-driven conformance suite now exercises the compiler at four layers:

- `crates/saqima-driver/tests/syntax_conformance.rs` contains 209 named cases
  across lexer token groups/errors, parser acceptance/rejection, expression
  grammar, checker acceptance/diagnostics, and end-to-end build/run programs
  (including a cross-module project).
- The lexer cases cover all keyword/operator families, integer bases, floats,
  strings/chars, lifetimes, comments and malformed-token diagnostics.
- The parser cases cover modules/imports, functions/generics, structs/enums,
  traits/impls, effects/handlers, contracts, FFI, async/await, closures,
  references, arrays, match, `?` and casts, plus 40 rejection cases.
- The checker cases cover type/effect/ownership acceptance and 27 diagnostic
  rejections; 19 end-to-end programs are compiled and executed, asserting exit
  codes and empty stderr.

The suite exposed and this change fixes three checker gaps:

- non-exhaustive enum/bool matches now report `SAQ1037` with the missing
  variants/values;
- trait impls that omit a required (body-less) method now report `SAQ1039`;
- module-level `const` items are checked and resolved from function bodies.

Evidence:

```text
$ cargo test -p saqima-driver --test syntax_conformance -- --nocapture
conformance inventory: 209 cases
test result: ok. 17 passed; 0 failed; 0 ignored

$ cargo test --workspace --no-fail-fast
exit=0
$ cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings
check_exit=0
```

Limitations: integer exhaustiveness requires a wildcard/catch-all and payload
patterns are checked conservatively; no range analysis is performed.
matches still require an explicit wildcard rule. Const initializers are
resolved in source order, so forward references are not yet supported.
