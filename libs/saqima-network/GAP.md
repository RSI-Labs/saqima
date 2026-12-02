# saqima-network — Tokio feature gap

This document records what a Tokio-style library can and cannot do on Saqima
v0.1 + the compiler/runtime patches. P0/P1, i32 mpsc/mutex/rwlock/semaphore,
split oneshot, Copy-payload mpsc/broadcast/watch/mutex/rwlock, a monotonic
waker-driven monotonic timer queue with task parking, timer and poll(2) reactor
wakeups for sleep, task timeouts, normal/timeout network waits and normal/timeout
mpsc receives,
bounded interval, fixed-arity/collection join/select, i32/generic non-Copy and
custom-`Drop` branch-body select with winner binding, arbitrary user futures via
`future_task`, generic task timeouts, capturing async
blocks with inferred value returns and nested early `return`,
line- and byte-oriented TCP/UDP/Unix, file and child-process I/O with network
timeouts, byte buffers and TCP/Unix half-close, filesystem handles, child
processes,
non-Copy mpsc/broadcast/watch/mutex/rwlock, a general i64 semaphore,
synchronous local-guard Drop, reference-aware `Sync` auto-trait checking and
structured `scope { ... }` task scopes with await persistence, `if`/`match`/
array/range `for` await lowering and mid-suspension cancellation are implemented;
general non-Copy/arbitrary-future branch-body `select!`, app-local struct results
in cross-module generic branch binding and other arbitrary-future APIs are still
blocked; synchronous and streaming async iterators are supported.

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
| Multi-thread runtime | ✅ built in | Lazy process-wide work-stealing pool; `RuntimeBuilder` before start, then `SAQ_WORKERS` |
| Runtime builder / `Runtime::new` | ✅ partial | `RuntimeBuilder::new/with_workers/worker_threads/build`, `Runtime::new()`; one process-wide pool, no pluggable/multiple runtimes |
| `Runtime::block_on` | ✅ partial | Compiler-lowered `block_on` / `Runtime::block_on` for `Task<T>`, arbitrary user futures and direct async calls; `block_on_future` explicit form; rejected inside async functions |
| `spawn` | ✅ partial | Functions, methods, imported/generic async calls and `async { ... }` blocks with by-value captures; closures blocked |
| `SpawnedFuture<T>` / `timeout_future` | ⚠️ task-backed | Wraps spawned tasks/async blocks (including captured/value results); join/abort/timeout |
| User-defined `Future` trait | ✅ partial | `Poll<T>` + `Future::poll(&mut self, cx: &mut Context) -> Poll<Output>`; `await` creates a task waker, pins the future and parks until woken; no `Unpin`/self-referential unsafe APIs |
| `Waker` / `Context` | ✅ partial | Task-retaining waker, clone/wake/drop, poll context; main-bridge fallback yields instead of parking |
| `Pin<T>` / `pin_future` | ✅ partial | Future pinned in a fixed task-state slot; no safe move-out accessor; internal `pin_as_mut` borrows for polling; no public `as_mut` or `Unpin` |
| `timeout_any_future<F: Future>` | ✅ partial | Waker/timer-aware poll loop for any user-defined future; copies output on completion; output must fit the caller's `&mut` slot |
| `async { ... }` | ⚠️ partial | Compiler lowers to a private synthetic async fn; by-value outer captures, inferred result type, value `return` in nested control flow and after `await`; no reference capture modes or generic-enclosing support |
| Structured `scope { ... }` | ✅ partial | Tracks spawns, joins on normal exit, lowers `await` in `if`/`match`/array/range-`for` scope bodies with state-persisted scope/branch/loop slots, and cancels/reaps children when the parent is canceled while suspended |
| `for i in start..end` / `..=end` | ✅ partial | Numeric i32/i64 range iteration lowered to an index loop; await/break/continue in the body persist correctly |
| `for value in Vec<T>` | ✅ partial | `std.collections::Vec<T>` index iteration for owned/shared values, including await in the body |
| `for value in Iterator` | ✅ partial | Any `collections::Iterator` implementor is lowered to `next()`/`Option` matching with iterator state persisted across awaits |
| `AsyncIterator` / `for value in stream` | ✅ partial | `async fn next` plus waker-driven `poll_next`; async `for` awaits steps with Item/Done matching, `break`/`continue` and state persistence; requires an async function |
| `stream_next` / basic stream combinators | ✅ partial | Waker/Context polling, `FilterStep`, map/filter/take async and `stream_poll_*` forms; step functions only, no `StreamExt` wrapper chain |
| `JoinHandle` / task handle | ✅ with patch | `JoinHandle<T>` + generic `join_task` / `abort_task` + `is_finished` |
| Cross-module generic async | ✅ with patch | `async_call_target` resolves imported monomorphized symbols |
| `yield_now` | ✅ | Language builtin |
| `Timer` / `sleep_ms` / `sleep_ns` | ✅ waker-driven timer queue | Monotonic min-heap deadlines, timer-thread task wake, park/wake stats |
| `mpsc_recv` / `mpsc_recv_timeout` | ✅ waker-driven channel waits | Nonblocking wake-pipe reactor; timeout adds a runtime deadline |
| `join_timeout_i32` | ✅ waker-driven task timeout | Timer schedules target cancellation, joins, reports timeout; i32 result only |
| `Interval` / `interval` / `interval_at` | ✅ repeatable | Absolute monotonic schedule, immediate or delayed first tick, burst on missed ticks, reset and counters |
| `interval_i32` | ⚠️ bounded stream | Producer task + mpsc; fixed tick count |
| `timeout_into<T>(h, ms, &mut out)` | ✅ waker-driven task timeout | Timer schedules cancellation, joins, copies completed result; aborts on expiry |
| `timeout!(async_call, ms, &mut out)` | ✅ parser expansion | Spawns a direct async call and applies generic task timeout; any Copy result |
| `timeout(future)` over arbitrary Future objects | ⚠️ partial | Task-backed futures and async blocks have timed waits; user-defined futures use `timeout_any_future` with an output slot; no generic timeout wrapper preserving the future type |
| `join2` / `join3` | ✅ fixed arity | Join two / three handles after tasks are spawned |
| `select2_recv_i32` / `select2_join_i32` | ✅ fixed arity | Poll two receivers / task-done flags |
| `select3_join_i32` | ✅ fixed arity | Poll three task-done flags and abort the losers |
| `JoinSetI32` | ✅ variadic by collection | Runtime list of i32 task handles; `join_sum` / `select_first` accept any count |
| `JoinSet<T>` | ✅ generic by collection | Runtime task list + codegen result copy; arbitrary-count `join_next_into` / `select_first_into` / `select_index_into` for Copy, non-Copy and custom-`Drop` payloads |
| `try_join2_i32` | ✅ fixed arity | Non-blocking result read; returns handles when pending |
| `join!` / `select!` literal syntax | ✅ parser expansion | `join!` returns an array; `select!` returns first i32 result or writes Copy/non-Copy results via an out slot; i32 and generic branch-body forms run the winner body |
| `future_task` / `select!` over user futures | ✅ partial | Compiler intrinsic lowers a user future to a spawned concrete async block; arbitrary-Future branch select works through the out slot, including custom-`Drop` payloads |
| Task-local storage | ✅ partial | Per-task `i32`/`String` slots with thread-local fallback and scoped `enter`; explicit `restore` required in async lexical scopes, no generic `TaskLocal<T>`/macro |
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
| TCP listener / stream | ⚠️ partial | Nonblocking sockets + reactor-driven accept/connect, line/byte read/write and timeouts; `SHUT_WR` half-close; no scatter/gather or TLS |
| UDP datagram | ⚠️ partial | Nonblocking line and `ByteBuf` send/recv with reactor-driven normal/timeout waits; no datagram half-close model |
| Unix-domain sockets | ⚠️ partial | Nonblocking listener/stream + reactor-driven line/byte/accept/connect waits and timeouts; `SHUT_WR` half-close |
| Filesystem | ⚠️ partial | Open + line/raw `ByteBuf` read/write/close via reactor-ready fds; line APIs use 4 KiB buffers |
| Process spawn / stdio | ⚠️ partial | fork/exec + pipes or PTY, nonblocking line/raw byte stdio via reactor waits, waitpid + timeout/signal status, per-child/process-group signals, PTY resize/query + cancel/kill; no terminal job control or pidfd reactor |
| `spawn_blocking` / blocking pool | ✅ partial | Capacity-controlled dedicated pool (`blocking_threads(n)`, `SAQ_BLOCKING_WORKERS`, default 4, max 64); wrapper task parks on `Pending` and the pool wakes it, so no executor worker is blocked; pool size is fixed after start, no shrinking/shutdown API |
| `tracing` / instrumentation | ❌ blocked | No macro system or subscriber layer |
| `Sync` auto-trait | ✅ reference-aware | Structural field/generic check; `&T`/`&mut T` recurse into `T`; raw/fn pointers are non-`Sync` |
| `Send` reference rules | ✅ reference-aware | `&T: Send` when `T: Sync`; `&mut T: Send` when `T: Send` |
| Stable cross-module async ABI | ✅ partially | Opaque handle protocol exists; library-level handles now work |

## Evidence

### Task handles work

`libs/saqima-network/src/network.sqi` has 220 passing tests, including:

```text
test network::join2_works ... ok
test network::join3_works ... ok
test network::join_bang_variadic ... ok
test network::select_bang_variadic ... ok
test network::select_bang_generic_struct ... ok
test network::select_bang_generic_i32_out ... ok
test network::select_branch_body_runs_winner ... ok
test network::select_branch_body_can_await ... ok
test network::select_branch_generic_binds_winner ... ok
test network::select_branch_generic_can_await ... ok
test network::select_branch_noncopy_string ... ok
test network::select_branch_user_future ... ok
test network::select_branch_custom_drop_payload ... ok
test network::select_branch_user_future_custom_drop ... ok
test network::select3_join_i32_picks_first ... ok
test network::join_set_i32_variadic ... ok
test network::select_set_i32_variadic ... ok
test network::join_set_i32_empty ... ok
test network::join_set_generic_variadic ... ok
test network::select_set_generic_variadic ... ok
test network::join_set_generic_empty ... ok
test network::join_handle_method_works ... ok
test network::join_task_works ... ok
test network::future_handle_joins ... ok
test network::future_handle_timeout_expires ... ok
test network::user_future_polls_until_ready ... ok
test network::user_future_inside_async_block ... ok
test network::user_future_timeout_completes ... ok
test network::user_future_timeout_expires ... ok
test network::waker_future_external_wake ... ok
test network::pinned_future_manual_poll ... ok
test network::timeout_any_future_parks_worker ... ok
test network::async_block_spawns_and_runs ... ok
test network::async_block_timeout_cancels ... ok
test network::async_block_timeout_completes ... ok
test network::async_block_captures_copy_value ... ok
test network::async_block_captures_string ... ok
test network::async_block_mutates_captured_local ... ok
test network::async_block_nested_capture ... ok
test network::async_block_value_future_timeout ... ok
test network::async_block_awaits_inline ... ok
test network::async_block_returns_after_await ... ok
test network::async_block_returns_value ... ok
test network::async_fn_returns_inside_control_flow ... ok
test network::async_iterator_for_loop ... ok
test network::async_iterator_break_continue ... ok
test network::async_iterator_manual_next ... ok
test network::async_iterator_inside_async_block ... ok
test network::stream_poll_next_waker_drives ... ok
test network::stream_map_filter_take_combinators ... ok
test network::stream_poll_combinators_context ... ok
test network::range_for_sums_exclusive_and_inclusive ... ok
test network::range_for_awaits_preserve_state ... ok
test network::range_for_break_continue ... ok
test network::range_for_i64 ... ok
test network::range_for_captures_iteration_value ... ok
test network::scope_cancels_child_inside_range_for ... ok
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
test network::process_pty_line_roundtrip ... ok
test network::process_pty_argv_output ... ok
test network::process_signal_translates_to_status ... ok
test network::process_wait_timeout_expires ... ok
test network::process_pty_window_size ... ok
test network::process_group_signal_reaches_descendants ... ok
test network::process_pty_size_rejects_non_pty ... ok
test network::string_helpers_work ... ok
test network::sync_bound_accepts_i32 ... ok
test network::sync_bound_accepts_references ... ok
test network::scope_joins_spawned_tasks ... ok
test network::scope_await_joins_spawned_tasks ... ok
test network::scope_await_if_match_for ... ok
test network::scope_cancels_child_on_parent_cancel ... ok
test network::scope_cancels_child_inside_if ... ok
test network::scope_cancel_during_teardown_single_worker ... ok
test network::scope_cancels_child_inside_for ... ok
test network::scope_cancels_child_while_parent_suspended ... ok
test network::sleep_uses_timer_queue ... ok
test network::timer_queue_expires_and_cancels ... ok
test network::timer_wait_parks_spawned_task ... ok
test network::interval_ticks_on_schedule ... ok
test network::interval_at_delays_first_tick ... ok
test network::interval_reset_is_immediate ... ok
test network::sleep_wakes_parked_task_from_timer_thread ... ok
test network::cancel_wakes_parked_timer_task ... ok
test network::tcp_timeout_wakes_from_reactor ... ok
test network::tcp_timeout_reactor_deadline_wakes ... ok
test network::mpsc_timeout_wakes_from_reactor ... ok
test network::tcp_normal_read_wakes_from_reactor ... ok
test network::udp_normal_read_wakes_from_reactor ... ok
test network::unix_normal_read_wakes_from_reactor ... ok
test network::mpsc_normal_recv_wakes_from_reactor ... ok
test network::process_normal_stdout_wakes_from_reactor ... ok
test network::process_normal_stderr_wakes_from_reactor ... ok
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
test network::runtime_builder_configures_workers ... ok
test network::runtime_builder_rejects_invalid_workers ... ok
test network::block_on_joins_task ... ok
test network::runtime_block_on_joins_task ... ok
test network::block_on_user_future ... ok
test network::block_on_future_function ... ok
test network::runtime_block_on_user_future ... ok
test network::block_on_direct_async_call ... ok
test network::spawn_blocking_runs_closure ... ok
test network::spawn_blocking_uses_os_thread ... ok
test network::blocking_pool_configures_workers ... ok
test network::spawn_blocking_does_not_block_single_worker ... ok
test network::task_local_i32_isolated ... ok
test network::task_local_scope_restores ... ok
test network::task_local_string_value ... ok
test result: ok. 220 passed; 0 failed; 0 cached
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
executor. TCP/UDP/Unix normal and timeout line/byte/accept/connect waits and
mpsc receives park on a poll(2) reactor for fd/channel readiness, with an optional
timer deadline; the event or timer thread wakes the task. `Timer::wait`, park/wake
counters and cancellation cleanup are implemented. `interval`/`interval_at`
provide a repeatable absolute-schedule stream with burst behavior for missed
ticks. There is still no general `timeout(future)` over arbitrary existing
futures. File and child stdio line/byte
waits use the same reactor (regular files are immediately ready; child pipes
park until readiness), while several non-I/O combinator/waiter loops still poll
cooperatively. The reactor is `poll(2)`-based, not epoll/kqueue/IOCP.

### 4. Async I/O surface

The runtime has line- and byte-oriented TCP, UDP, Unix-domain socket, filesystem
and child-process stdio layers. `ByteBuf` provides runtime-backed binary
payloads; TCP and Unix streams expose raw byte reads, writes and `SHUT_WR`
half-close, UDP exposes binary datagrams, and file/child stdio expose raw byte
reads and writes. TCP, UDP and Unix sockets have cooperative timeouts.
Per-child PTY attachment, PTY window-size control and per-child/process-group
signal delivery are supported; terminal job control (`tcsetpgrp`/foreground
groups) and pidfd-based exit waiting are still missing.

### 5. Combinators and safety

A poll-based `Future` trait is supported: implementors provide
`fn poll(&mut self, cx: &mut Context) -> Poll<Output>`, and `await` creates a
`Context` with a task waker, moves the future into `pin_future` and parks the
task while `Pending`; a waker call or timeout deadline resumes it, with the
pinned future/context/result state persisted across suspensions. `Pin<T>` has no
safe accessor to move the value out; the compiler borrows it in place through the
internal `pin_as_mut` builtin for polling. `timeout_any_future` uses both the
waker and timer registration and polls its own stable future local.
`SpawnedFuture<T>` is a task-backed wrapper over `spawn(call)`, and
`async { ... }` blocks are lowered to private synthetic async functions with
by-value captures and a tail-expression result type. Only fixed
`select2_*`/`join2`/`try_join2_i32`; reference-aware `Send`/`Sync` checking and
lexical
`scope { ... }` task scopes exist with await persistence in `if`/`match`/
array-`for` branches and mid-suspension cancellation. Branch-body `select!`
supports i32 handles and Unit bodies, plus generic handles with `|value|`
binding via a trailing `&mut out` slot (including `await`). Copy, non-Copy and
custom-`Drop` payloads (for example `String` and structs with `impl Drop`) work;
assigning to a moved out slot reinitializes it. `future_task(future)` lowers a
user-defined `Future` to a spawned concrete async block for arbitrary-Future
branch select. Task result transfer clears the result ownership flag, and task
destroy releases state eagerly while waker control-block references may remain,
so the output and residual future state each drop once. `async { ... }`
blocks capture outer locals by value; their result type is inferred from value
`return`s and the tail expression, including returns from nested
`if`/`match`/loop control flow and after `await`. Reference capture modes, async
blocks inside generic functions and `Unpin`/self-referential unsafe pin APIs
remain blocked, as do closures.
Numeric range `for` loops (`a..b`, `a..=b`), `std.collections::Vec<T>` loops
and arbitrary `collections::Iterator` implementors are supported, including
`await`, `break` and `continue`; `Iterator` loops call `next()` and match the
resulting `Option` with iterator state persisted in task state. `AsyncIterator`
adds streaming iteration: `async fn next` returns `AsyncNext::Item`/`Done`,
waker-driven `poll_next` returns `PollNext::Item`/`Pending`/`Done`, and async
`for` loops await each step with the stream and loop state persisted; manual
`.next().await` works too. `stream_next` polls with the task waker and parks on
`Pending`; map/filter/take step combinators are available in async and
`stream_poll_*` forms. Async-iterator `for` requires an async function. `spawn`
supports direct function/method/imported/generic async calls and async blocks.

## Roadmap

| Phase | Deliverable | Status |
|---|---|---|
| P0 | Runtime facade/builder/block_on, yield/sleep_ticks, concrete spawn patterns, tests, docs | done: `Runtime::new`, `RuntimeBuilder`, task/future/async-call `block_on`, executor counters/shutdown |
| P1 | Surface `Task<T>`, `JoinHandle<T>`, generic join/abort, cross-module generic async | done |
| P2 | Runtime-backed i32 mpsc/mutex/rwlock/semaphore/broadcast/watch; generic channels/sync | partial: i32 primitives + split oneshot + Copy mpsc<T>/broadcast<T>/watch<T>/Mutex<T>/RwLock<T> |
| P3 | Timer queue + reactor + async TCP/UDP/Unix/fs/process | partial: waker-driven timer queue, task timeouts and poll(2) reactor for normal/timeout network, mpsc, file and child stdio waits, repeatable `Interval` plus bounded `interval_i32`, line/byte TCP/UDP/Unix/fs/process, TCP/Unix half-close, PTY resize and per-child/group signals; terminal job control and pidfd waiting blocked |
| P4 | `Future`/variadic `select!`/`join!`, `Sync`, structured concurrency | partial: waker/`Context`-aware user `Future`/`Poll` with `Pin`-backed await lowering and `timeout_any_future`, task-backed `SpawnedFuture<T>`, async blocks with by-value captures and inferred value returns, numeric range/Vec/`Iterator` and streaming `AsyncIterator` loops with await, literal `join!`/`select!`/`timeout!`, i32 and generic Copy/non-Copy/custom-`Drop` branch-body select with `|value|` binding, user futures via `future_task`, generic `JoinSet<T>`, direct generic/method `spawn`, capacity-controlled `spawn_blocking` pool, task-local i32/String slots, reference-aware `Send`/`Sync`, scope await persistence in `if`/`match`/array/range/Vec/Iterator-`for` and mid-suspension cancel; `Unpin`/self-referential unsafe pin APIs, reference-capture async blocks and full StreamExt wrapper chains blocked |

## Bottom line

P0, P1, runtime builder/task-future `block_on`, split/oneshot channels, Copy-payload `mpsc<T>`/`broadcast<T>`/
`watch<T>`/`Mutex<T>`/`RwLock<T>`, i32 mpsc/mutex/rwlock/semaphore/broadcast/
watch, fixed select/join (two and three tasks), dynamic `JoinSetI32` and generic
`JoinSet<T>` arbitrary-count collections, generic task timeouts, bounded
interval and a cooperative timer queue, line- and byte-oriented
TCP/UDP/Unix, filesystem and child-process I/O with network timeouts and
TCP/Unix half-close, piped child
processes, non-Copy mpsc/broadcast/watch/mutex/rwlock, a
general i64 `Semaphore` with sync-drop guard RAII, reference-aware `Sync`
checking, literal `join!`/`select!`/`timeout!` parser expansions, async blocks
with by-value captures, inferred value returns and nested early `return`,
waker/`Context`-aware user futures with `Pin`-backed await lowering and generic
future timeouts, numeric range, `Vec<T>` and `collections::Iterator` `for`
loops, i32 and generic Copy/non-Copy branch-body `select!` with `|value|`
binding, arbitrary user futures via `future_task`, direct generic/method `spawn`
and structured `scope { ... }` scopes are implemented, tested and documented,
including non-Copy and user-future `select!` via an out slot.
A feature-complete Tokio port is still not possible in Saqima v0.1 alone:
waker-driven non-I/O combinator/waiter loops, timeout over arbitrary existing
futures, `Unpin`/self-referential unsafe pin APIs, reference capture modes in
async blocks, waker-driven stream combinators and terminal job control require
P2–P4 compiler/runtime work.
