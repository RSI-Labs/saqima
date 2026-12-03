# Lisp parser in Saqima

A small, self-contained Lisp reader written in Saqima (`.sqi`). It tokenizes a
Lisp source file, parses every top-level form into a recursive s-expression
tree, prints the canonical form back, and reports parser statistics.

## Build and run

From the repository root:

```bash
cargo run -p saqima-cli -- check examples/lisp_parser/main.sqi
cargo run -p saqima-cli -- build examples/lisp_parser/main.sqi --run
```

The compiled binary is written to `examples/lisp_parser/main`.

Input selection order:

1. `examples/lisp_parser/sample.lisp`
2. `sample.lisp` (when running from this directory)
3. standard input (`/dev/stdin`)

So the sample can also be piped in. Run from a directory that has no
`sample.lisp`, because the sample path is tried first when it exists:

```bash
(cd /tmp && printf '(define (square x) (* x x))\n' |
  /path/to/saqima/examples/lisp_parser/main)
```

## What it supports

- lists, symbols, decimal integers (including negative integers), strings, and
  quote sugar (`'expr`);
- `;` line comments;
- multiple top-level forms;
- canonical re-printing of the parsed tree;
- diagnostics for unexpected `)`, EOF inside a list, and unterminated strings.

## Design

- I/O has the same shape in the Saqima and Rust implementations: open the input
  file, size it with `lseek`/metadata, read the whole file in one pass, build the
  complete rendered output in a byte buffer, then write it with one `write(2)`.
- `Bytes` is a growable packed byte buffer. Saqima 0.1 lacks a usable `u8`
  pointer load/store builtin, so four bytes are packed into each `i32` word and
  extracted with shifts. This keeps the source and output buffers at one byte
  per byte instead of four.
- `Lexer` is a hand-written scanner over the packed buffer.
- `SExpr` is a recursive enum. Lists use `Cons(Box<SExpr>, Box<SExpr>)`, giving
  a Lisp-style cons chain with `Nil` as the terminator.
- `parse_program` / `parse_list` are recursive-descent parsers.
- `print_expr` / `print_tail` consume the tree with `box_take`, so the boxed
  allocations are released as the tree is printed.

Set `LISP_QUIET=1` to parse and discard the tree without printing it:

```bash
LISP_QUIET=1 examples/lisp_parser/main < examples/lisp_parser/sample.lisp
```

## Rust port

`rust/` contains an idiomatic Rust implementation with the same reader,
AST shape, statistics and output. It is a standalone Cargo project:

```bash
cargo build --release --manifest-path examples/lisp_parser/rust/Cargo.toml
./examples/lisp_parser/rust/target/release/lisp_parser_rust \
  examples/lisp_parser/sample.lisp
```

The Rust binary also accepts `--quiet` for parse-only runs. `bench.py` builds
both release binaries, verifies byte-identical output on the sample, then puts
the same generated `sample.lisp` in a temporary run directory so both programs
use the same whole-file I/O path:

```bash
python3 examples/lisp_parser/bench.py
```

## Benchmark

Representative result on macOS/aarch64, using 10,000 top-level forms with 200
list items each (6.99 MiB input), release builds, stdout redirected to
`/dev/null`, 9 measured runs after a warm-up:

| Implementation | Mode | Wall (median) | CPU (median) | Max RSS (median) |
|---|---|---:|---:|---:|
| Saqima | full | 234.6 ms | 219.3 ms | 150.2 MiB |
| Saqima | parse-only | 205.5 ms | 189.0 ms | 141.1 MiB |
| Rust | full | 221.2 ms | 208.9 ms | 150.2 MiB |
| Rust | parse-only | 191.3 ms | 176.2 ms | 141.0 MiB |

With the same whole-file read and single-write output strategy, the two
implementations are close: Rust is only about 3–7% faster on CPU time in this
run, and peak RSS is effectively identical. Wall time is noisier than CPU time
on a busy machine; the ratios above use CPU time. The remaining difference
comes from Rust's direct `u8` indexing and `Vec` slice appends versus Saqima's
packed-word extraction and per-byte `Bytes::push`. The benchmark keeps 10,000
top-level forms because Saqima's recursive `parse_program` hit the native stack
limit at 20,000 forms on this machine. Rerun `bench.py` on your machine for
local numbers.

## Known limits

- ASCII input only; strings are stored as byte ranges and are printed verbatim.
- `.` is currently lexed as an ordinary symbol rather than a dotted-pair marker.
- Reader macros other than `'` (`#|...|#`, backquote, vectors, etc.) are not
  implemented.
