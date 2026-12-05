# Saqima Standard Library

`libs/saqima-std/src` is the compiled Saqima standard library. The matching
Rust surface lives in `crates/saqima-std/src` and is exercised by
`cargo test -p saqima-std`.

## Runtime Standard Library (18 modules)

| Module | File | Highlights |
|---|---|---|
| `core` | `core.sqi` | `Option`, `Result`, `Error`, casts, min/max/clamp, pointer helpers |
| `collections` | `collections.sqi` | `Vec`, `Array`, `HashMap`, `HashSet`, `Deque`, `Queue`, `Stack`, `Heap`, iterators |
| `iter` | `iter.sqi` | `Range`, `Map`, `Filter`, `Fold`, `Zip`, `Enumerate`, `Take`, `Skip` |
| `string` | `string.sqi` | `Text`, `StringView`, UTF-8 inspection, formatting, replace/trim/split-like helpers |
| `math` | `math.sqi` | integer/float functions, `Random`, `Complex`, number theory |
| `io` | `io.sqi` | line `File`, `Line`, stdin/stdout helpers, buffers |
| `fs` | `fs.sqi` | files, directories, metadata, paths, synchronous read/write |
| `os` | `os.sqi` | environment, system information, signals, child processes |
| `sync` | `sync.sqi` | `Mutex`, `RwLock`, `AtomicI32/Bool`, `Semaphore`, `Condvar`, `Barrier` |
| `thread` | `thread.sqi` | threads, executor/thread-pool config, channels, parallel helpers |
| `async` | `async.sqi` | executor view, `Cancellation`, `PollState`, `FutureLike`, task counters |
| `net` | `net.sqi` | TCP, UDP, DNS, IPv4, socket addresses |
| `http` | `http.sqi` | URL, HTTP/1.1 client/server, HTTPS client via libcurl, WebSocket handshake and frames |
| `encoding` | `encoding.sqi` | bytes, Base64, Hex, JSON, XML, CSV, binary codecs |
| `compress` | `compress.sqi` | CRC32, Adler32, gzip/zlib, Zstandard (libzstd), TAR, single-entry ZIP |
| `crypto` | `crypto.sqi` | SHA-1/SHA-256, HMAC-SHA256, AES-128-CTR, Ed25519 keys/signatures, constant-time compare, random keys |
| `time` | `time.sqi` | clock, `Duration`, `Date`/`Time`, timezone, `Timer` |
| `test` | `test.sqi` | checks, `TestSuite`, `Benchmark`, mocks, deterministic `Fuzz` |

## Official toolchain modules (not runtime std)

| Module | File | Highlights |
|---|---|---|
| `log` | `log.sqi` | levels, timestamped logs, structured `key=value` records |
| `debug` | `debug.sqi` | backtrace, breakpoint, `Span`, `Stopwatch`, dumps |
| `cli` | `cli.sqi` | arguments, commands, Help/Version/Usage, completion, prompts, progress, selection |

The design boundary and future module taxonomy are in
[`docs/26-standard-library-design.md`](../../docs/26-standard-library-design.md).

## Usage

```saqima
module app.main;

import string;
import encoding;
import crypto;

fn main() -> i32 {
    let input = bytes_from_string("abc");
    let digest = sha256_hex(&input);
    println_str(text_concat("sha256=", digest));
    if str_eq(digest, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad") {
        42
    } else {
        1
    }
}
```

## CLI framework

`cli::dispatch` provides built-in Help, Version, Usage, routing, and
Bash/Zsh/Fish completion generation. Commands own their metadata and return a
process exit code:

```saqima
fn build(args: &Args) -> i32 {
    if args.has_flag("--verbose") { 0 } else { 1 }
}

fn main() -> i32 {
    let build_command = Command::new("build", "Build the project", build);
    let mut commands: Vec<&Command> = vec_new();
    let _ = commands.push(&build_command);
    let args = Args::new();
    let program = "demo";
    let version = "1.0.0";
    let description = "Demo application";
    let synopsis = "<COMMAND> [OPTIONS]";
    let code = dispatch(
        &program,
        &version,
        &description,
        &synopsis,
        &args,
        &commands
    );
    commands.free();
    build_command.free();
    code
}
```

Run the complete example with
[`examples/cli_demo.sqi`](../../examples/cli_demo.sqi).

Project mode resolves module imports from sibling `.sqi` files:

```bash
saq check <project-dir>
saq build <project-dir> --output app
```

## Implementation status

The runtime-backed modules (`io`, `fs`, `os`, `sync`, `thread`, `async`, `net`,
`time`) use only opaque runtime handles and registered FFI helpers. Pure
language modules (`iter`, `string`, `math`, `encoding`, `compress`, `crypto`,
`test`, and the three tools) are implemented in Saqima itself.

All advertised backends are available:

- HTTPS client through the system `libcurl` (`tls_supported() == true`);
- `ws://` WebSocket handshakes and frames;
- AES-128-CTR and Ed25519 key generation/sign/verify;
- Zstandard through the system `libzstd` backend.

Limitations: the HTTP server is plaintext only (no TLS listener); WebSocket
support covers `ws://`, not `wss://`.

See `todo/STDLIB-2026-12-03.md` for the task matrix and verification evidence.

## Functional tests

The standard library has a layered functional suite:

- Rust mirror contracts: `crates/saqima-std/tests/functional_*.rs`
- compiled Saqima programs: `crates/saqima-driver/tests/stdlib_functional.rs`
- CLI behavior: `crates/saqima-driver/tests/stdlib_cli.rs`
- all-module composition: `stdlib_libraries.rs` and `std_modules.rs`

Run the fast gate with `./scripts/check-stdlib-functional.sh`. The complete
coverage matrix, fixture rules and intentionally out-of-scope tests are in
[`docs/27-standard-library-test-plan.md`](../../docs/27-standard-library-test-plan.md).
