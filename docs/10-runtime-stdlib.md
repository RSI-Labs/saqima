# 10 — Runtime and Standard Library

## Runtime modules

```text
Saqima Runtime
  Core Runtime       process start, panic, TLS, version negotiation
  Memory Runtime     allocator, drop glue, arenas
  Task Runtime       spawn, join, cancellation, structured concurrency scopes
  Async Runtime      executor, reactor, timer, waker
  Effect Runtime     capability set, handler table, effect context
  IO Runtime         filesystem, sockets, stdio
  Thread Runtime     OS threads, synchronization
  Process Runtime    spawn, pipes, signals
  Platform Runtime   OS-specific shims
```

A program links only the components its dependency graph requires.

## Execution model

- Native code, no VM, no mandatory GC.
- Ownership and RAII by default; reference counting (`Rc`/`Arc`) is explicit.
- Tasks are lightweight; threads are OS threads.
- Async is cooperative; blocking calls must be explicit (`block_on`,
  `spawn_blocking`).
- Structured concurrency: a parent task owns its children and waits for them
  unless explicitly detached.

## Executor

v1 targets:

- single-thread executor for tests and simple tools;
- multi-thread work-stealing executor for servers;
- custom executor support through a stable runtime interface is not implemented;
- one process-wide, lazily started executor configured through
  `RuntimeBuilder`.

The executor owns:

- the run queue;
- the reactor (epoll/kqueue/IOCP);
- the timer wheel;
- the waker registry;
- task cancellation.

The async ABI (`poll`/`cancel`/`destroy`) lets a task written by one module be
polled by a compatible executor without sharing compiler layout.

## Blocking bridge and task-local storage

`spawn_blocking(closure)` is compiler-lowered to
`join_handle(spawn(async { run_blocking(closure).await }))`. `run_blocking`
submits the zero-argument closure to a dedicated blocking pool, stores the job
handle in task state, and returns `Pending`. The wrapper task is parked and woken
by the pool when the job completes, so no executor worker is blocked. Capacity
comes from `RuntimeBuilder::blocking_threads(n)` /
`configure_blocking_workers(n)`, then `SAQ_BLOCKING_WORKERS`, then a default of
4, clamped to 1..64. Configuration applies only before the first blocking job;
the pool is fixed after that. Captures are byte-copied into the blocking context
and custom `Drop` ownership tracking is still incomplete.

Task-local slots live in the running `saq_task` and therefore survive task
migration and await points. Calls outside a task use a thread-local fallback.
`TaskLocalI32` and `TaskLocalString` provide `get`, `set`, `remove`, `is_set` and
`enter(value)`. The returned guard restores the previous value on `Drop` in
synchronous scopes; in async code call `guard.restore()` explicitly before
leaving the lexical block because async lexical Drop tracking is not
implemented. There is no generic `TaskLocal<T>` macro yet.

## Effects and capabilities

Runtime effects are explicit capabilities:

```text
EffectContext
  capabilities: {fs.read, fs.write, net.connect, process.spawn, ...}
  handlers: {effect_id -> handler}
  cancellation: token
```

- A module declares the capabilities it needs.
- A child cannot silently inherit a capability the parent did not grant.
- The runtime checks capabilities at the boundary, not just at compile time.
- Handlers are versioned service interfaces, so they can cross module
  boundaries.

## Memory

- Language allocation builtins: `alloc(size) -> u64`, `dealloc(handle)` and
  `realloc(handle, size) -> u64`. A zero handle means allocation failure.
- `ptr_store_i32`/`ptr_load_i32` are low-level access helpers for allocated or
  arena memory; they are intended for tests, FFI edges and explicit low-level
  code, not ordinary application logic.
- `--allocator system|tracking` selects the default allocator.
  `system` delegates to `malloc`/`free`/`realloc`; `tracking` stores a header
  per allocation and exposes `allocator_live_bytes()` and
  `allocator_live_count()`. Only tracking mode records counters.
- `--allocator-fail-after N` injects allocation failure: the first `N`
  allocation calls succeed and every later call returns `0` until reconfiguration.
- Arena allocation: `arena_new()`, `arena_alloc(arena, size)`,
  `arena_used_bytes(arena)`, `arena_reset(arena)` and `arena_free(arena)`.
  Blocks grow geometrically at 4096 bytes; reset releases every block and
  keeps the arena handle usable.
- Custom allocators register through the runtime ABI hook table:
  `saq_allocator_set_hooks(alloc, free, realloc)`. Language allocation
  builtins route through these hooks.
- `Box<T>` is a built-in owning pointer with `box_new`, `box_get(&Box<T>)`,
  `box_take` (load and free), `box_free`; it allocates through the configured
  language allocator and enables recursive enums. Un-moved box locals and
  fields get automatic drop glue at scope exit/return (sync and task
  completion); `box_get` copies are treated as aliases and are not dropped. `Rc`, `Arc`, `Weak`, `Cell`,
  `Mutex`, `RwLock` are library types.
- Stack allocation, heap allocation, arena allocation and explicit
  deallocation are all available.
- Cross-module allocation follows the ABI rule: allocate and free through the
  owning module's lifecycle function.

## IO and networking

- Blocking and async APIs for files, sockets, stdio.
- Reactor-backed async IO on Linux (epoll/io_uring) and macOS (kqueue).
- DNS, TCP, UDP, TLS as separate modules with explicit effects.
- Backpressure and cancellation are part of the API, not an afterthought.

## Threads and processes

- `Thread::spawn` returns a join handle with failure propagation.
- Channels: bounded and unbounded, MPSC and MPMC.
- `Mutex`, `RwLock`, `Atomic`, `Semaphore`, `Barrier`.
- Process spawn with piped stdin/stdout/stderr, whitespace-split or exact
  newline-separated argv, optional cwd/env, nonblocking line I/O and
  cooperative wait.
- `process { ... }` scopes terminate and reap every child spawned inside the
  block, including on an early `return`. Handles are reference-counted between
  the user and the scope, so an explicit `free` is safe before or after scope
  exit.
- Cancellation sends SIGTERM, waits up to a grace period, then SIGKILL; exit
  status distinguishes normal exit (`exit_code`) from signal termination
  (`termination_signal`, status `128 + signal`).
- `spawn_process_pty` / `spawn_process_pty_argv` open a pseudo-terminal master,
  attach its slave as the child's controlling terminal and configure raw termios
  (no echo or canonical processing). Stdout and stderr share the terminal.
  `set_pty_size(rows, cols)` updates the size with `TIOCSWINSZ` and sends
  `SIGWINCH`; `pty_size()` reads it with `TIOCGWINSZ`. Terminal job control
  (`tcsetpgrp`/foreground groups) is not exposed.
- `Child::signal(sig)` sends an arbitrary per-child POSIX signal;
  `signal_group(sig)` targets the child's process group (every spawned child is
  placed in its own group). `wait_timeout(ms)` returns a `ProcessStatus` with
  the exit code, terminating signal and timeout/normal-exit flags;
  `signal_and_wait(sig, ms)` combines them. Child exit is polled cooperatively;
  there is no pidfd reactor yet.
- Process builtins and `std.process` wrappers require `!{Process}`. The checker
  emits `SAQ1035` when a builtin is used without the declaration and propagates
  the effect through wrapper calls; private functions are checked too.
- `spawn_process_argv(program, args, cwd, env)` treats `args` and `env` as
  newline-separated vectors (arg lines preserve spaces), optionally changes
  directory, and replaces the environment when `env` is non-empty.
- `new_process_vector()` + `ProcessVector::push` + `spawn_process_vectors`
  use a length-prefixed encoding. Entries may contain spaces, colons, quotes
  and literal newlines. Non-empty environment vectors automatically inherit
  `PATH` unless the vector defines it.
- stderr is piped independently: `try_read_stderr_line`/`read_stderr_line` and
  `process_read_stderr_line` mirror the stdout helpers.

## Standard library layout

```text
std
  core          types, memory, ownership, option, result
  collections   vector, hashmap, set, queue
  strings
  math
  io
  filesystem
  network
  async
  concurrency
  process
  time
  sync
  crypto
  serialization
  compression
  reflection
  testing
  platform
```

Rules:

- `core` has no unnecessary dependencies.
- High-level modules declare effects explicitly.
- Each module is independently compiled and content-addressed.
- The stdlib is versioned separately from the compiler and the ABI.

## Panic and errors

- Recoverable errors use `Result` and `?`.
- `panic!` aborts the task or the process depending on the panic strategy.
- Unwinding is not allowed across the stable ABI boundary; boundary functions
  return status codes.
- Async task panics are captured by the task handle and surfaced on join.

## Platform support

Initial targets:

- Linux x86-64 / ARM64;
- macOS x86-64 / ARM64;
- Windows x86-64 / ARM64 (design now, ship later).

Platform differences are recorded in the artifact manifest. The runtime is
modular so an embedded target can link only core + memory + platform.

## v0 async execution

The LLVM backend lowers every `async fn` to a resumable state machine:

- `create` allocates a state object containing the tag, locals, result and
  child-task slots;
- `poll` resumes the state machine and returns `0` (pending) or `1` (ready);
- `await` on another async call polls a child task and propagates `Pending`;
- `await yield_now()` suspends once;
- `destroy` checks the state initialization mask and runs user-defined async
  destructors for live parameters, locals and result values, then frees the
  state object;
- a synchronous caller uses an inline create/poll/result/destroy bridge;
- `spawn(work(...))` creates an opaque `Task<T>` handle and enqueues it on a
  work-stealing pool;
- each worker has a local deque, steals from other workers and falls back to a
  global queue for tasks spawned outside a worker;
- `await task` waits for completion, calls the generated result function and
  destroys the task state;
- `cancel(task)` sets the cooperative cancel flag, waits for the task to stop,
  destroys the state and frees the handle;
- a pending task is requeued after each poll, so other tasks can run and be
  stolen by idle workers.

At process exit the main wrapper calls `saq_executor_shutdown`: it stops new
work, cancels live tasks, joins all workers and runs each remaining state
destructor. This is the task-level async-drop path. A task's parameter/local/result fields with `impl Drop` are destroyed through
their async drop state machine before the task state is freed. The same path runs for `cancel`, `await` cleanup and
explicit executor shutdown. The effect handler stack is
`thread_local`, so each worker/task has isolated handlers. A task may use
effects if it installs its own `handle` scopes; spawn rejects functions with
unhandled exported effects.

The pool size is chosen from, in priority order:

1. `RuntimeBuilder::worker_threads(n)` / `RuntimeBuilder::with_workers(n)`
   before the executor starts (1 through 16);
2. the `SAQ_WORKERS` environment variable;
3. the hardware concurrency, clamped to 2 through 8 by default.

The executor is lazy. `Runtime::new()` and `runtime()` start it; `Runtime::builder()`
does not. Configuration after the first executor operation is ignored.
Associated functions are supported, so the Tokio-shaped entry points work:

```rust
let mut builder = Runtime::builder();
builder.worker_threads(4);
let rt = builder.build();

let value = rt.block_on(spawn(work()));
let other = block_on(spawn(work()));
let future_value = block_on(DelayedValue { value: 42, polls: 0 });
let explicit = block_on_future(DelayedValue { value: 7, polls: 0 });
```

`block_on` / `Runtime::block_on` is compiler-lowered:

- `Task<T>` uses the sync join/result/destroy path;
- an arbitrary user `Future` or a direct async call is lowered to a concrete
  spawned async block (`async { value.await }`) followed by a blocking join;
- `block_on_future` / `Runtime::block_on_future` are explicit signature carriers
  for the arbitrary-future form.

Calls inside an async function are rejected (`SAQ1033`) because they would block
a worker thread. Direct async calls in synchronous code also have the implicit
inline bridge.
Runtime-only observability builtins used by tests:

```text
executor_workers()   -> i32   worker-pool size
executor_configure_workers(n) -> i32  configure before start; 1 on success
executor_pending()   -> i32   unfinished task count
executor_dropped()   -> i32   task state destructors run
executor_shutdown()  -> i32   stop/cancel/join; returns dropped states
```

## Implementation status

| Feature | v0 |
|---|---|
| `block_on` thread executor | implemented |
| capability set | implemented |
| effect context | implemented |
| runtime effect handler stack / vtable dispatch | implemented (thread-local, one-shot + stackful multi-shot) |
| multi-shot algebraic effects | stackful fiber snapshot/restore, cross-function/module, scalar values |
| async state machines / poll / suspension | implemented |
| inline blocking executor bridge | implemented |
| `spawn` task handles + work-stealing executor | implemented |
| task join / result propagation | implemented |
| cooperative cancellation + safe destroy | implemented |
| effects inside tasks | allowed when handled inside the task |
| work-stealing pool / global executor shutdown | implemented |
| async cancellation / task spawn | implemented (cooperative at poll boundaries) |
| multi-thread executor | implemented (work-stealing pool) |
| reactor/timer | implemented: `poll(2)` readiness for TCP/Unix streams + millisecond timer primitive |
| task-level async drop | implemented (cancel/await/shutdown destroys state) |
| user-defined async destructors (`impl Drop { async fn drop }`) | implemented for live parameters/locals/results (path-insensitive move analysis) |
| poll-based user `Future` + `await` lowering | implemented for `Poll<T>`/`Future::poll`; cooperative yield polling, no waker/Pin |
| stdlib modules | `std.collections`, `std.core`, `std.math`, `std.io` and `std.time` have real Rust implementations and compiled `.sqi` modules |
| panic strategy | `--panic unwind` (exit 101) and `--panic abort` (SIGABRT), including worker-task propagation |
| allocator interface | implemented: system/tracking modes, fail-after injection, hook table, arena and pointer access helpers |
| process APIs + structured process scopes | implemented |
| language-level Thread API | planned |

## Allocator

The main wrapper calls `saq_allocator_configure(mode, fail_after)` before the
program entry point. `mode` is `0` for system and `1` for tracking; `fail_after`
is `-1` when unlimited. Runtime functions:

```text
saq_allocator_set_hooks(alloc, free, realloc)
saq_alloc(size) / saq_dealloc(pointer) / saq_realloc(pointer, size)
saq_allocator_live_bytes() / saq_allocator_live_count()
saq_ptr_store_i32(pointer, value) / saq_ptr_load_i32(pointer)
# indexed builtins emit getelementptr + load/store directly
saq_arena_new() / saq_arena_alloc(arena, size) / saq_arena_used_bytes(arena)
saq_arena_reset(arena) / saq_arena_free(arena)
```

The `saq_ptr_*` exports remain for runtime/FFI compatibility. Generated code
lowers `ptr_store_i32`/`ptr_load_i32` directly to LLVM `store`/`load`
instructions, so ordinary Saqima code does not pay a runtime call for each
access. Null and unaligned pointers are invalid in these unsafe builtins.

Tracking mode detects invalid or double frees through the allocation magic and
aborts. System mode performs no bookkeeping and reports zero live values.
Fault injection is active in both modes and counters reset on reconfiguration.

Limitations: live-byte/count tracking covers allocations made through the
language allocator, not every internal runtime allocation (the executor, timer
and process tables use the system allocator directly). The hook table is
process-global, not per-task or per-arena.

## Panic strategy

`saq build/run --panic unwind|abort` selects process panic behavior:

- `unwind` (default): `panic("msg")` prints `panic: msg` to stderr and longjmps
  to the main/worker guard; the process exits 101, including panics in spawned
  tasks (the main wrapper checks a process-wide panic flag).
- `abort`: prints the message and calls `abort()`; the process terminates with
  SIGABRT (shell status 134 on Unix).

Runtime handlers use `setjmp`/`longjmp`; async main is driven through a guarded
poll loop and worker tasks are polled through a guarded `task_poll`.
`assert` and `assert_eq_i32` call the same panic path with `assertion failed`,
so they exit 101 in unwind mode and abort in abort mode.

`catch { ... } with message { ... }` installs a nested panic frame in the
current function. A panic in unwind mode longjmps to that frame, the handler
receives the message and its value becomes the catch result; execution resumes
after the catch expression. Nested catches work through a frame stack. Abort
mode ignores catch frames. In `async fn`, catch has a persistent phase/result
local: each poll re-establishes `setjmp`/`push_frame` while the body is active
and pops frames before suspending. Body/handler may `await`, and a panic after
an await reaches the handler. Early exits (`return`, `break`, `continue`, `?`)
pop the active catch frames before leaving; `break`/`continue` pop only frames
inside the loop being exited.

## Reactor and timer

- `tcp_stream_wait_readable(handle, millis)` / `wait_writable` use `poll(2)`
  with `POLLIN`/`POLLOUT` and return `1` ready, `0` timeout, `-1` invalid.
- `unix_stream_wait_readable` / `wait_writable` mirror this for Unix streams.
- The runtime provides a monotonic min-heap timer queue (`saq_timer_after_ns`,
  readiness/remaining/free and counters) plus a timer thread. The network
  module's `Timer::wait`, `sleep_ns`/`sleep_ms` and task timeouts park the
  current task and are woken by the timer thread. TCP/UDP/Unix and mpsc timeout
  waits and normal line/byte/accept/connect/channel receives additionally park on
  a poll(2) reactor and are woken by fd readiness or a channel wake pipe. File
  and child stdio line/byte waits use the same reactor; non-I/O combinator loops
  still poll cooperatively.
- `interval(period_ms)` / `interval_at(start_ms, period_ms)` provide a
  repeatable `Interval` over the same timer queue. `tick().await` waits until
  the next absolute monotonic deadline and returns the tick ordinal. The first
  `interval` tick is immediate, `interval_at` delays it, missed ticks are
  delivered back-to-back (burst), and `reset()` schedules the next tick now.
- `timer_sleep_ms(millis)` is async-only. A bare call in an async function is
  an implicit await: it inserts a timer-queue entry, parks the current task and
  returns the worker to the executor; the timer thread wakes the task at the
  deadline. `timer_sleep_ms(millis).await` is also accepted. Calls in
  synchronous functions are rejected with `SAQ1033`; there is no blocking
  worker path.
- Wrappers: `TcpStream::wait_readable/wait_writable`,
  `UnixStream::wait_readable/wait_writable`.

## Standard library modules

- `core`: `libs/saqima-std/src/core.sqi` defines `Option<T>` and
  `Result<T, E>` with borrowing predicates (`is_some`, `is_none`, `is_ok`,
  `is_err`), consuming operations (`unwrap_or`, `unwrap`) and conversions
  (`ok`, `err`). Methods are declared in `impl<T> Option<T>` and
  `impl<T, E> Result<T, E>` blocks; enum methods use the same
  checker/codegen path as struct methods, and matching through `&Enum` loads
  the enum before dispatching. `?` propagates `Err`/`None` when the enclosing
  function returns the same `Result`/`Option` type. The Rust surface
  re-exports `Option`/`Result` plus the matching helper functions.
- `collections`: `libs/saqima-std/src/collections.sqi` provides growable
  `I32Vec` and `I32Queue` values backed by `alloc`/`realloc`/`dealloc`.
  `I32Vec` doubles its capacity from 4; `I32Queue` compacts or doubles when
  the tail reaches the end. Both expose `len`, `capacity`, `is_empty`,
  `push`, `pop`, `clear` and an explicit `free`.
- `collections::Vec<T>` is a generic growable vector backed by the runtime's
  byte-addressed `saq_vec` (element size stored at creation). It exposes
  `len`, `capacity`, `is_empty`, `push`, `get`, `set`, `pop`, `clear` and
  `free`. `for value in &vec` iterates in index order without consuming the
  vector. The Rust surface provides `Vec<T>` with `IntoIterator` for owned,
  shared and mutable references. Storage is byte-copy and element destructors
  are not implemented yet. Async iteration is supported: an `await` in a
  `Vec<T>` loop body persists the vector handle and index in task state.
- `collections::Iterator` is a common single-pass trait with an associated
  `Item` type and `next(&mut self) -> Option<Self::Item>`.
  `VecIter<T>`/`QueueIter<T>` are non-owning index iterators. They store an
  owner view (`&Vec<T>`, or a `VecIter` over `&Queue::items`) so the NLL
  checker keeps the container borrowed until the iterator's last use;
  `values.free()` while an iterator is still live is `SAQ1013`, and returning
  an iterator over a local vector is `SAQ1020`. `Queue<T>` is a growable FIFO
  built on `Vec<T>` and also implements `Iterator` destructively.
  `Queue` exposes `queue_of`, `len`, `backing_len`, `capacity`, `is_empty`,
  `push`, `front`, `try_pop`, `compact`, `iter`, `clear` and `free`.
  `try_pop` advances a head index; when the consumed prefix reaches about half
  of the backing length it moves the live elements to the front, truncates the
  backing vector and resets the head, so a long push/pop workload keeps the
  backing length bounded. `Vec<T>` exposes `truncate(len)` for the same
  operation. The Rust surface provides `Queue<T>` with the same
  head/compaction algorithm plus `Iterator` and borrowed `IntoIterator`.
- `VecIter<T>`/`QueueIter<T>` expose lazy `map`/`filter` adapters returning a
  `Pipeline<T>`, which transitively keeps the same borrow. A pipeline stores up to four stages inline (no heap), applies
  them per element in order, and implements `Iterator`, so
  `for value in values.iter().filter(p).map(f)` works. `map` takes
  `fn(&T) -> T` and preserves the element type; `filter` takes
  `fn(&T) -> bool`. Function pointers are first-class values (functions can be
  stored in structs/fields and called indirectly), but closures are not
  implemented. The Rust surface uses the native `Iterator::map`/`filter`
  adapters, tested with the same element sequences.
- `math`: `crates/saqima-std/src/math.rs` and
  `libs/saqima-std/src/math.sqi` provide `gcd`, `lcm`, `is_prime`, `clamp`
  and `abs`.
- `io`: `libs/saqima-std/src/io.sqi` exposes line-oriented `File` handles
  (`open`, `try_read_line`, async `read_line`, async `write_line`, `flush`,
  `close`) with `Line` status/EOF helpers. Reads and writes park on the
  runtime's file reactor. The Rust surface provides `read_lines`,
  `write_lines` and `append_lines`.
- `time`: `libs/saqima-std/src/time.sqi` exposes `now_ns`, `now_ms`,
  `elapsed_ms`, `deadline_after_ms`, `is_past`, async `sleep_ns` and
  async `sleep_ms` backed by the timer queue. The Rust surface provides the
  same clock helpers plus `measure_ns`.

### Expanded standard library (2026-12)

The library now covers the complete surface tracked in
[`todo/STDLIB-2026-12-03.md`](../todo/STDLIB-2026-12-03.md):

- Runtime modules: `core`, `collections`, `iter`, `string`, `math`, `io`,
  `fs`, `os`, `sync`, `thread`, `async`, `net`, `http`, `encoding`,
  `compress`, `crypto`, `time`, `test`.
- Official toolchain modules: `log`, `debug`, `cli`.

Every module has a Saqima source in `libs/saqima-std/src`, a Rust mirror in
`crates/saqima-std/src`, and an end-to-end test in
`crates/saqima-driver/tests/stdlib_libraries.rs`. Runtime primitives that
cannot be expressed in the current language subset live in
`crates/saqima-codegen-llvm/runtime/stdlib.c` and are registered as
`saq_std_*` FFI functions.

`cli` now includes a small command framework in addition to raw argument
access. `Command` owns a name, summary and `fn(&Args) -> i32` handler;
`dispatch` handles `--help`/`help`, `--version`, `completion --shell
bash|zsh|fish`, routes the first matching command token, and returns exit code
2 with help on stderr for a missing or unknown command. `help_text`,
`version_text`, `usage_text`, `required_value`, `one_of`, `count_between` and
`ensure` are available to application code. The generated surface and its
limits are specified in
[`26-standard-library-design.md`](26-standard-library-design.md); the executable
example is [`examples/cli_demo.sqi`](../examples/cli_demo.sqi), covered by
`crates/saqima-driver/tests/stdlib_cli.rs`.

The advertised network and crypto backends are available: `http` implements
an HTTPS client through the system `libcurl`, `ws://` WebSocket handshakes and
frames, `crypto` implements AES-128-CTR and Ed25519 keys/signatures, and
`compress` uses the system `libzstd` backend. The HTTP server is plaintext only
(no TLS listener); WebSockets cover `ws://`, not `wss://`.

Project-level tests import and exercise each compiled module. Consecutive
file/TCP line reads keep the four most recent payloads stable; older payloads
are overwritten. Generic containers beyond the i32 specializations remain
planned.

`?` propagates `Err`/`None` when the enclosing function returns the same type;
when the error type differs, it calls an explicit
`E1::into_error(self) -> E2` inherent method. Async `?` stores the function
result in task state and finishes the poll; it also works inside async catch
bodies with frame cleanup. There is no blanket
`From`/`Into`. `unwrap_or`/`unwrap`/`ok`/`err` consume `self`; only the
predicates borrow. Reference matching copies the scrutinee, so it is only
appropriate for copy-like payloads. Generic containers and iterators remain
planned.

## Structured concurrency scopes

`scope { ... }` opens a lexical task scope. Every `spawn(...)` executed inside
the block is registered with the scope; at block exit `saq_scope_end` waits for
each task and releases the scope's reference. A task that was explicitly
awaited/destroyed is still safe because task handles are reference-counted
(owner handle + scope entry); the state is destroyed exactly once when the last
reference is released.

```saqima
async fn work() -> i32 {
    scope {
        let task = spawn(step());
        1
    }
}
```

No explicit `await` is required for the scope to join `task`. Nested scopes
attach tasks to the innermost lexical scope. `await` inside a scope body is
lowered by the async state machine and the scope handle is persisted in task
state across suspension points. If the enclosing task is canceled while
suspended inside the scope, the runtime cancels the remaining children and reaps
them. Scope teardown uses a locked idle/running handshake: if cancellation
arrives while the parent is already waiting, an idle child is canceled and
finished directly, so a parked child cannot strand the only worker. `Send`
checking rejects spawn arguments that would move non-thread-safe values across
the executor.

User-defined futures use a poll trait: `Poll<T>` is `Ready(T)` or `Pending`, and
`Future` provides `type Output` plus
`fn poll(&mut self, cx: &mut Context) -> Poll<Output>`. `value.await` creates a
`Context` with a task-retaining `Waker`, moves the future into `pin_future`,
polls through the internal `pin_as_mut` borrow, and parks the task with
`task_park` while `Pending`; a waker call or timeout wake re-enqueues the task
with the pinned future/context/result state persisted. The pin lives in a fixed
async task-state slot, so the future address is stable across polls. `Pin<T>`
exposes no safe accessor that could move the value out. The direct async-main
bridge falls back to yielding when no worker task owns the poll. `Waker` is
cloneable and releases its task reference on drop. `timeout_any_future(future,
ms, &mut out)` uses a waker context plus a timer registration, copying the
output on completion or returning false on expiry. `Unpin`, self-referential
`unsafe` pin projections and non-Copy output drop tracking are not implemented.
Branch-body `select!` uses `JoinSet<T>` and an out slot; Copy and non-Copy
payloads such as `String`, including structs with a custom `Drop` impl, work
because assignment to a moved local reinitializes it. `future_task(future)`
lowers an arbitrary user `Future` to
`join_handle(spawn(async { future.await }))`, so user futures can participate in
`select!`. The generated async result function clears the result ownership flag
when a result is taken, and explicit task destroy releases the state eagerly
even while wakers retain the control block, so the output and residual future
fields each drop once. Executor shutdown destroys task state after releasing the
global task-list lock, allowing state destructors that drop wakers to release
task references without deadlocking.
Streaming async iteration uses `AsyncIterator`:

```rust
pub enum AsyncNext<T> { Item(T), Done }

pub trait AsyncIterator {
    type Item;
    async fn next(&mut self) -> AsyncNext<Self::Item>;
    fn poll_next(&mut self, cx: &mut Context) -> PollNext<Self::Item>;
}
```

`PollNext` is `Item(T)`, `Pending` or `Done`. `stream_next(&mut stream)` polls
with the current task waker and parks with `task_park` on `Pending`; the
async-main bridge falls back to yielding when no worker task owns the poll.
In an async function, `for value in stream` lowers to repeated
`stream.next().await` calls and an `AsyncNext::{Item, Done}` match. The stream
and loop state persist across suspension points, and the body may use `await`,
`break` and `continue`. Manual `stream.next().await` is also supported.
Basic step combinators are `stream_map_next`/`stream_poll_map`,
`stream_filter_next`/`stream_poll_filter` (using `FilterStep::Keep`/`Skip`) and
`stream_take_next`/`stream_poll_take`. They are step functions rather than a
full `StreamExt` chain of wrapper types. The async for loop requires an async
function.
`await` is also lowered inside `if`/`match` branches and `for` loops over arrays,
`Vec<T>`, numeric ranges and any type implementing `collections::Iterator`.
`Iterator` loops lower to repeated `next()` calls and an `Option` match; the
iterator value and loop state are persisted across suspension points. Branch
result slots and array/vector/range/index state are persisted in task state.
`Send` for user-defined negative impls is not implemented. Process scopes are
thread-local: a child spawned inside a task that migrates to another worker
thread is not attached to the lexical process scope.

## Processor model
