# saqima-network

An async runtime library for Saqima, modeled on Tokio's API shape.

**Status: v0.37 runtime subset, not a full Tokio port.** Saqima implements
`async fn`, `await`, `spawn`, `cancel`, `yield_now`, a work-stealing executor
and async drop in the language/runtime. This package adds a runtime facade,
task handles, channels, synchronization primitives, timers and fixed-arity
combinators.

## Quick start

Place `src/network.sqi` in your project (the module is named `network`), then:

```rust
module app.main;

import network;

async fn main() -> i32 {
    let rt = runtime();
    println_i32(rt.workers());

    let h = spawn_double_handle(21);
    let value = await join_task(h);
    println_i32(value); // 42
    0
}
```

Requires the compiler/runtime patches in [`patches/`](patches/) (applied in this
working tree). See [`GAP.md`](GAP.md) for the Tokio feature comparison.

## API

| API | Description |
|---|---|
| `runtime() -> Runtime` | Snapshot of the global executor |
| `Runtime::workers()` / `pending()` / `dropped()` | Executor counters |
| `Runtime::shutdown()` | Stop executor, cancel/join tasks, destroy states |
| `stats() -> Stats` | Read `workers`, `pending`, `dropped` at once |
| `byte_buf(capacity)` / `ByteBuf` | Reusable growable byte buffer for raw payloads |
| `byte_buf_from_string(s)` | Create a byte buffer containing a string's bytes |
| `ByteBuf::push` / `get` / `set` / `resize` / `reserve` / `clear` | Build, inspect and reuse buffer storage |
| `task_yield()` | Yield once to the executor |
| `now_ns()` / `sleep_ns(n)` / `sleep_ms(n)` | Wall-clock helper and waker-driven runtime timer sleep |
| `Timer` / `timer_after_ns(n)` / `timer_after_ms(ms)` | Handle to a monotonic deadline in the runtime timer queue |
| `Timer::wait()` / `is_ready()` / `remaining_ns()` / `free()` | Await a timer or poll/read/remove it |
| `timer_active_count()` / `timer_created_count()` / `timer_expired_count()` / `timer_next_ns()` | Timer queue statistics and next deadline |
| `timer_park_count()` / `timer_wake_count()` | Task park/wake counters for the timer path |
| `sleep_ticks(n)` | Yield `n` times |
| `JoinHandle<T>` | Task handle: `join()`, `abort()`, `is_finished()` |
| `spawn(async_call)` | Spawn any direct async function/method call; generic/imported calls supported |
| `scope { ... }` | Structured task scope: tracks spawns, joins on normal exit, cancels/reaps children when the enclosing task is canceled |
| `join_handle(task)` / `join_task(h)` / `abort_task(h)` | Task helpers |
| `join2(a, b) -> Pair<T>` | Join two tasks |
| `join3(a, b, c) -> Triple<T>` | Join three tasks |
| `join!(a, b, c, ...)` | Literal variadic join; returns `[T; N]` |
| `select!(a, b, c, ...)` | Literal variadic select over i32 task handles; returns first result |
| `select!(a, b, c, ..., &mut out)` | Generic Copy-result select; writes the first result into `out` |
| `select3_join_i32(a, b, c)` | First finished of three i32 tasks; abort the other two |
| `JoinSetI32` / `join_set_i32()` | Runtime-backed task set accepting any number of i32 handles |
| `JoinSetI32::join_sum()` / `select_first()` | Variadic-by-collection join/select over the set |
| `JoinSet<T>` / `join_set(sample)` | Generic Copy-payload task set |
| `JoinSet<T>::join_next_into(&mut out)` / `select_first_into(&mut out)` | Arbitrary-count generic join/select into caller slots |
| `join_timeout_i32(h, ms)` | Join an i32 task with timeout; -1 on timeout |
| `try_join2_i32(a, b) -> TryJoin2I32` | Non-blocking result read; returns handles if pending |
| `JoinHandle::try_result_into(&mut out)` | Copy a finished task result without consuming the handle |
| `timeout_into(h, ms, &mut out)` | General task timeout; aborts on expiry and returns `false` |
| `timeout!(async_call, ms, &mut out)` | Parser expansion: spawn any direct async call, then time it out generically |
| `require_sync<T: Sync>(v)` | Assert/check the compiler's `Sync` auto-trait bound |
| `oneshot(value)` / `recv(h)` | Pre-filled task-backed one-shot |
| `oneshot_i32()` | Split one-shot: `sender()` / `receiver()` |
| `channel_i32()` | Unbounded mpsc channel of `i32` |
| `mpsc<T>(sample)` | Generic Copy-payload mpsc; sample is the receive scratch slot |
| `MpscSender<T>::send(v)` | Send a generic payload |
| `mpsc_generic_recv(rx)` | Async generic receive |
| `owned_mpsc<T>(&sample)` / `OwnedMpsc<T>` | Owned-payload mpsc for non-Copy values with runtime drop glue |
| `OwnedMpscSender<T>::send(v)` | Send a move-only payload |
| `OwnedMpscReceiver<T>::recv_into(&mut out)` | Cooperative owned receive |
| `Clone` trait / `clone_into(&mut Self)` | Library clone contract for owned broadcast/watch |
| `OwnedBroadcast<T>` / `owned_broadcast(&sample)` | Clone + drop aware broadcast |
| `OwnedWatch<T>` / `owned_watch(&sample)` | Clone + drop aware watch |
| `OwnedBroadcastReceiver<T>::recv_into(&mut out)` / `OwnedWatchReceiver<T>::recv_into(&mut out)` | Clone into caller slots |
| `mpsc_recv(rx)` | Async i32 receive; -1 on close |
| `mpsc_recv_timeout(rx, ms)` | Async receive with timeout status 3 |
| `interval_i32(ms, ticks)` | Bounded interval-like receiver |
| `select2_recv_i32(a, b)` | First ready value from two mpsc receivers |
| `select2_join_i32(a, b)` | First finished task; abort the other |
| `mutex_i32(v)` / `MutexI32` | pthread mutex + cooperative async lock |
| `mutex<T>(initial)` / `Mutex<T>` | Generic Copy-payload mutex; cooperative `lock()` |
| `Mutex<T>::get()` / `set(v)` | Copy/replace while holding the lock |
| `rwlock_i32(v)` / `RwLockI32` | pthread rwlock + cooperative read/write |
| `rwlock<T>(initial)` / `RwLock<T>` | Generic Copy-payload rwlock; cooperative `read()` / `write()` |
| `RwLock<T>::get()` / `set(v)` | Copy/replace while holding the lock |
| `owned_mutex(&sample)` / `OwnedMutex<T>` | Clone + Drop aware mutex |
| `OwnedMutex<T>::lock()` / `unlock()` | Cooperative owned mutex acquire/release |
| `OwnedMutex<T>::get_into(&mut out)` / `set(v)` | Clone/replace owned payload |
| `owned_rwlock(&sample)` / `OwnedRwLock<T>` | Clone + Drop aware readers-writer lock |
| `OwnedRwLock<T>::read()` / `write()` / `unlock()` | Cooperative owned rwlock acquire/release |
| `OwnedRwLock<T>::get_into(&mut out)` / `set(v)` | Clone/replace owned payload |
| `semaphore_i32(n)` / `SemaphoreI32` | i32 counting semaphore |
| `semaphore(n: i64)` / `Semaphore` | General runtime-backed counting semaphore |
| `Semaphore::acquire()` / `try_acquire()` / `try_acquire_raw()` | Cooperative/polled permit acquisition |
| `SemaphorePermit::release()` | Explicit permit release |
| `Drop for SemaphorePermit` | Synchronous local-guard drop releases the permit automatically |
| `broadcast_i32()` | Multi-subscriber i32 broadcast channel |
| `broadcast<T>(sample)` | Generic Copy-payload broadcast; sample is the recv scratch slot |
| `BroadcastSender<T>::send(v)` | Send a generic broadcast payload |
| `broadcast_generic_recv(rx)` | Async generic broadcast receive |
| `watch_i32(v)` | Latest-value i32 watch channel |
| `watch<T>(initial)` | Generic Copy-payload watch channel |
| `WatchSender<T>::send(v)` | Publish a generic watch value |
| `watch_generic_recv(rx)` | Async generic watch receive |
| `tcp_listen(host, port)` / `TcpListener` | Nonblocking TCP listener; port 0 picks an ephemeral port |
| `TcpListener::accept()` / `try_accept()` | Cooperative / polled accept |
| `tcp_connect(host, port)` / `TcpStream` | Cooperative TCP connect |
| `tcp_connect_timeout(host, port, ms)` | Cooperative TCP connect with timeout; invalid stream on timeout/error |
| `TcpStream::read_line_timeout(ms)` | Cooperative line read; status 3 on timeout |
| `TcpStream::write_line_timeout(line, ms)` | Cooperative line write; 1 success, 0 timeout, -1 error |
| `TcpStream::read_line()` / `try_read_line()` | Cooperative / polled line read |
| `TcpStream::write_line(line)` / `try_write_line(line)` | Cooperative / polled line write |
| `TcpStream::read_bytes_into(&ByteBuf)` / `try_read_bytes(&ByteBuf)` | Raw byte read; async result is count, 0 EOF or -1 error |
| `TcpStream::write_bytes(&ByteBuf)` / `try_write_bytes(&ByteBuf)` | Raw byte write; async result is success/failure |
| `TcpStream::shutdown_write()` | TCP half-close (`SHUT_WR`) while keeping reads open |
| `tcp_accept(l)` / `tcp_read_line(s)` / `tcp_write_line(s, line)` | Free-function cross-module TCP helpers |
| `tcp_read_line_timeout` / `tcp_write_line_timeout` | Cross-module read/write timeout helpers |
| `tcp_read_bytes` / `tcp_write_bytes` / `tcp_shutdown_write` | Cross-module raw TCP byte helpers |
| `udp_bind(host, port)` / `UdpSocket` | Nonblocking UDP socket; port 0 picks an ephemeral port |
| `UdpSocket::recv_from()` / `try_recv_from()` | Cooperative / polled datagram receive |
| `UdpSocket::send_to(host, port, line)` / `try_send_to(...)` | Cooperative / polled datagram send |
| `UdpSocket::recv_from_timeout(ms)` | Cooperative datagram receive; status 3 on timeout |
| `UdpSocket::send_to_timeout(host, port, line, ms)` | Cooperative datagram send; 1 success, 0 timeout, -1 error |
| `udp_recv_from_timeout` / `udp_send_to_timeout` | Cross-module UDP timeout helpers |
| `UdpSocket::recv_from_bytes(&ByteBuf)` / `try_recv_from_bytes(&ByteBuf)` | Raw datagram receive; async result is length or -1 error |
| `UdpSocket::send_bytes_to(host, port, &ByteBuf)` / `try_send_bytes_to(...)` | Raw datagram send; async result is success/failure |
| `udp_recv_bytes` / `udp_send_bytes` | Cross-module raw UDP byte helpers |
| `UdpPacket` | Datagram payload, peer host/port, status |
| `open_file(path, mode)` / `File` | Line-oriented async file handle (`r`, `w`, `a`) |
| `File::read_line()` / `try_read_line()` | Cooperative / polled line read |
| `File::write_line(line)` / `try_write_line(line)` | Cooperative / polled line write |
| `File::read_bytes_into(&ByteBuf)` / `try_read_bytes(&ByteBuf)` | Raw file read; async result is count, 0 EOF or -1 error |
| `File::write_bytes(&ByteBuf)` / `try_write_bytes(&ByteBuf)` | Raw file write; async result is success/failure |
| `read_file_bytes` / `write_file_bytes` | Cross-module raw file byte helpers |
| `File::flush()` / `free()` | Flush buffered writes / close |
| `file_exists(path)` / `remove_file(path)` | Filesystem helpers |
| `unix_listen(path)` / `UnixListener` | Nonblocking Unix-domain listener |
| `UnixListener::accept()` / `try_accept()` | Cooperative / polled Unix accept |
| `unix_connect(path)` / `UnixStream` | Cooperative Unix-domain connect |
| `unix_connect_timeout(path, ms)` | Cooperative Unix connect with timeout; invalid stream on timeout/error |
| `UnixStream::read_line_timeout(ms)` | Cooperative Unix line read; status 3 on timeout |
| `UnixStream::write_line_timeout(line, ms)` | Cooperative Unix line write; 1 success, 0 timeout, -1 error |
| `UnixStream::read_line()` / `write_line(line)` | Line-oriented Unix stream I/O |
| `UnixStream::read_bytes_into(&ByteBuf)` / `write_bytes(&ByteBuf)` | Raw Unix byte I/O; read returns count, 0 EOF or -1 error |
| `UnixStream::shutdown_write()` | Unix half-close (`SHUT_WR`) while keeping reads open |
| `unix_read_line_timeout` / `unix_write_line_timeout` | Cross-module Unix read/write timeout helpers |
| `unix_read_bytes` / `unix_write_bytes` / `unix_shutdown_write` | Cross-module raw Unix byte helpers |
| `spawn_process(program, args)` / `Child` | Spawn a child with piped stdin/stdout/stderr |
| `spawn_process_argv(program, args, cwd, env)` | Spawn with exact argv lines, working directory and environment |
| `Child::read_line()` / `write_line(line)` | Cooperative stdio line I/O |
| `Child::read_stderr_line()` / `try_read_stderr_line()` | Cooperative / polled stderr line reads |
| `Child::read_bytes_into(&ByteBuf)` / `try_read_bytes(&ByteBuf)` | Raw stdout read; async result is count, 0 EOF or -1 error |
| `Child::read_stderr_bytes_into(&ByteBuf)` / `try_read_stderr_bytes(&ByteBuf)` | Raw stderr read into a byte buffer |
| `Child::write_bytes(&ByteBuf)` / `try_write_bytes(&ByteBuf)` | Raw stdin write; async result is success/failure |
| `process_read_bytes` / `process_read_stderr_bytes` / `process_write_bytes` | Cross-module raw process stdio helpers |
| `Child::close_stdin()` / `wait()` / `try_wait_into()` | stdin close and exit status |
| `Child::cancel(grace_ms)` / `kill()` / `exit_code()` / `termination_signal()` | Lifecycle and signal status |
| `string_len(s)` / `string_eq(a, b)` | String helpers for line protocols |

`Runtime::shutdown()` is process-wide and should only be called from a
synchronous shutdown path, never from inside a running task.

`mpsc<T>`, `broadcast<T>`, `watch<T>`, `Mutex<T>` and `RwLock<T>` currently
target Copy/plain-data payloads: the runtime byte-copies values and a
caller-provided sample/initial value is used as the receive or `get` scratch
slot. Types with `Drop` or aliased ownership are not supported yet.

## Integration example

```text
libs/saqima-network/examples/basic/
  saqima.toml
  src/main.sqi
  src/network.sqi -> ../../../src/network.sqi
```

Build and run:

```text
saq build libs/saqima-network/examples/basic --run \
  --output /tmp/saqima-network-basic
```

Observed output:

```text
workers:
8
join total:
42
join2 total:
42
join3 total:
42
select3:
42
join! total:
42
select!:
42
select!<T>:
42
join set total:
42
select set:
42
join set<T> total:
42
select set<T>:
42
join_timeout:
42
try_join2:
42
timeout<T>:
42
timeout! total:
42
spawn_sum(20, 1):
42
oneshot:
42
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
semaphore general count:
2
timeout:
1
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
interval ticks:
3
timer >= 8ms:
1
exit code: 0
```

`network.sqi` deliberately has no `fn main`: `saq test` generates the test
entry point, while a project needs exactly one real `main` in the application
module.

## Run everything

From the repository root:

```text
./libs/saqima-network/test.sh
```

The script runs `saq check`, `saq lint`, `saq test --no-cache --jobs 1`,
regenerates the HTML API docs and builds/runs the basic example with a temporary
cache root.

## Tests

The library has 143 tests. Representative output:

```text
$ saq test libs/saqima-network/src/network.sqi --no-cache --jobs 1
test network::join_handle_method_works ... ok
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
test network::join_timeout_expires ... ok
test network::try_join2_i32_becomes_ready ... ok
test network::task_result_into_works ... ok
test network::timeout_completes ... ok
test network::timeout_expires ... ok
test network::timeout_into_struct ... ok
test network::timeout_bang_completes ... ok
test network::timeout_bang_expires ... ok
test network::timeout_bang_struct ... ok
test network::oneshot_i32_split ... ok
test network::mpsc_i32_concurrent ... ok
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
test network::select2_recv_i32_picks_ready ... ok
test network::sleep_ms_waits ... ok
test network::sleep_uses_timer_queue ... ok
test network::timer_queue_expires_and_cancels ... ok
test network::timer_wait_parks_spawned_task ... ok
test network::sleep_wakes_parked_task_from_timer_thread ... ok
test network::cancel_wakes_parked_timer_task ... ok
...
test result: ok. 143 passed; 0 failed; 0 cached
```

The async tests are never result-cached by the runner; `--no-cache` makes that
explicit. `shutdown_returns_count` runs in its own test process, so shutting
down the executor cannot affect the other tests.

Cross-module driver tests (in `saqima-driver`) also copy and exercise the real
library:

```text
test project::tests::builds_and_runs_network_library_integration ... ok
test project::tests::builds_and_runs_cross_module_mpsc_i32 ... ok
test project::tests::builds_and_runs_cross_module_mutex_i32 ... ok
test project::tests::builds_and_runs_cross_module_rwlock_semaphore ... ok
test project::tests::builds_and_runs_cross_module_scope_join ... ok
test project::tests::builds_and_runs_cross_module_scope_cancel ... ok
test project::tests::builds_and_runs_cross_module_scope_branches ... ok
test project::tests::builds_and_runs_cross_module_tcp_timeouts ... ok
test project::tests::builds_and_runs_cross_module_udp_unix_timeouts ... ok
test project::tests::builds_and_runs_cross_module_byte_io ... ok
test project::tests::builds_and_runs_cross_module_file_process_byte_io ... ok
test project::tests::builds_and_runs_cross_module_timer_queue ... ok
test project::tests::builds_and_runs_cross_module_waker_timer ... ok
test project::tests::builds_and_runs_cross_module_scope_await_cancel ... ok
```

## Documentation

The generated API reference is in [`docs/api.html`](docs/api.html). Regenerate:

```text
saq doc libs/saqima-network/src/network.sqi --html \
  --output libs/saqima-network/docs/api.html
```

## Design notes

- `runtime()` is a facade, not a runtime builder. Saqima has one global
  work-stealing executor.
- `JoinHandle<T>` stores `Task<T>`. The compiler patch makes `Task<T>` a
  nameable surface type and fixes imported monomorphized async symbols.
- `spawn` requires a direct async call (function, method, generic or imported);
  async blocks/closures and arbitrary `Future` values are not supported.
- `scope { ... }` tracks every `spawn` in the block. A normal exit waits for all
  children; `await` inside a scope body is lowered by the async state machine,
  and the scope handle is persisted in the task state across suspension points.
  If the enclosing task is canceled while suspended inside the scope, the
  runtime cancels the remaining children and reaps them.
- `await` inside `if`/`match` branches and `for` loops is still not lowered
  through the scope; use `while`/`loop` or move the await into a helper task.
- `oneshot_i32` is a true split sender/receiver; `oneshot<T>` is a pre-filled
  task-backed one-shot.
- `mpsc<T>`, `broadcast<T>`, `watch<T>`, `Mutex<T>` and `RwLock<T>` use runtime
  byte storage plus a caller-provided sample/initial value as the receive or
  `get` scratch slot. The `Copy` variants remain Copy-only today.
- `OwnedMpsc<T>` is the non-Copy mpsc path: it derives a per-type drop callback
  from `drop_glue_for`, stores it with each queued message, and drops queued
  values when the channel is freed or a send fails. Receivers use
  `recv_into(&mut T)` because non-Copy values cannot be returned from a sample
  slot.
- `OwnedBroadcast<T>` / `OwnedWatch<T>` are the non-Copy variants. They use the
  library `Clone` trait (`clone_into(&mut Self)`) plus `drop_glue_for` /
  `clone_glue_for` callbacks; broadcast clones each retained message into a
  receiver, watch clones the current value and drops the previous one.
- `recv_into` writes into a caller-provided slot; the caller is responsible for
  the previous value in that slot.
- `OwnedMutex<T>` / `OwnedRwLock<T>` clone the initial sample into runtime storage,
  drop the old value on `set` and drop the stored value on `free`; `get_into`
  clones the payload into a caller slot.
- `Semaphore` uses an `i64` permit count and a runtime pthread mutex.
  `SemaphorePermit` releases on synchronous local-scope Drop; `release()` is
  available for explicit early release.
- `Send` and `Sync` are compiler-provided auto traits. `Sync` mirrors
  field/generic structure; `&T` / `&mut T` are `Sync` exactly when `T` is
  `Sync`. `Send` follows Rust's reference rules too: `&T: Send` when `T: Sync`,
  and `&mut T: Send` when `T: Send`. Raw/function pointers remain conservative.
- `sleep_ticks` is a cooperative yield loop. `sleep_ms`/`sleep_ns` create a
  handle in the runtime's monotonic timer queue and park the task; a timer
  thread wakes it at the deadline. Outside a task, the timer wait falls back to
  a blocking wait. `Timer::wait()` exposes the same path directly.
- `broadcast_i32` / `broadcast<T>` keep messages until the hub is freed; each
  subscriber has its own cursor. `watch_i32` / `watch<T>` only keep the latest
  version.
- `select2_recv_i32` polls two mpsc receivers; `select2_join_i32` polls two
  task-done flags and aborts the loser. `try_join2_i32` returns both results if
  both are done, otherwise returns the handles with `ready == false`.
- `join3` and `select3_join_i32` extend the fixed-arity combinators to three
  tasks. `JoinSetI32` supports an arbitrary number of i32 handles by collection
  (`push` then `join_sum` / `select_first`). `JoinSet<T>` generalizes the set to
  Copy payloads: `join_next_into` joins one result at a time into a caller slot;
  `select_first_into` returns the first finished result and aborts the rest.
- Literal `join!(...)` / `select!(...)` are parser-level expansions, not a
  general macro system. `join!` expands to an array of awaited `join_task`
  results. `select!` without an out slot expands to a `JoinSetI32` block and
  accepts only `JoinHandle<i32>` arguments; `select!(..., &mut out)` expands to
  generic `JoinSet<T>` + `join_set_select_first` and writes any Copy result into
  `out`.
- `timeout!(call, ms, &mut out)` spawns a direct async function call, wraps it in
  `JoinHandle`, and calls `timeout_into`; it works for any Copy task result type.
  It is not a timeout over an already-created arbitrary `Future` object.
- `join_timeout_i32` and `timeout_into` are waker-driven task timeouts: they
  schedule target cancellation on a runtime timer, join the task, then check
  whether the timer fired. `timeout_into` copies the completed result into a
  caller-provided `&mut T`. They require Copy/plain-data result storage where
  applicable. Channel and socket timeout loops still use timer-handle polling
  with `yield_now`; a general reactor waker is not implemented yet.
- `ByteBuf` is a reusable runtime-backed byte buffer. `read_bytes_into` replaces
  its contents with the next chunk; `write_bytes` consumes its current contents.
  `resize`, `reserve`, `push`, `get` and `set` support binary payloads including
  NUL and non-UTF-8 bytes. Buffers are not reference-counted and must be freed.
- `TcpListener` / `TcpStream` are opaque nonblocking socket handles. `accept`,
  `tcp_connect`, `read_line` and `write_line` yield while waiting; line payloads
  are limited to a 4 KiB internal buffer (longer writes are truncated).
  `read_bytes_into` / `write_bytes` are the raw byte path and do not impose the
  line buffer limit. `shutdown_write` performs a TCP half-close. Do not
  interleave an unfinished line write with a byte write on the same stream.
  `tcp_connect_timeout`, `read_line_timeout` and `write_line_timeout` use
  runtime timer handles with cooperative polling; DNS resolution is not covered
  by the connect timeout. A timed-out write may leave the line queued and
  available for a later flush.
  The returned `TcpLine.line` points into the stream's line buffer, so use it
  before the next read or `free`.
- `UdpSocket` is a nonblocking datagram socket. `send_to` / `recv_from` yield
  while waiting; line payloads are limited to a 4 KiB internal buffer.
  `recv_from_bytes` / `send_bytes_to` use `ByteBuf` for binary datagrams.
  `recv_from_timeout` and `send_to_timeout` use runtime timer handles with
  cooperative polling; a timed-out send may leave the datagram queued for a
  later flush.
- `UdpPacket.host` / `UdpPacket.line` point into the socket's internal buffers,
  so use them before the next receive or `free`.
- `File` is a line- and byte-oriented async handle. `read_line` yields when a
  chunk does not yet contain a newline; `write_line` buffers and flushes a line.
  Line APIs are limited to 4 KiB buffers. `read_bytes_into` / `write_bytes`
  use `ByteBuf` for raw binary data and are not limited by the line buffer.
- `FileLine.line` points into the file handle's internal read buffer, so use it
  before the next read or `free`.
- `UnixListener` / `UnixStream` use nonblocking AF_UNIX sockets with the same
  4 KiB line buffer and cooperative accept/connect/read/write behavior as TCP.
  `read_bytes_into` / `write_bytes` and `shutdown_write` provide the raw byte and
  half-close paths. `unix_connect_timeout`, `read_line_timeout` and
  `write_line_timeout` add runtime timer deadlines with cooperative polling. The
  socket path is not automatically unlinked; call `remove_file(path)` when done.
- `Child` spawns a program with piped stdin/stdout/stderr, nonblocking line and
  raw byte reads/writes, and `waitpid`-based exit status. `spawn_process` uses
  whitespace-separated arguments; `spawn_process_argv` accepts exact argv lines,
  a working directory and an environment. `cancel`/`kill` implement graceful
  termination and SIGKILL. Do not interleave line and byte reads or writes on the
  same child stream. There is no shell quoting, PTY or arbitrary signal delivery
  API yet.
- `string_len` / `string_eq` operate on the runtime's C-string `String`
  representation.
- Effects work inside tasks, but handlers are thread-local and are **not**
  inherited by spawned tasks.

## Compatibility

- Language edition: Saqima v0.1 (`2026` in `.smi`).
- Requires `patches/0001-task-handles.patch`, `0002-runtime-sync.patch` and
  `0003-task-timeout.patch` (all applied in this working tree).
- Requires C FFI declarations and the byte-oriented runtime helpers in
  `crates/saqima-codegen-llvm/runtime/tasks.c`.
- Requires the built-in executor: `executor_workers`, `executor_pending`,
  `executor_dropped`, `executor_shutdown`, `spawn`, `cancel`, `yield_now`.
- Platform: tested on macOS arm64 with the release `saq` compiler.

## Tooling note

`saqfmt` currently relocates some doc comments attached to methods and free
functions. The library source is kept lint-clean with doc comments rather than
running `saq fmt` and losing them; this is a formatter bug, not library
behavior. `saq lint` reports 0 warnings and `saqdoc` renders the comments.

## Limitations

This is not a drop-in Tokio replacement. Missing today:

- `Runtime::new` / builder / pluggable runtimes;
- generic `spawn`, generic `block_on`;
- repeatable `interval`, general `timeout(future)`;
- macro `select!` / `join!` (fixed-arity helpers and generic `JoinSet<T>` exist);
- general `select!` over non-i32 task results and arbitrary branch bodies;
- reactor/event wakers for channel and socket timeout loops, which still poll
  timer readiness cooperatively;
- shell quoting, PTY and arbitrary signal delivery for child processes;
- `spawn_blocking`, task-local storage, tracing.
- raw-pointer / fn-pointer `Sync` and precise `Send` reference rules.

The blockers and the compiler/runtime work needed to remove them are listed in
[`GAP.md`](GAP.md).
