# 10 — Runtime and Standard Library

## Runtime modules

```text
Saqima Runtime
  Core Runtime       process start, panic, TLS, version negotiation
  Memory Runtime     allocator, drop glue, arenas
  Task Runtime       spawn, join, cancellation, structured concurrency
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
- custom executor support through a stable runtime interface;
- no hidden global runtime: the program chooses and initializes one.

The executor owns:

- the run queue;
- the reactor (epoll/kqueue/IOCP);
- the timer wheel;
- the waker registry;
- task cancellation.

The async ABI (`poll`/`cancel`/`destroy`) lets a task written by one module be
polled by a compatible executor without sharing compiler layout.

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

- Default allocator: system allocator with an optional arena layer.
- Custom allocators implement a stable allocator interface.
- `Box`, `Rc`, `Arc`, `Weak`, `Cell`, `Mutex`, `RwLock` are library types.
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
- Process spawn with explicit stdio, environment and signal handling.
- All process operations require the `process` capability.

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
- `destroy` frees the state object;
- a synchronous caller uses an inline create/poll/result/destroy bridge;
- `spawn(work(...))` creates a `Task<T>` handle backed by a pthread that polls
  the state machine in a loop;
- `await task` joins the thread, calls the generated result function and
  destroys the handle;
- `cancel(task)` sets a cooperative cancel flag, joins, destroys the state and
  frees the handle.

The v0 executor is one OS thread per task (no work-stealing pool). The effect
handler stack is `thread_local`, so each task has isolated handlers. A task may
use effects if it installs its own `handle` scope; spawn rejects functions with
unhandled exported effects.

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
| `spawn` task handles + pthread executor | implemented |
| task join / result propagation | implemented |
| cooperative cancellation + safe destroy | implemented |
| effects inside tasks | allowed when handled inside the task |
| work-stealing pool / global executor shutdown | planned |
| async cancellation / task spawn | planned |
| multi-thread executor | planned |
| reactor/timer | planned |
| stdlib modules | facade only |
| panic strategy | planned |
| allocator interface | planned |
| process/thread APIs | planned |
