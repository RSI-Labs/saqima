# 26 — Standard Library Design

Status: **v1 design, implemented core**. Date: 2026-12-04.

This document defines the standard-library boundary, module taxonomy, API
rules, ownership model, capability reporting, CLI framework, and the path for
the compiler/tooling and application-protocol APIs requested in the library
proposal.

It is authoritative for *what belongs in the standard library and why*. The
module implementation status is tracked in
[`../todo/STDLIB-2026-12-03.md`](../todo/STDLIB-2026-12-03.md); current paths
and examples are in [`../libs/saqima-std/README.md`](../libs/saqima-std/README.md).

## 1. Goals

Saqima programs should be able to build useful CLIs, services, filesystem
tools, parsers, and testable libraries without reimplementing:

- strings, collections, options/results, errors;
- files, bytes, sockets, time, threads, async tasks;
- JSON/CSV/XML, compression, hashing, HTTP;
- argument parsing, subcommand routing, help/version/usage, and completion;
- a consistent test and diagnostic surface.

The standard library also has to be a stable target for an agent writing code
from documentation. Deterministic APIs and explicit failure are more important
than breadth.

## 2. Non-goals

- The runtime standard library is not a package registry replacement. Large,
  rapidly evolving protocol implementations remain official packages.
- A module name in this design does not imply that every convenience overload
  has shipped. Missing capabilities must be visible through a `Result`, an
  `Option`, or a `*_supported()` function.
- The library must not duplicate compiler-private AST, source-span,
  diagnostic, or effect machinery in parallel data structures.
- The minimal runtime must not depend on the CLI, compiler, package manager,
  or HTTP server.

## 3. Layers

```text
Tier 0  core                     types, ownership, Option/Result, errors
Tier 1  runtime standard library 18 independently compiled modules
Tier 2  official toolchain       log, debug, cli
Tier 3  official protocol packs  HTTP/WS, crypto, future mail/identity packs
Tier 4  optional performance     SIMD, BLAS, GPU, tensor, distributed runtimes
```

Tier 0 and Tier 1 ship with every normal Saqima program. Tier 2 ships with the
toolchain and is resolved as a tool module, not as a runtime module. Tier 3 is
installed by the package manager; only the reusable primitives (`net`,
`encoding`, `crypto`, `http`) are currently in Tier 1. Tier 4 is explicitly
out of the runtime closure.

The current compiler supports whole-module imports (`import module;`) and
flat module names. Subsystems such as `math.complex`, `crypto.hash`, and
`cli.completion` are therefore represented by types and functions inside the
owning module. Splitting them into separate files is allowed only when the
split has an independent ownership, effect, platform, or compile-time cost
boundary.

## 4. Module dependency rule

```text
core
  ├── collections
  │     └── iter
  ├── string
  │     └── encoding
  │           ├── compress
  │           ├── crypto
  │           └── http
  ├── math
  ├── time
  ├── io
  │     └── fs
  ├── os
  ├── sync
  ├── thread
  ├── async
  ├── net
  │     └── http
  └── test

tools: log, debug, cli (core/string/time/io only)
```

Rules:

1. `core` has no filesystem, network, process, clock, or terminal dependency.
2. Lower layers never import higher layers.
3. A module that can be implemented with an opaque runtime handle must not
   inspect runtime struct layouts.
4. Protocol modules depend on transport/crypto primitives, not the reverse.
5. The CLI framework depends on `collections`, `core`, and `string`; it does
   not depend on the compiler's `saq` implementation.

## 5. API and ownership rules

### 5.1 Ownership

- `String` is an owned pointer value. APIs that construct a string return a
  new allocation; the caller releases it with `string_free` or an owning
  wrapper such as `Text`.
- `Text` owns a string and exposes borrowed inspection methods. `Text::free`
  releases it; `Text::into_string` transfers the allocation.
- `Bytes`, file handles, sockets, timers, threads, tasks, and synchronization
  objects are owning handle types with explicit `free`/`close` methods.
- Read-only APIs take references (`&String`, `&Bytes`, `&Vec<T>`). Mutation
  takes `&mut`.
- Constructors that accept a `String` for later storage clone it unless the
  documentation says “consumes”. This prevents literals and caller-owned
  values from being freed accidentally.

### 5.2 Failure model

| Situation | API |
|---|---|
| Value may be absent | `Option<T>` |
| Expected recoverable failure | `Result<T, E>` |
| Invalid index / malformed user input | `false`, `Option::None`, or `Result` |
| Broken invariant / unsafe misuse | `panic` |
| Unsupported platform capability | explicit `*_supported() -> false` |

Silent success for an unimplemented algorithm is forbidden. For example,
`http::tls_supported()` returns `false`; `crypto::aes_supported()` returns
`false` rather than returning plaintext.

### 5.3 Effects and async

- A public function declares the effects it can perform; a child cannot
  silently inherit a capability the caller did not grant.
- Blocking and async operations are distinct. Waitable operations expose an
  async form; blocking-only work is explicit.
- Handles remain valid across awaits only when the runtime API documents it.
- Cancellation is cooperative and observable through the task/cancellation
  APIs.

### 5.4 Naming

- Constructors: `Type::new`, `module_name_new`, or a domain verb.
- Predicates: `is_*`, `has_*`, `*_supported`.
- Ownership transfer: `into_*`, `take_*`, `close`, `free`.
- Borrowed operations: `*_ref` only when the language requires a distinct
  symbol for ABI/FFI reasons.
- No hidden global configuration beyond the explicitly versioned runtime.

### 5.5 Text indices

The default text encoding is UTF-8. The standard library must keep three
indices separate:

| Index | Current API | Rule |
|---|---|---|
| byte | `text_len`, `text_byte_at`, `text_slice` | may split a code point; used for byte protocols |
| Unicode code point | `text_char_count` | user-visible character count, not display width |
| grapheme cluster | future `grapheme_*` | user-perceived character; not conflated with code points |

No API may claim that a UTF-8 byte offset is a user-perceived character
position. Terminal width/truncation belongs to the future `terminal`/`tui`
module and must be grapheme-aware.

## 6. Runtime standard-library catalog

| Module | Owns | Key surface | Depends on |
|---|---|---|---|
| `core` | base abstractions | `Option`, `Result`, `Error`, casts, min/max/clamp, pointers | none |
| `collections` | containers | `Vec<T>`, `Queue<T>`, `I32Vec`, array/stack/deque/heap/set, iterators | core |
| `iter` | algorithms over sequences | ranges, map/filter/fold/zip/enumerate/take/skip | core, collections |
| `string` | UTF-8 text | `Text`, `StringView`, find/slice/trim/case/replace/format/parse | none |
| `math` | numeric algorithms | integer/float math, random, complex, number theory | none |
| `io` | byte/line streams | `Reader`, `Writer`, `Buffer`, `Line`, `File`, `Stream`, stdio | none |
| `fs` | filesystem/path | read/write, directories, metadata, path helpers | core, string |
| `os` | process/platform | env, system info, signals, child processes | core, string, time |
| `sync` | synchronization | mutex, rwlock, atomic, semaphore, condvar, barrier | core |
| `thread` | OS concurrency | thread, pool, channels, parallel helpers | core, time |
| `async` | task model | executor view, cancellation, future-like polling, task counters | core, sync, time |
| `net` | transports | IP, DNS, TCP, UDP, socket addresses | core, collections, encoding, string, time |
| `http` | application transport | URL, HTTP/1.1 client/server, WebSocket; explicit TLS status | core, collections, crypto, encoding, string, time, net |
| `encoding` | data formats | bytes, Base64/Hex, JSON, XML escaping, CSV, binary codecs | core, collections, string |
| `compress` | compression/archive | CRC/Adler, gzip/zlib, TAR, single-entry ZIP; explicit Zstd status | core, encoding |
| `crypto` | hashing/security primitives | SHA-1/SHA-256, HMAC, constant-time compare, random keys; explicit AES/signature status | core, collections, encoding, string, time |
| `time` | clocks/calendar | duration, date/time, timezone, timer, sleep | none |
| `test` | verification | checks, suites, benchmark, mock, fuzz | core, string, time |

The `core` namespace is intentionally smaller than the proposal's noun list.
Several proposed core items are language builtins or compiler/runtime-owned
metadata rather than importable functions: `fmt`/`assert`/`panic`, `clone`/
`default`/`Copy`, `typeid`/`reflect`, `marker`, `backtrace`, version metadata,
and the allocator hooks. `hash` lives with the containers that use it; `any`
and a generic `ops` trait surface wait for stable generic/reflection APIs.

Structured concurrency, cancellation propagation, work-stealing scheduling,
async/blocking integration, and task-local context are owned by the compiler
runtime and exposed through `async`/`thread` wrappers. They are not duplicated
as independent stdlib runtimes. Lock-free data structures remain optional
containers because their memory-order and ABA contracts need a separate design.

Official toolchain modules:

| Module | Owns | Depends on |
|---|---|---|
| `log` | levels, timestamped and structured logs | core, string, time |
| `debug` | backtrace, breakpoint, spans, stopwatch, dumps | core, string, time |
| `cli` | argv, flags, subcommands, help/version/usage, completion, prompts, progress | collections, core, string |

## 7. Mapping the proposed library taxonomy

The proposal lists more names than a minimal runtime should expose. The
mapping below preserves the requested capabilities without creating modules
whose boundaries are not independently testable.

| Proposed area | Saqima location | Status |
|---|---|---|
| Core, primitive, memory, pointer, slice, array, option, result, error, convert, compare | builtins + `core`; slices are compiler-level values, not a std module | implemented subset |
| Collections, vector, array, deque, list, queue, stack, heap, hashmap, set, bitset, ring buffer, LRU/LFU | `collections`; generic non-Copy containers are still constrained by current ownership rules | implemented subset |
| Algorithms, iterator, ranges, map/filter/fold/zip/take/skip | `iter` + `collections` pipelines; sequential first, parallel/SIMD are dispatch layers over the same API | implemented subset |
| String, str, view, UTF-8/16/32, case, regex, textwrap, tokenizer, parser | `string`; regex/parser are not in the minimal runtime | implemented subset |
| IO, reader, writer, stream, buffer, stdio, file, filesystem, path, terminal | `io`, `fs`; terminal/readline/TUI are Tier 2/3 | implemented subset |
| Concurrency, thread, task, channel, mutex, atomic, async, cancellation | `thread`, `sync`, `async`; work-stealing executor is compiler/runtime infrastructure | implemented subset |
| Network, socket, TCP, UDP, IP, DNS, TLS, HTTP, WebSocket, URL | `net`, `http`; TLS is explicitly unsupported; HTTP/2/3, QUIC, SSH, gRPC are packages | implemented subset |
| Serialization, JSON, YAML, TOML, XML, CSV, binary codecs, compression, archive | `encoding`, `compress`; YAML/TOML/Protobuf/MessagePack are packages | implemented subset |
| Math, constants, number theory, random, complex, linear algebra, FFT, statistics | `math`; BLAS/LAPACK/tensor/autodiff/GPU are optional packages | implemented subset |
| Crypto, hash, HMAC, KDF, AES, AEAD, signatures, certificates, random, constant time | `crypto`; hashes/HMAC/random/constant-time are present; AES/signatures are explicit gaps | implemented subset |
| CLI, args, flag, command, terminal, ANSI, color, progress, prompt, readline, completion, table, TUI, password input, config, dotenv, env_config | `cli` for argv/routing/help/completion/prompt/progress; terminal/ANSI/table/TUI/config/dotenv remain follow-up modules | implemented subset |
| Dev tools: AST, syntax, token, source, diagnostic, symbol, reflection, macro, codegen, compiler API, formatter, linter, LSP, workspace, dependency, build info, debugger, profiler | compiler crates and `saq` tools, not runtime std; see §9 | compiler-owned surface |
| Application protocols: SMTP, IMAP, POP3, email/MIME, HTML, XML/DOM/SAX, RSS/Atom, GraphQL, gRPC, OAuth/OIDC, JWT, SAML, LDAP, DNS, DHCP, NTP, SNMP, syslog | `net`, `http`, `encoding` primitives; full protocol packs are Tier 3 packages; see §10 | partial primitives |

### 7.1 Why not one module per proposed name?

Every module is an independently compiled interface and a versioning unit.
Splitting `math` into 25 files before the compiler supports selective imports
and slice parameters would produce dozens of tiny interfaces with duplicated
ownership glue. The design keeps semantic boundaries stable and lets files
split later without changing user import paths.

The following proposed names are deliberately **deferred**, not silently
missing:

- containers: treemap/treeset/B-tree, bitset/bitmap, ringbuffer, trie,
  graph, LRU/LFU, weak map, small vector, sparse array, lock-free containers;
- text: regex, normalization, glob, diff, locale/collation, tokenizer/parser,
  textwrap;
- terminal/configuration: ANSI/color, readline, table, TUI, password input,
  config, dotenv, env_config, io_uring;
- math: decimal/rational/bigint/bigfloat, statistics, linear algebra,
  matrix/tensor, FFT, special functions, optimization;
- protocols: SMTP/IMAP/POP3, MIME/email, HTML DOM, YAML/TOML, Protobuf,
  MessagePack, OAuth/OIDC, JWT, SAML, LDAP, DHCP, NTP, SNMP, syslog;
- tooling: stable macro/codegen/compiler API, generic reflection, profile
  ingestion.

Each deferred item needs a separate ownership, dependency, security and
test-design pass before it can enter the versioned runtime closure.

## 8. CLI framework

`cli` is the official command-line framework. It is deliberately independent
of the `saq` compiler CLI so projects do not depend on compiler internals.

### 8.1 Model

```text
Args        raw argv snapshot (program, flags, values, positionals)
Command     name + summary + fn(&Args) -> i32 handler
dispatch    built-in help/version/completion + command routing
help_text   deterministic Help output
usage_text  one-line Usage output
version_text NAME VERSION
completion  bash/zsh/fish scripts generated from command names
```

Minimal application:

```saqima
module app.main;

import collections;
import cli;

fn build(args: &Args) -> i32 {
    if args.has_flag("--verbose") { 0 } else { 1 }
}

fn main() -> i32 {
    let build_command = Command::new("build", "Build the project", build);
    let mut commands: Vec<&Command> = vec_new();
    let _ = commands.push(&build_command);

    let program = "demo";
    let version = "1.0.0";
    let description = "Demo application";
    let synopsis = "<COMMAND> [OPTIONS]";
    let args = Args::new();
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

See [`../examples/cli_demo.sqi`](../examples/cli_demo.sqi) for two commands and
an end-to-end test in
[`../crates/saqima-driver/tests/stdlib_cli.rs`](../crates/saqima-driver/tests/stdlib_cli.rs).

### 8.2 Generated behavior

`dispatch` owns the following before routing:

| Trigger | Behavior | Exit code |
|---|---|---|
| `--help`, `-h`, `help` | full Help to stdout | 0 |
| `--version`, `-V` | `NAME VERSION` to stdout | 0 |
| `completion --shell bash\|zsh\|fish` | completion script to stdout | 0 |
| `--completion bash` | completion script to stdout | 0 |
| unknown/missing command | error + Help to stderr | 2 |

Routing scans argv after `argv[0]` for the first token equal to a registered
command name. Flags that take values should use `--flag=value` before a
subcommand so the value cannot be confused with a command name. This is
documented behavior, not a silent heuristic.

### 8.3 Validation

The framework provides small, composable checks instead of a hidden parser
schema:

- `required_value(args, flag)` returns `Option<String>`.
- `one_of(value, choices)` checks a controlled vocabulary.
- `count_between(actual, min, max)` checks positional counts.
- `ensure(condition, message)` reports a usage error and returns `false`.
- `usage_error(message)` prints `error: ...` and returns exit code 2.

This keeps validation in ordinary Saqima code while giving every CLI the same
exit codes and error prefix.

### 8.4 Deferred terminal surface

`terminal`, `ansi`, `color`, `readline`, `table`, `tui`,
`password_input`, and `table` rendering are intentionally not part of the
first CLI release. A follow-up module must specify:

- TTY detection and non-TTY fallback;
- Windows VT sequence enablement;
- terminal-size notification;
- password echo suppression;
- grapheme-aware display width and truncation;
- cancellation and restoration on panic.

## 9. Compiler and metaprogramming surface

Compiler-facing APIs are not runtime standard-library modules. They are
official crates and tools with versioned interfaces:

| Proposed name | Owner | Rule |
|---|---|---|
| `ast`, `syntax`, `token` | `saqima-ast`, `saqima-parser`, `saqima-lexer` | expose the compiler's actual nodes/tokens; no second parser |
| `source` | `saqima-common::Span`, driver source map | one source-ID/span model |
| `diagnostic` | `saqima-common::Diagnostic` | CLI, LSP, formatter and test runner share it |
| `symbol` | `saqima-typeck` / interface tables | public projection only |
| `metadata`, `reflection` | interface and ABI descriptors | layout stays compiler-owned |
| `macro`, `codegen` | future compiler API | versioned query/IR entry points |
| `formatter`, `linter` | `saqima-format`, `saqima-lint` | no runtime dependency |
| `language_server` | `saqima-lsp` | JSON-RPC over the same diagnostics |
| `workspace`, `dependency` | `saqima-driver::Project` | project graph is authoritative |
| `build_info` | artifact/interface metadata | independent version fields |
| `debugger`, `profiler_api` | `saqima-dbg`, future runtime hooks | stable ABI descriptors |

The rule is: **share the compiler's data structures, don't republish a
lookalike**. Every public projection needs a versioned schema and a conformance
test. `draft/language_specs.md` and this document are not enough to freeze an
API; the crate's type and its tests are the source of truth.

## 10. Application protocols

The runtime library should provide primitives, not every complete protocol:

```text
primitive layer     net, tls (future), crypto, encoding, http, time
protocol layer      http, websocket, future email/oauth/jwt/grpc packages
application layer   SMTP, IMAP, POP3, MIME, SAML, LDAP, DHCP, NTP, SNMP, syslog
```

Design rules:

1. A protocol package may import a primitive module; a primitive module may
   never import a protocol package.
2. TLS is a transport capability, not an ad-hoc function inside every
   protocol. `http::tls_supported()` is the current explicit status gate.
3. Authentication protocols must not silently accept unverified signatures
   or tokens. Failure is `Result`, not a boolean that callers can ignore.
4. MIME/email and HTML/XML parsers are untrusted-input boundaries. They need
   size limits, depth limits, and cancellation.
5. A protocol package gets its own version; adding SMTP must not force a new
   runtime ABI.
6. The first protocol packages should be selected by usage, not by list length:
   email/MIME, JWT/JWK, OAuth/OIDC, DNS, gRPC, and syslog are the likely
   starting set.

`net::dns_lookup` is a transport helper, not a full DNS protocol implementation.
`http` currently covers HTTP/1.1 and WebSocket; HTTP/2, HTTP/3, QUIC, SSH,
gRPC, and TLS remain packages or explicit unsupported capabilities.

## 11. Versioning and stability

- The stdlib has its own semantic version, independent of the language,
  module ABI, runtime ABI, canonical IR, and compiler versions.
- Adding a function is a minor change. Changing ownership, effects, error
  shape, layout, or an existing signature is a major change.
- `_supported()` functions are capability probes, not a stability promise for
  a future algorithm's API.
- Experimental modules live under a tool/package namespace until they have:
  Saqima source, Rust mirror, docs, and an end-to-end test.
- Deprecated APIs remain for one minor cycle and carry a migration note.

## 12. Verification contract

Every runtime module has:

1. `libs/saqima-std/src/<module>.sqi` — the Saqima implementation.
2. `crates/saqima-std/src/<module>.rs` — a Rust mirror for host/reference use.
3. `libs/saqima-std/saqima.toml` — module ownership and tier.
4. README/docs entries with honest capability gaps.
5. A targeted test and an all-module check/build/run test.

The functional coverage matrix, fixtures, known defects and reproducible gate
are in [`27-standard-library-test-plan.md`](27-standard-library-test-plan.md).

The CLI framework additionally has:

- `cargo test -p saqima-std`
- `cargo test -p saqima-driver --test stdlib_cli`
- executable assertions for Help, Version, Usage, routing, completion, and
  exit code 2 on unknown commands.

## 13. Delivery sequence

**Now**

- 18 runtime modules + `log`, `debug`, `cli`;
- CLI routing, Help, Version, Usage, completion and validation helpers;
- honest capability probes for TLS, Zstd, AES and signatures.

**Next**

- terminal/readline/table/TUI and config/dotenv design and implementation;
- regex, HTML/XML DOM, YAML/TOML, email/MIME primitives;
- TLS and verified JWT/OAuth packages;
- richer generic non-Copy containers after ownership glue is complete.

**Later**

- HTTP/2/3, QUIC, gRPC, SSH/SFTP, SAML/LDAP;
- SIMD/BLAS/LAPACK/tensor/autodiff/GPU packages;
- stable compiler API, macro system, and generic reflection;
- Windows terminal/runtime parity.

## 14. Decision summary

1. Keep a small, dependency-disciplined runtime core and a broad but layered
   ecosystem.
2. Use flat modules until the compiler can split namespaces without changing
   imports.
3. Make ownership and failure explicit; never fake an unsupported capability.
4. Make CLI generation part of `cli`, with deterministic Help/Version/Usage,
   routing, validation, and Bash/Zsh/Fish completion.
5. Share compiler data structures through compiler crates; keep protocols and
   large algorithms outside the minimal runtime closure.
