# saqima-network — Tokio feature gap

This document records what a Tokio-style library can and cannot do on Saqima
v0.1 + the compiler/runtime patches. P0/P1, i32 mpsc/mutex/rwlock/semaphore,
split oneshot, Copy-payload mpsc/broadcast/watch/mutex/rwlock, a monotonic
waker-driven monotonic timer queue with task parking, sleep/task-timeout
integration and cooperative channel/socket timeout polling,
bounded interval, fixed-arity/collection join/select, generic task timeouts,
line- and byte-oriented TCP/UDP/Unix, file and child-process I/O with network
timeouts, byte buffers and TCP/Unix half-close, filesystem handles, child
processes,
non-Copy mpsc/broadcast/watch/mutex/rwlock, a general i64 semaphore,
synchronous local-guard Drop, reference-aware `Sync` auto-trait checking and
structured `scope { ... }` task scopes with await persistence, `if`/`match`/
`for` await lowering and mid-suspension cancellation are implemented; general
branch-body `select!`, non-array async iteration and arbitrary-future APIs are
still blocked.

## What Saqima already provides

Saqima's async is a language/runtime feature, not a library abstraction:

- `async fn`, `await` (prefix and `.await`), `async fn main`;
- `spawn(async_fn_call(...))`, `cancel(task)`, `yield_now()`;
- work-stealing executor, `SAQ_WORKERS` (2–16), global shutdown;
- state-machine lowering (`create`/`poll`/`destroy`/`result`);
- task/parameter/local/result async drop;
- effectful async functions (`async fn f() -> i32 !{Network}`);
- an opaque async ABI at stable module boundaries (`poll`/`cancel`/`destroy`).

## P1 additions in this package

The compiler patch `patches/0001-task-handles.patch` adds:

- `Task<T>` as a nameable surface type;
- type inference/substitution through `Task<T>`;
- cross-module generic async symbol resolution, fixing the old `%bb0`
  undefined-label failure;
- generic `JoinHandle<T>` with `join()` / `abort()`;
- free functions `join_handle<T>`, `join_task<T>`, `abort_task<T>`.

## Feature matrix

| Tokio feature | Status | Why |
|---|---|---|
| Multi-thread runtime | ✅ built in | Global work-stealing pool, `SAQ_WORKERS` |
| Runtime builder / `Runtime::new` | ⚠️ facade only | One global executor; no builder; static methods are not supported |
| `Runtime::block_on` | ⚠️ bridge only | Sync `main` can call async code through the inline poll bridge; no generic `block_on` API |
| `spawn` | ✅ direct calls | Functions, methods, imported/generic async calls; arbitrary `Future`/async blocks/closures blocked |
| Structured `scope { ... }` | ✅ partial | Tracks spawns, joins on normal exit, lowers `await` in `if`/`match`/array-`for` scope bodies with state-persisted scope/branch/loop slots, and cancels/reaps children when the parent is canceled while suspended |
| `JoinHandle` / task handle | ✅ with patch | `JoinHandle<T>` + generic `join_task` / `abort_task` + `is_finished` |
| Cross-module generic async | ✅ with patch | `async_call_target` resolves imported monomorphized symbols |
| `yield_now` | ✅ | Language builtin |
| `Timer` / `sleep_ms` / `sleep_ns` | ✅ waker-driven timer queue | Monotonic min-heap deadlines, timer-thread task wake, park/wake stats |
| `mpsc_recv_timeout` | ⚠️ channel timeout | Cooperative `try_recv` + runtime timer; no channel waker yet |
| `join_timeout_i32` | ✅ waker-driven task timeout | Timer schedules target cancellation, joins, reports timeout; i32 result only |
| `interval_i32` | ⚠️ bounded stream | Producer task + mpsc; fixed tick count, no repeatable stream type |
| `timeout_into<T>(h, ms, &mut out)` | ✅ waker-driven task timeout | Timer schedules cancellation, joins, copies completed result; aborts on expiry |
| `timeout!(async_call, ms, &mut out)` | ✅ parser expansion | Spawns a direct async call and applies generic task timeout; any Copy result |
| `timeout(future)` over arbitrary Future objects | ❌ blocked | No arbitrary `Future` trait; timers exist but cannot wrap arbitrary futures |
| `join2` / `join3` | ✅ fixed arity | Join two / three handles after tasks are spawned |
| `select2_recv_i32` / `select2_join_i32` | ✅ fixed arity | Poll two receivers / task-done flags |
| `select3_join_i32` | ✅ fixed arity | Poll three task-done flags and abort the losers |
| `JoinSetI32` | ✅ variadic by collection | Runtime list of i32 task handles; `join_sum` / `select_first` accept any count |
| `JoinSet<T>` | ✅ generic by collection | Runtime task list + codegen result copy; arbitrary-count `join_next_into` / `select_first_into` for Copy payloads |
| `try_join2_i32` | ✅ fixed arity | Non-blocking result read; returns handles when pending |
| `join!` / `select!` literal syntax | ✅ parser expansion | `join!` returns an array; `select!` returns first i32 result or writes any Copy result via an out slot |
| `select!` over arbitrary futures/branches | ❌ blocked | No general `Future`/branch-body macro expansion |
| `oneshot_i32` (split) | ✅ runtime-backed | Sender/receiver handles over a single runtime slot |
| `oneshot<T>` (pre-filled) | ⚠️ partial | Task-backed one-value handoff |
| `mpsc_i32` | ✅ runtime-backed | Unbounded queue in `tasks.c` (pthread mutex + linked list), opaque `u64` handles |
| `mpsc<T>` (Copy payload) | ⚠️ partial | Byte-copy queue + sample scratch slot |
| `OwnedMpsc<T>` (non-Copy) | ✅ runtime-backed | Per-message drop callback + `recv_into(&mut T)`; non-Copy mpsc only |
| `broadcast_i32` | ✅ runtime-backed | Per-subscriber cursors over a retained message list |
| `watch_i32` | ✅ runtime-backed | Latest value + versions, per-receiver seen version |
| `broadcast<T>` / `watch<T>` | ⚠️ Copy payload only | Byte-copy storage + sample scratch slot |
| `OwnedBroadcast<T>` / `OwnedWatch<T>` | ✅ Clone+Drop runtime-backed | `clone_into` callback per message/value; drop callbacks on overwrite/free |
| `MutexI32` | ✅ runtime-backed | pthread mutex + `i32` payload; cooperative `lock()` |
| `Mutex<T>` (Copy payload) | ⚠️ partial | Byte-copy payload + sample scratch |
| `OwnedMutex<T>` | ✅ Clone+Drop runtime-backed | `clone_into` get, drop on set/free |
| `RwLockI32` | ✅ runtime-backed | pthread rwlock + `i32` payload; cooperative read/write acquire |
| `RwLock<T>` (Copy payload) | ⚠️ partial | Byte-copy payload + sample scratch |
| `OwnedRwLock<T>` | ✅ Clone+Drop runtime-backed | `clone_into` get, drop on set/free |
| `SemaphoreI32` | ✅ runtime-backed | i32 counting semaphore + cooperative acquire/release |
| `Semaphore` | ✅ runtime-backed | i64 permits, runtime mutex, explicit release + sync-drop guard RAII |
| `ByteBuf` | ✅ runtime-backed | Growable reusable byte storage; push/get/set/resize/reserve/load-string |
| TCP listener / stream | ⚠️ partial | Nonblocking sockets + cooperative accept/connect, line/byte read/write, timeouts and `SHUT_WR` half-close; no scatter/gather or TLS |
| UDP datagram | ⚠️ partial | Nonblocking line and `ByteBuf` send/recv with cooperative timeouts; no datagram half-close model |
| Unix-domain sockets | ⚠️ partial | Nonblocking listener/stream + cooperative line/byte I/O, timeouts and `SHUT_WR` half-close |
| Filesystem | ⚠️ partial | Cooperative open, line and raw `ByteBuf` read/write/close; line APIs use 4 KiB buffers |
| Process spawn / stdio | ⚠️ partial | fork/exec + nonblocking line and raw byte stdin/stdout/stderr + waitpid + cancel/kill; no PTY/arbitrary signal delivery |
| `spawn_blocking` | ❌ blocked | First-class function values fail in codegen |
| Task-local storage | ❌ blocked | No per-task map/heap storage |
| `tracing` / instrumentation | ❌ blocked | No macro system or subscriber layer |
| `Sync` auto-trait | ✅ reference-aware | Structural field/generic check; `&T`/`&mut T` recurse into `T`; raw/fn pointers are non-`Sync` |
| `Send` reference rules | ✅ reference-aware | `&T: Send` when `T: Sync`; `&mut T: Send` when `T: Send` |
| Stable cross-module async ABI | ✅ partially | Opaque handle protocol exists; library-level handles now work |

## Evidence

### Task handles work

`libs/saqima-network/src/network.sqi` has 143 passing tests, including:

```text
test network::join2_works ... ok
test network::join3_works ... ok
test network::join_bang_variadic ... ok
test network::select_bang_variadic ... ok
test network::select_bang_generic_struct ... ok
test network::select_bang_generic_i32_out ... ok
test network::select3_join_i32_picks_first ... ok
test network::join_set_i32_variadic ... ok
test network::select_set_i32_variadic ... ok
test network::join_set_i32_empty ... ok
test network::join_set_generic_variadic ... ok
test network::select_set_generic_variadic ... ok
test network::join_set_generic_empty ... ok
test network::join_handle_method_works ... ok
test network::join_task_works ... ok
test network::join_timeout_expires ... ok
test network::join_timeout_returns_value ... ok
test network::mpsc_i32_concurrent ... ok
test network::mpsc_i32_timeout ... ok
test network::mpsc_generic_i32 ... ok
test network::mpsc_generic_struct ... ok
test network::owned_mpsc_drop_on_free ... ok
test network::owned_mpsc_recv_noncopy ... ok
test network::owned_mpsc_closed_send_drops ... ok
test network::owned_broadcast_clone_drop ... ok
test network::owned_broadcast_two_receivers ... ok
test network::owned_watch_clone_drop ... ok
test network::owned_mutex_set_drop ... ok
test network::owned_mutex_get_into_sync ... ok
test network::owned_rwlock_set_drop ... ok
test network::oneshot_i32_split ... ok
test network::interval_i32_ticks ... ok
test network::mutex_i32_concurrent ... ok
test network::mutex_generic_i32 ... ok
test network::mutex_generic_blocking ... ok
test network::mutex_generic_struct ... ok
test network::mutex_generic_concurrent ... ok
test network::rwlock_i32_concurrent ... ok
test network::rwlock_generic_i32 ... ok
test network::rwlock_generic_struct ... ok
test network::rwlock_generic_concurrent ... ok
test network::semaphore_i32_concurrent ... ok
test network::semaphore_generic_basic ... ok
test network::semaphore_generic_async ... ok
test network::semaphore_generic_concurrent ... ok
test network::semaphore_generic_drop ... ok
test network::broadcast_i32_two_receivers ... ok
test network::broadcast_generic_i32 ... ok
test network::broadcast_generic_struct ... ok
test network::watch_i32_latest ... ok
test network::watch_generic_i32 ... ok
test network::tcp_loopback_line ... ok
test network::tcp_try_accept_empty ... ok
test network::tcp_connect_timeout_success ... ok
test network::tcp_connect_timeout_invalid ... ok
test network::tcp_read_line_timeout_expires ... ok
test network::tcp_write_line_timeout_expires ... ok
test network::byte_buf_reuses_storage ... ok
test network::tcp_byte_large_write_reuses_read_buffer ... ok
test network::tcp_byte_roundtrip_and_half_close ... ok
test network::udp_byte_roundtrip ... ok
test network::udp_recv_from_timeout_expires ... ok
test network::udp_send_to_timeout_success ... ok
test network::udp_try_recv_empty ... ok
test network::udp_loopback_line ... ok
test network::udp_reply_line ... ok
test network::fs_write_read_lines ... ok
test network::fs_byte_roundtrip_reuses_buffer ... ok
test network::fs_exists_and_remove ... ok
test network::fs_open_missing ... ok
test network::unix_connect_timeout_success ... ok
test network::unix_connect_timeout_invalid ... ok
test network::unix_read_line_timeout_expires ... ok
test network::unix_write_line_timeout_expires ... ok
test network::unix_byte_roundtrip_and_half_close ... ok
test network::unix_try_accept_empty ... ok
test network::unix_loopback_line ... ok
test network::unix_missing_connect ... ok
test network::process_echo_line ... ok
test network::process_cat_stdin_line ... ok
test network::process_byte_stdio_roundtrip ... ok
test network::process_byte_stderr_read ... ok
test network::process_missing_program ... ok
test network::string_helpers_work ... ok
test network::sync_bound_accepts_i32 ... ok
test network::sync_bound_accepts_references ... ok
test network::scope_joins_spawned_tasks ... ok
test network::scope_await_joins_spawned_tasks ... ok
test network::scope_await_if_match_for ... ok
test network::scope_cancels_child_on_parent_cancel ... ok
test network::scope_cancels_child_inside_if ... ok
test network::scope_cancels_child_inside_for ... ok
test network::scope_cancels_child_while_parent_suspended ... ok
test network::sleep_uses_timer_queue ... ok
test network::timer_queue_expires_and_cancels ... ok
test network::timer_wait_parks_spawned_task ... ok
test network::sleep_wakes_parked_task_from_timer_thread ... ok
test network::cancel_wakes_parked_timer_task ... ok
test network::watch_generic_struct ... ok
test network::select2_recv_i32_picks_ready ... ok
test network::select2_join_i32_picks_first ... ok
test network::try_join2_i32_becomes_ready ... ok
test network::task_result_into_works ... ok
test network::timeout_completes ... ok
test network::timeout_expires ... ok
test network::timeout_into_struct ... ok
test network::timeout_bang_completes ... ok
test network::timeout_bang_expires ... ok
test network::timeout_bang_struct ... ok
test network::task_is_finished_eventually ... ok
test network::abort_handle_works ... ok
test network::spawn_double_handle_works ... ok
test network::spawn_method_works ... ok
test result: ok. 143 passed; 0 failed; 0 cached
```

### Cross-module channels, broadcast/watch and select work

The example project spawns a producer/consumer pair over `channel_i32`, two
tasks incrementing a shared `mutex_i32`, two writers on `rwlock_i32`, three
workers sharing a `semaphore_i32`, exercises broadcast/watch/select, runs
join3/select3, dynamic `JoinSetI32` and generic `JoinSet<T>` join/select, a
generic task timeout, loopback TCP/UDP/Unix line round-trips, a child-process
stdio round-trip and writes/reads a temporary file:

```text
mpsc total:
42
mpsc<T>:
42
mpsc<Msg>:
42
mutex total:
200
mutex<T>:
200
rwlock total:
200
rwlock<T>:
200
semaphore count:
2
try_join2:
42
timeout<T>:
42
broadcast:
42
broadcast<T>:
42
watch:
2
watch<T>:
42
tcp line:
1
udp line:
1
unix line:
1
process line:
1
fs line:
1
exit code: 0
```

### Cross-module generic async works

A two-module project with `JoinHandle<T>` in `network_lib` and the application in
`app.main` builds and runs:

```text
$ saq build . --run --output ./app_method
...
42
exit code: 0
```

The same works with the free function form:

```text
$ saq build . --run --output ./app_generic
...
42
exit code: 0
```

The old failure was:

```text
error: use of undefined value '%bb0'
```

Root cause: imported generic async functions are monomorphized as
`imported_<module>_<function>__<types>` under the defining module, while the IR
call recorded the calling module. `async_call_info` therefore did not find the
async definition and emitted a direct call instead of the `_create/_poll/
_result/_destroy` state-machine protocol. `async_call_target` now resolves the
real module/name and the correct symbols are used.

## Remaining blockers

### 1. Mutable arrays / heap collections

```text
Error[SAQ1009]: cannot assign to an immutable or non-place expression
```

Without array element assignment there is no user-owned channel queue, ring
buffer or byte buffer. The runtime now owns i32/Copy and callback-managed
non-Copy queues plus `ByteBuf`, but there is no user-facing `Box`/`Vec`. This
still blocks user-owned buffers, task-local maps and generic collections.

### 2. Synchronization

No user-facing atomics. The runtime provides pthread-backed i32 primitives,
Copy-payload channels/sync, Clone+Drop owned channels/sync and a general i64
`Semaphore`; user-defined shared state still needs a heap/interior-mutability
layer.

### 3. Timer and reactor

`sleep_ms`/`sleep_ns` and task timeouts use a runtime monotonic min-heap timer
queue with a timer thread: a task parks, and expiry wakes it through the
executor. `Timer::wait`, park/wake counters and cancellation cleanup are
implemented. There is still no repeatable interval stream or general
`timeout(future)`. Channel and socket timeout loops still poll timer readiness
with `yield_now`; reactor readiness uses `poll(2)` wrappers, not epoll/kqueue/
IOCP.

### 4. Async I/O surface

The runtime has line- and byte-oriented TCP, UDP, Unix-domain socket, filesystem
and child-process stdio layers. `ByteBuf` provides runtime-backed binary
payloads; TCP and Unix streams expose raw byte reads, writes and `SHUT_WR`
half-close, UDP exposes binary datagrams, and file/child stdio expose raw byte
reads and writes. TCP, UDP and Unix sockets have cooperative timeouts.
Child-process PTY/arbitrary signal delivery remains missing.

### 5. Combinators and safety

No `Future` trait or user-defined futures; only fixed `select2_*`/`join2`/
`try_join2_i32`. Reference-aware `Send`/`Sync` checking and lexical
`scope { ... }` task scopes exist with await persistence in `if`/`match`/
array-`for` branches and mid-suspension cancellation; general branch-body
`select!` and non-array async iteration are still missing. `spawn` supports
direct function/method/imported/generic async calls, but not arbitrary `Future`
values or async blocks/closures.

## Roadmap

| Phase | Deliverable | Status |
|---|---|---|
| P0 | Runtime facade, yield/sleep_ticks, concrete spawn patterns, tests, docs | done |
| P1 | Surface `Task<T>`, `JoinHandle<T>`, generic join/abort, cross-module generic async | done |
| P2 | Runtime-backed i32 mpsc/mutex/rwlock/semaphore/broadcast/watch; generic channels/sync | partial: i32 primitives + split oneshot + Copy mpsc<T>/broadcast<T>/watch<T>/Mutex<T>/RwLock<T> |
| P3 | Timer queue + reactor + async TCP/UDP/Unix/fs/process | partial: waker-driven timer queue + task timeouts, cooperative channel/socket timeout polling, bounded `interval_i32`, line/byte TCP/UDP/Unix/fs/process, TCP/Unix half-close; socket/channel reactor wakers, PTY/arbitrary signals blocked |
| P4 | `Future`/variadic `select!`/`join!`, `Sync`, structured concurrency | partial: literal `join!`/`select!`/`timeout!`, generic `JoinSet<T>`, direct generic/method `spawn`, reference-aware `Send`/`Sync`, scope await persistence in `if`/`match`/array-`for` and mid-suspension cancel; arbitrary futures and non-array async iteration blocked |

## Bottom line

P0, P1, split/oneshot channels, Copy-payload `mpsc<T>`/`broadcast<T>`/
`watch<T>`/`Mutex<T>`/`RwLock<T>`, i32 mpsc/mutex/rwlock/semaphore/broadcast/
watch, fixed select/join (two and three tasks), dynamic `JoinSetI32` and generic
`JoinSet<T>` arbitrary-count collections, generic task timeouts, bounded
interval, a cooperative timer queue, line- and byte-oriented
TCP/UDP/Unix, filesystem and child-process I/O with network timeouts and
TCP/Unix half-close, piped child
processes, non-Copy mpsc/broadcast/watch/mutex/rwlock, a
general i64 `Semaphore` with sync-drop guard RAII, reference-aware `Sync`
checking, literal `join!`/`select!`/`timeout!` parser expansions, direct
generic/method `spawn` and structured `scope { ... }` scopes are implemented,
tested and documented, including generic Copy-result `select!` via an out slot.
A feature-complete Tokio port is still not possible in Saqima v0.1 alone:
socket/channel reactor wakers, timeout over arbitrary existing `Future` objects,
spawn of async blocks/closures, general branch-body `select!`, non-array async
iteration and process PTY/arbitrary signal delivery require P2–P4
compiler/runtime work.
