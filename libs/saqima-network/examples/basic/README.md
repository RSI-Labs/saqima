# Basic saqima-network example

`src/network.sqi` is a relative symlink to the library module. Build and run from
the repository root (requires the compiler patch in `../../patches/`):

```text
saq build libs/saqima-network/examples/basic --run \
  --output /tmp/saqima-network-basic
```

Observed output on the development machine:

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
scope join:
40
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

The worker count depends on the host and `SAQ_WORKERS`; the task results are
deterministic. The example exercises `JoinHandle::join`, `join_task`, `join2`,
`join3`, `select3_join_i32`, dynamic `JoinSetI32` and generic `JoinSet<T>`
join/select, `join_timeout_i32`, `try_join2_i32`, pre-filled `oneshot`, generic
`mpsc<T>`,
`mpsc_i32`, `MutexI32`, `RwLockI32`, `SemaphoreI32`, general `Semaphore`,
`broadcast_i32`/`watch_i32`,
generic `broadcast<T>`/`watch<T>`/`Mutex<T>`/`RwLock<T>`, generic task timeout,
loopback TCP/UDP line round-trips, a temporary file write/read, channel timeout,
bounded interval and `sleep_ms`.
`println_bool` prints `1` for `true`.
