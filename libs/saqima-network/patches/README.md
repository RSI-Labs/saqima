# Compiler/runtime patches for saqima-network

These patches are the enabling work for the library. They are **applied in this
working tree**; the patches are snapshots for reproducing the changes on a clean
checkout.

## `0001-task-handles.patch`

- Makes `Task<T>` a nameable surface type.
- Recurses through `Task<T>` in typeck inference/substitution and codegen
  monomorphization.
- Uses `async_call_target` at async call sites so imported monomorphized
  async functions are resolved to their defining module/name.
- Fixes the old `%bb0` undefined-label failure and the `_create` symbol
  mismatch for cross-module generic async.
- Handles both free functions and `Type::method` async calls.

## `0002-runtime-sync.patch`

- Adds runtime i32 synchronization primitives to `runtime/tasks.c`:
  - unbounded `mpsc_i32` queue (pthread mutex + linked list);
  - `mutex_i32` (pthread mutex + payload);
  - `rwlock_i32` (pthread rwlock + payload);
  - `semaphore_i32` (counting semaphore);
  - `broadcast_i32` (retained messages + per-subscriber cursors);
  - `watch_i32` (latest value + per-receiver version);
  - split `oneshot_i32` (single sender/receiver slot);
  - generic `mpsc<T>` byte queue (size supplied per send);
  - generic `broadcast<T>` (retained byte messages + per-subscriber cursors);
  - generic `watch<T>` (latest byte value + per-receiver version);
  - generic `Mutex<T>` (pthread mutex + byte payload);
  - generic `RwLock<T>` (pthread rwlock + byte payload).
- All handles are opaque `u64` tokens, keeping the Saqima wrappers `Send`.
- Wires typeck builtins and LLVM codegen for the `mpsc_i32_*`, `mutex_i32_*`,
  `rwlock_i32_*`, `semaphore_i32_*`, `bcast_i32_*`, `watch_i32_*`,
  `oneshot_i32_*`, generic `mpsc_*`, `bcast_generic_*`, `watch_generic_*`,
  `mutex_generic_*` and `rwlock_generic_*` families.
- Teaches `check_bounds` that `Send` is an auto trait: `T: Send` accepts
  primitive/concrete types for which `is_send` is true.
- Also carries the typeck dispatch/helper hunks shared by the task and
  channel/sync builtins; those hunks could not be split cleanly, so
  `0003-task-timeout.patch` only adds the remaining task runtime/LLVM code.

Opaque `u64` handles are deliberate: raw pointers are not `Send`, so pointer
handles could not move into spawned tasks now that `spawn` enforces `Send`.

## `0003-task-timeout.patch`

- Adds `saq_task_is_done` and `saq_task_try_result_i32` to the C runtime.
- Adds LLVM lowering for the `task_is_done`, `task_try_result_i32` and
  `task_abort` builtins.
- Enables `JoinHandle::is_finished`, `join_timeout_i32`, `try_join2_i32` and
  shared-borrow `abort_ref`.

## `0004-tcp.patch`

- Adds nonblocking TCP listener/stream handles to `runtime/tasks.c`:
  - `tcp_listener_new` / `try_accept` / `port` / `free`;
  - `tcp_connect_start` / `tcp_connect_status`;
  - `tcp_stream_try_read_line` / `line` / `write_line` / `flush` / `free`;
  - 4 KiB line buffers with `\n` framing and partial-write retry.
- Adds `saq_str_len` and `saq_str_eq` for line-oriented protocols/tests.
- Wires typeck signatures and LLVM declarations/lowering for the TCP and string
  builtins.
- The cooperative `TcpListener` / `TcpStream` wrappers live in
  `libs/saqima-network/src/network.sqi`.

## `0005-udp.patch`

- Adds nonblocking UDP datagram handles to `runtime/tasks.c`:
  - `udp_socket_new` / `port` / `try_recv` / `line` / `peer_host` / `peer_port`;
  - `udp_socket_send_to` / `flush` / `free`;
  - 4 KiB datagram/line buffers and pending-datagram retry.
- Wires typeck signatures and LLVM declarations/lowering for the UDP builtins.
- The cooperative `UdpSocket` / `UdpPacket` wrappers live in
  `libs/saqima-network/src/network.sqi`.

## `0006-fs.patch`

- Adds line-oriented file handles to `runtime/tasks.c`:
  - `file_open` / `file_try_read_line` / `file_line`;
  - `file_write_line` / `file_flush` / `file_free`;
  - `fs_remove` / `fs_exists`;
  - 4 KiB line/write buffers and partial-read/write progress.
- Wires typeck signatures and LLVM declarations/lowering for the file and
  filesystem builtins.
- The cooperative `File` / `FileLine` wrappers live in
  `libs/saqima-network/src/network.sqi`.

## `0007-timeout.patch`

- Adds the generic `task_result_into` builtin:
  - typeck accepts `Task<T>`/`&Task<T>` plus `&mut T`;
  - LLVM lowering calls `saq_task_join`/`saq_task_result_fn` and stores the
    concrete result type into the destination.
- Enables `JoinHandle::try_result_into` and the library-level
  `timeout_into<T>(h, ms, &mut out)` task timeout.

## `0008-joinset.patch`

- Adds `task_handle_u64` so a generic `Task<T>` can be stored as an opaque
  handle.
- Adds the runtime `JoinSetI32` primitives:
  - `joinset_i32_new` / `push` / `len` / `free`;
  - `joinset_i32_try_sum_into` / `try_select_into`.
- Wires typeck and LLVM lowering for the new builtins.
- The `JoinSetI32` / `join_set_i32()` library wrapper provides arbitrary-count
  variadic-by-collection join/select.

## `0009-joinset-generic.patch`

- Adds `task_handle_result_into` and `task_handle_destroy` builtins so a raw
  `u64` task handle can be decoded, read into `&mut T`, and destroyed.
- Adds the generic `JoinSet` runtime:
  - `joinset_generic_new` / `push` / `len` / `free`;
  - `joinset_generic_take_done` / `select_done`.
- Wires typeck and LLVM lowering for the generic task-set builtins.
- The `JoinSet<T>` library wrapper supports arbitrary-count Copy-payload
  `join_next_into` / `select_first_into`.

## `0010-unix.patch`

- Adds AF_UNIX line-oriented socket primitives to `runtime/tasks.c`:
  - `unix_listener_new` / `try_accept` / `free`;
  - `unix_connect_start` / `connect_status`;
  - `unix_stream_try_read_line` / `line` / `write_line` / `flush` / `free`;
  - reuses the nonblocking 4 KiB line-buffer machinery from TCP.
- Wires typeck signatures and LLVM declarations/lowering for the Unix builtins.
- The cooperative `UnixListener` / `UnixStream` wrappers live in
  `libs/saqima-network/src/network.sqi`.

## `0011-process.patch`

- Adds piped child-process primitives to `runtime/tasks.c`:
  - `process_spawn` with fork/exec and whitespace-separated argv;
  - nonblocking `stdin`/`stdout` line buffers;
  - `process_pid` / `try_read_line` / `line` / `write_line` / `flush`;
  - `process_close_stdin` / `try_wait_into` / `free`.
- Wires typeck signatures and LLVM declarations/lowering for the process
  builtins.
- The `Child` / `spawn_process` wrappers live in
  `libs/saqima-network/src/network.sqi`.

## `0012-owned-mpsc.patch`

- Adds `drop_glue_for<T>(&T)` codegen: synthesizes a per-concrete-type drop
  callback from the existing drop plan and returns it as an opaque `u64`.
- Adds `mpsc_send_owned` builtin and extends `saq_mpsc_send` with a per-message
  drop callback.
- Runtime queue nodes now carry a drop function pointer and invoke it when the
  queue is freed or a send is rejected.
- The `OwnedMpsc<T>` / `owned_mpsc(&sample)` wrapper provides non-Copy mpsc with
  `recv_into(&mut T)`.

## `0013-owned-bcast-watch.patch`

- Adds `clone_glue_for<T>(&T)` codegen using the library `Clone` trait's
  `clone_into(&mut Self)` method.
- Extends generic broadcast/watch runtime storage with per-message/value clone
  and drop callbacks.
- Adds owned broadcast/watch send/new builtins and callback-aware receive.
- The `OwnedBroadcast<T>` / `OwnedWatch<T>` wrappers provide non-Copy
  broadcast/watch with `recv_into(&mut T)`.

## `0014-owned-sync.patch`

- Extends generic mutex/rwlock runtime storage with clone/drop callbacks.
- Adds owned constructor/set builtins:
  - `mutex_generic_new_owned` / `mutex_generic_set_owned`;
  - `rwlock_generic_new_owned` / `rwlock_generic_set_owned`.
- `get_into` now clones the stored value when a clone callback is present;
  `set`/`free` drop the previous/stored value.
- The `OwnedMutex<T>` / `OwnedRwLock<T>` wrappers provide non-Copy sync
  primitives with clone/drop ownership.

## `0015-semaphore.patch`

- Adds a runtime-backed general `Semaphore` with `i64` permits:
  - `semaphore_new` / `try_acquire` / `release` / `available` / `free`.
- Wires typeck signatures and LLVM declarations/lowering.
- The `Semaphore` / `SemaphorePermit` wrappers live in
  `libs/saqima-network/src/network.sqi`; permits use explicit `release()`.

## `0016-sync-drop.patch`

- Adds synchronous local-guard drop glue in LLVM codegen:
  - tracks initialized/moved locals for sync functions;
  - emits the existing drop plan at function exit and before `return`;
  - skips uninitialized and moved locals.
- Enables `SemaphorePermit` to release automatically when a synchronous local
  guard goes out of scope.
- This patch is incremental against the current `HEAD`; earlier patch files are
  historical snapshots.

## `0017-sync-trait.patch`

- Adds compiler-provided `Sync` auto-trait checking:
  - structural field/generic recursion mirroring `Send`;
  - `T: Sync` generic bounds via `check_bounds`;
  - conservative treatment of references/raw pointers as non-`Sync`.
- Enables `require_sync<T: Sync>` and cross-module Sync bound diagnostics.
- This patch is incremental against the current `HEAD`.

## `0018-sync-refs.patch`

- Refines `Sync` auto-trait rules for references:
  - `&T` / `&mut T` are `Sync` exactly when `T` is `Sync`;
  - raw pointers and function pointers remain non-`Sync`.
- Adds valid shared/mutable reference coverage and a `&dyn Marker` rejection
  test.
- This patch is incremental against `0017`.

## `0019-timeout-macro.patch`

- Adds parser-level `timeout!(async_call, ms, &mut out)` expansion:
  - spawns the direct async call;
  - wraps it in `JoinHandle`;
  - calls `timeout_into`.
- Works for any Copy task result type, but not for an already-created
  arbitrary `Future` object.
- This patch is incremental against the current `HEAD`.

## `0020-select-generic.patch`

- Extends literal `select!` with an optional final `&mut out` slot:
  - expands to generic `JoinSet<T>` + `join_set_push` +
    `join_set_select_first`;
  - supports any Copy task result type.
- The existing `select!(...)` form without an out slot remains i32-only.
- This patch is incremental against `0019`.

## `0021-generic-spawn.patch`

- Extends `spawn` validation to resolve async status from the typed call:
  - direct functions, imported/generic functions, and methods;
  - avoids the old path-only async check.
- Applies Rust-style `Send` reference rules:
  - `&T: Send` when `T: Sync`;
  - `&mut T: Send` when `T: Send`.
- Enables spawning async methods and imported generic async functions.
- This patch is incremental against the current `HEAD`.

## `0022-structured-scope.patch`

- Adds regression coverage for structured `scope { ... }` semantics:
  - codegen tests for parent-cancellation propagation and task drop glue;
  - cross-module driver tests for scope auto-join and cancellation.
- The runtime/codegen implementation and these tests are already present in the
  current `HEAD`; this patch is a historical snapshot of the step that added the
  regression coverage. Applying it to the current `HEAD` is not required.

## Apply

```text
# git apply libs/saqima-network/patches/0001-task-handles.patch
# git apply libs/saqima-network/patches/0002-runtime-sync.patch
# git apply libs/saqima-network/patches/0003-task-timeout.patch
# git apply libs/saqima-network/patches/0004-tcp.patch
# git apply libs/saqima-network/patches/0005-udp.patch
# git apply libs/saqima-network/patches/0006-fs.patch
# git apply libs/saqima-network/patches/0007-timeout.patch
# git apply libs/saqima-network/patches/0008-joinset.patch
# git apply libs/saqima-network/patches/0009-joinset-generic.patch
# git apply libs/saqima-network/patches/0010-unix.patch
# git apply libs/saqima-network/patches/0011-process.patch
# git apply libs/saqima-network/patches/0012-owned-mpsc.patch
# git apply libs/saqima-network/patches/0013-owned-bcast-watch.patch
# git apply libs/saqima-network/patches/0014-owned-sync.patch
# git apply libs/saqima-network/patches/0015-semaphore.patch
# 0016-0022 are historical incremental snapshots. Apply them only to the
# matching older base commit; the current HEAD already contains all of them.
# git apply libs/saqima-network/patches/0016-sync-drop.patch
# git apply libs/saqima-network/patches/0017-sync-trait.patch
# git apply libs/saqima-network/patches/0018-sync-refs.patch
# git apply libs/saqima-network/patches/0019-timeout-macro.patch
# git apply libs/saqima-network/patches/0020-select-generic.patch
# git apply libs/saqima-network/patches/0021-generic-spawn.patch
# git apply libs/saqima-network/patches/0022-structured-scope.patch
cargo build -p saqima-cli --release
```

The working tree also contains the `saqima-network` tests and the driver
regression tests. The patch files are historical snapshots of the enabling
compiler/runtime work. Later compiler changes, including the parser-level
`join!` / `select!` / `timeout!` expansions, structured `scope` cancellation,
scope-body `await` lowering and mid-suspension cancellation, are already present
in the current `HEAD`; if a snapshot no longer applies, treat the current source
as authoritative. No additional incremental patch is needed for the scope-await,
scope-body `if`/`match`/`for` lowering, byte-oriented socket/file/process I/O or
the runtime timer queue, waker-driven task parking, poll(2) reactor, task-backed
Future wrapper, waker/`Context`-aware user `Future` await lowering with `Pin`
and generic future timeout, async-block lowering with captures, inferred value
returns and nested early `return`, non-Copy/custom-`Drop` branch select with
`future_task` lowering, moved-local reinitialization and eager task-state
destruction, runtime builder/block_on for tasks, futures and async calls,
static method calls, capacity-controlled `spawn_blocking` pool, i32/String
task-local storage,
numeric range and streaming `AsyncIterator` `for` lowering, waker-driven
`poll_next` and basic stream combinators, repeatable `Interval` ticks, async
`Vec<T>`/`collections::Iterator` iteration or child
PTY/signal/resize/process-group support; the current runtime helpers, FFI
declarations, implementation and regression tests are in the working tree/`HEAD`.

## Verified

```text
test network::join_handle_method_works ... ok
test network::join_task_works ... ok
test network::future_handle_joins ... ok
test network::future_handle_timeout_expires ... ok
test network::user_future_polls_until_ready ... ok
test network::user_future_inside_async_block ... ok
test network::user_future_timeout_completes ... ok
test network::user_future_timeout_expires ... ok
test network::pinned_future_manual_poll ... ok
test network::waker_future_external_wake ... ok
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
test network::mpsc_i32_concurrent ... ok
test network::mpsc_i32_timeout ... ok
test network::mpsc_generic_i32 ... ok
test network::mpsc_generic_struct ... ok
test network::oneshot_i32_split ... ok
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
test network::watch_generic_struct ... ok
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
test network::owned_mpsc_drop_on_free ... ok
test network::owned_mpsc_recv_noncopy ... ok
test network::owned_mpsc_closed_send_drops ... ok
test network::owned_broadcast_clone_drop ... ok
test network::owned_broadcast_two_receivers ... ok
test network::owned_watch_clone_drop ... ok
test network::owned_mutex_set_drop ... ok
test network::owned_mutex_get_into_sync ... ok
test network::owned_rwlock_set_drop ... ok
test network::task_result_into_works ... ok
test network::timeout_completes ... ok
test network::timeout_expires ... ok
test network::timeout_into_struct ... ok
test network::timeout_bang_completes ... ok
test network::timeout_bang_expires ... ok
test network::timeout_bang_struct ... ok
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
test network::select2_recv_i32_picks_ready ... ok
test network::select2_join_i32_picks_first ... ok
test network::join3_works ... ok
test network::join_bang_variadic ... ok
test network::select3_join_i32_picks_first ... ok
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
test network::join_set_i32_variadic ... ok
test network::select_set_i32_variadic ... ok
test network::join_set_i32_empty ... ok
test network::join_set_generic_variadic ... ok
test network::select_set_generic_variadic ... ok
test network::join_set_generic_empty ... ok
test network::try_join2_i32_becomes_ready ... ok
test network::oneshot_i32_works ... ok
test network::sleep_ms_waits ... ok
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
...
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

Cross-module driver tests:

```text
test project::tests::builds_and_runs_cross_module_generic_join_handle ... ok
test project::tests::builds_and_runs_cross_module_mpsc_i32 ... ok
test project::tests::builds_and_runs_cross_module_mutex_i32 ... ok
test project::tests::builds_and_runs_cross_module_rwlock_semaphore ... ok
test project::tests::builds_and_runs_network_library_integration ... ok
test project::tests::builds_and_runs_cross_module_udp ... ok
test project::tests::builds_and_runs_cross_module_fs ... ok
test project::tests::builds_and_runs_cross_module_timeout ... ok
test project::tests::builds_and_runs_cross_module_join3_select3 ... ok
test project::tests::builds_and_runs_cross_module_join_set ... ok
test project::tests::builds_and_runs_cross_module_join_set_generic ... ok
test project::tests::builds_and_runs_cross_module_unix ... ok
test project::tests::builds_and_runs_cross_module_process ... ok
test project::tests::builds_and_runs_cross_module_owned_mpsc ... ok
test project::tests::builds_and_runs_cross_module_owned_broadcast_watch ... ok
test project::tests::builds_and_runs_cross_module_owned_sync ... ok
test project::tests::builds_and_runs_cross_module_semaphore ... ok
test project::tests::builds_and_runs_cross_module_sync_bound ... ok
test project::tests::builds_and_runs_cross_module_sync_references ... ok
test project::tests::builds_and_runs_cross_module_timeout_macro ... ok
test project::tests::builds_and_runs_cross_module_select_generic ... ok
test project::tests::builds_and_runs_cross_module_generic_spawn ... ok
test project::tests::rejects_non_sync_bound ... ok
test project::tests::builds_and_runs_cross_module_variadic_macros ... ok
test project::tests::builds_and_runs_cross_module_scope_join ... ok
test project::tests::builds_and_runs_cross_module_scope_cancel ... ok
test project::tests::builds_and_runs_cross_module_scope_branches ... ok
test project::tests::builds_and_runs_cross_module_tcp_timeouts ... ok
test project::tests::builds_and_runs_cross_module_udp_unix_timeouts ... ok
test project::tests::builds_and_runs_cross_module_byte_io ... ok
test project::tests::builds_and_runs_cross_module_file_process_byte_io ... ok
test project::tests::builds_and_runs_cross_module_timer_queue ... ok
test project::tests::builds_and_runs_cross_module_waker_timer ... ok
test project::tests::builds_and_runs_cross_module_reactor_timeouts ... ok
test project::tests::builds_and_runs_cross_module_normal_reactor_waits ... ok
test project::tests::builds_and_runs_cross_module_process_reactor ... ok
test project::tests::builds_and_runs_cross_module_process_pty_signal ... ok
test project::tests::builds_and_runs_cross_module_pty_resize_group_signal ... ok
test project::tests::builds_and_runs_cross_module_select_branch_bodies ... ok
test project::tests::builds_and_runs_cross_module_generic_select_branch_binding ... ok
test project::tests::builds_and_runs_cross_module_noncopy_select ... ok
test project::tests::builds_and_runs_cross_module_select_custom_drop ... ok
test project::tests::builds_and_runs_cross_module_runtime_builder_block_on ... ok
test project::tests::builds_and_runs_cross_module_async_iterator ... ok
test project::tests::builds_and_runs_cross_module_block_on_future ... ok
test project::tests::builds_and_runs_cross_module_spawn_blocking_task_local ... ok
test project::tests::builds_and_runs_cross_module_stream_poll_combinators ... ok
test project::tests::builds_and_runs_cross_module_interval ... ok
test project::tests::builds_and_runs_cross_module_future_handle ... ok
test project::tests::builds_and_runs_cross_module_async_block_future ... ok
test project::tests::builds_and_runs_cross_module_user_future ... ok
test project::tests::builds_and_runs_cross_module_user_future_timeout ... ok
test project::tests::builds_and_runs_cross_module_waker_future ... ok
test project::tests::builds_and_runs_cross_module_pinned_future ... ok
test project::tests::builds_and_runs_cross_module_async_block_capture ... ok
test project::tests::builds_and_runs_cross_module_async_return ... ok
test project::tests::builds_and_runs_cross_module_range_for ... ok
test project::tests::builds_and_runs_cross_module_scope_await_cancel ... ok
```

The integration test now also runs a loopback TCP line round-trip through the
real library; the dedicated UDP driver test exercises cross-module bind,
`send_to`, `recv_from` and reply traffic; the UDP/Unix timeout driver test
covers timeout expiry, UDP send success, Unix connect/read/write timeouts and
recovery; the byte-I/O driver test covers reusable buffers, TCP/UDP/Unix byte
round-trips and TCP/Unix half-close; the file/process byte-I/O driver test
covers raw file bytes plus child stdin/stdout/stderr; the timer driver test
covers runtime timer creation, expiry, cancellation and `sleep_ms` integration;
the waker-timer driver test verifies a spawned task parks and is woken by the
timer thread; the reactor-timeout driver test verifies TCP and mpsc timeout waits park and are
woken by fd/channel events; the normal-reactor driver test verifies normal TCP
and mpsc receives use the same reactor path; the process-reactor driver test
verifies delayed child stdout/stderr waits park and wake through the reactor; the
branch-select driver test verifies the parser expansion runs the winning i32
task's branch body; the generic branch-select driver test verifies winner binding
through a generic Copy out slot; the future-handle driver test verifies task-backed
join/timeout across modules; the async-block driver tests verify block
lowering, spawn, Unit timeout, by-value captures/value results and early value
`return`; the user future driver test verifies a poll-based `Future` implementation awaited across
yield points; the range driver test verifies exclusive/inclusive loops, await
persistence and async block capture of the iteration value;
the FS driver test exercises cross-module open/write/read/remove; the
task-timeout driver test covers both completion and expiry.
