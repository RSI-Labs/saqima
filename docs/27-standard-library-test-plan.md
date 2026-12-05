# 27 — Standard Library Functional Test Plan

Status: **implemented functional suite**. Date: 2026-12-04.

The standard-library design is in
[`26-standard-library-design.md`](26-standard-library-design.md). This document
defines the test strategy that proves the runtime and tool modules behave as
documented, including success paths, boundaries, error paths, concurrency,
network isolation and capability reporting.

## 1. Test layers

```text
T0  Rust unit tests             module-local invariants, fast
T1  Rust mirror contracts       tests/functional_*.rs, public API semantics
T2  compiled Saqima tests       source -> check -> LLVM -> native -> run
T3  aggregate gates             all-module check/build/run + CLI
```

T0 and T1 are host-side contract tests for the Rust mirror. T2 is the
authoritative language-level proof because it exercises parsing, type checking,
ownership, codegen, runtime linking and process exit codes. T3 proves the
modules still compose.

## 2. Added functional suites

| Suite | Tests | Focus |
|---|---:|---|
| `crates/saqima-std/tests/functional_core_data.rs` | 16 | core, collections, iter, math, string |
| `crates/saqima-std/tests/functional_encoding_security.rs` | 18 | bytes, JSON/CSV/XML, crypto, compression, time |
| `crates/saqima-std/tests/functional_services.rs` | 17 | IO, FS, OS, sync, threads, async vocabulary, CLI, tools |
| `crates/saqima-std/tests/functional_network_protocol.rs` | 15 | IP, DNS, TCP, UDP, HTTP, WebSocket |
| `crates/saqima-driver/tests/stdlib_functional.rs` | 7 | compiled end-to-end families |
| `crates/saqima-driver/tests/stdlib_cli.rs` | 1 | CLI Help/Version/Usage/routing/completion |

Total: **73 functional tests** added to the existing unit and aggregate
smoke suites.

## 3. Coverage matrix

| Module | Happy path | Boundary | Error path | Concurrency / protocol |
|---|---:|---:|---:|---:|
| `core` | ✓ | ✓ | ✓ | n/a |
| `collections` | ✓ | ✓ | ✓ | n/a |
| `iter` | ✓ | ✓ | ✓ | n/a |
| `string` | ✓ | ✓ | ✓ | n/a |
| `math` | ✓ | ✓ | ✓ | deterministic PRNG |
| `encoding` | ✓ | ✓ | ✓ | n/a |
| `crypto` | ✓ | ✓ | ✓ | known vectors |
| `compress` | ✓ | ✓ | ✓ | multi-block |
| `time` | ✓ | ✓ | ✓ | n/a |
| `io` | ✓ | ✓ | ✓ | line adapters |
| `fs` | ✓ | ✓ | ✓ | n/a |
| `os` | ✓ | ✓ | ✓ | child process |
| `sync` | ✓ | ✓ | ✓ | mutex/atomic/barrier/condvar/semaphore |
| `thread` | ✓ | ✓ | ✓ | channel/pool/parallel |
| `async` | ✓ | ✓ | ✓ | cancellation/poll counter |
| `net` | ✓ | ✓ | ✓ | TCP/UDP localhost |
| `http` | ✓ | ✓ | ✓ | server/client/WebSocket |
| `cli` | ✓ | ✓ | ✓ | routing/completion |
| `log` | ✓ | ✓ | n/a | level ordering |
| `debug` | ✓ | ✓ | ✓ | spans/timing |
| `test` | ✓ | ✓ | ✓ | suite/benchmark/fuzz |

## 4. What each category proves

### 4.1 Value correctness

- `Option`/`Result` some/none/ok/err conversion.
- integer/float conversion bounds and error-code names.
- collection growth, ordering, full/empty states and removal.
- iterator range/step/empty behavior and short-circuit adapters.
- UTF-8 byte length vs code-point count and invalid slice boundaries.
- RFC 4648 Base64 vectors, hex, endian codecs, JSON/XML/CSV escaping.
- SHA-1/SHA-256/HMAC known vectors, CRC32/Adler32 vectors.
- gzip/zlib round trips for empty, short and multi-block payloads.
- Gregorian date round trips, offsets, leap years and formatting.

### 4.2 Resource and ownership behavior

- owning `Text`, `StringView`, `Bytes`, `Buffer` and handle lifetimes.
- explicit `free` paths in compiled `Bytes`, `Url`, `HttpResponse` and
  compression results.
- missing-file and invalid-input errors do not become success values.
- unsupported AES, signatures, TLS and Zstd report failure explicitly.

### 4.3 Concurrency

- 8 threads × 250 mutex and atomic increments without lost writes.
- semaphore acquire/release across two real threads.
- barrier with four participants and exactly one leader.
- condvar waiter woken after a bounded handshake.
- multi-producer channel with 200 values.
- thread-pool jobs and parallel add/sum.
- cancellation reset/check and poll-state transitions.

### 4.4 Network and protocol

- TCP line and raw-binary round trips, shutdown and closed status.
- UDP datagram payload and peer address.
- HTTP URL parsing (default ports, query, invalid host/port).
- HTTP success and 404 responses, headers and body.
- HTTPS refusal without fake success.
- WebSocket RFC 6455 accept key, binary frames, ping/pong and close.
- localhost tests use ephemeral ports; no external network dependency.

### 4.5 CLI and tools

- `--flag value` and `--flag=value`.
- positionals, required values, controlled choices and count ranges.
- Help includes Usage and Commands.
- Bash/Zsh/Fish completion generation.
- dispatch invokes the selected command and returns its exit code.
- unknown command returns 2 and writes diagnostic/help to stderr.
- test suite pass/fail accounting, benchmark, mock clock/counter and fuzz.

## 5. Fixtures and isolation

- Filesystem tests use `tempfile::tempdir()` and remove only their own data.
- Environment tests use a process-specific key.
- Network servers bind `127.0.0.1:0`; the client receives the actual port.
- Tests do not require internet access, DNS beyond `localhost`, or a fixed
  port.
- Time tests assert only lower bounds and use short bounded sleeps.
- Every compiled test asserts native exit code 42 and prints stdout/stderr on
  failure.

## 6. Runbook

Fast targeted gate:

```bash
./scripts/check-stdlib-functional.sh
```

Individual layers:

```bash
cargo test -p saqima-std
cargo test -p saqima-std --test functional_core_data
cargo test -p saqima-std --test functional_encoding_security
cargo test -p saqima-std --test functional_services
cargo test -p saqima-std --test functional_network_protocol
cargo test -p saqima-driver --test stdlib_functional
cargo test -p saqima-driver --test stdlib_cli
```

Quality gates:

```bash
cargo fmt --all -- --check
cargo clippy -p saqima-std --all-targets -- -D warnings
cargo clippy -p saqima-driver --test stdlib_functional -- -D warnings
cargo clippy -p saqima-driver --test stdlib_cli -- -D warnings
```

## 7. Defect found by this suite

The HTTP URL test exposed that `http://:8080/` and
`http://example.com:notaport/` were accepted by the initial parser. Both now
return `None` in the Saqima module and the Rust mirror, and the compiled
capability/error test covers the regression.

## 8. Deliberately out of scope

- external TLS/HTTPS, HTTP/2/3, QUIC, SMTP/IMAP and OAuth providers;
- Windows-specific process and console tests;
- sanitizer/TSAN/Valgrind runs;
- multi-hour fuzzing and large-file stress;
- performance benchmarks as pass/fail gates.

Those need dedicated CI jobs and infrastructure; they are not hidden as
passing functional tests.

## 9. Current evidence (2026-12-04)

```text
$ cargo test -p saqima-std
49 unit tests passed
66 functional integration tests passed

$ cargo test -p saqima-driver --test stdlib_functional
7 passed

$ cargo test -p saqima-driver --test stdlib_cli
1 passed

$ cargo test -p saqima-driver --test stdlib_libraries
3 passed

$ cargo test -p saqima-driver --test std_modules
19 passed
```

`cargo clippy` with `-D warnings` and `cargo fmt --all -- --check` also pass
for the changed targets.
