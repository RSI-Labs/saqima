# Saqima vs Rust: ten workload performance suite

This suite compares the same ten algorithms implemented in Saqima and Rust. It
is intended to validate the compiler work beyond one Merkle-tree benchmark:
different memory patterns, branch patterns, arithmetic, and data structures.

All workloads are deterministic and print one 32-bit checksum. The benchmark
first verifies that every Saqima checksum matches its Rust counterpart.

## Workloads

| # | Case | Workload |
|---:|---|---|
| 0 | `heapsort` | 2,000,000 `u32` values, in-place heapsort |
| 1 | `matrix-multiply` | 512 x 512 `u32` matrix multiply |
| 2 | `graph-bfs` | eight BFS passes over a 2048 x 2048 grid |
| 3 | `edit-distance` | 8192 x 8192 dynamic-programming edit distance |
| 4 | `hash-table` | 4,000,000 inserts/lookups in an open-addressing table |
| 5 | `prime-sieve` | Sieve of Eratosthenes to 100,000,000 with a bitset |
| 6 | `rle-compress` | 16,000,000 `u32` values, four RLE encode/decode rounds |
| 7 | `crc32` | CRC-32 over 16,000,000 `u32` words |
| 8 | `binary-search` | 3,000,000 lookups in a 1,000,000-element sorted array |
| 9 | `mandelbrot-fixed` | 2048 x 2048 fixed-point Mandelbrot, 100 iterations |

The suite covers:

- sorting and comparison-heavy loops
- dense numerical kernels
- graph traversal and queues
- dynamic programming
- hash tables and collision probing
- number theory and bitsets
- compression
- checksums and bit manipulation
- search and branch prediction
- fixed-point numeric iteration

## Build and run

From the repository root:

```bash
cargo build -p saqima-cli
python3 examples/perf_suite/bench.py
```

The script builds the Saqima suite with `--optimization o3` and the Rust suite
with `cargo build --release`. It runs every case 7 times after a warm-up and
reports median CPU time and peak RSS.

Select one case manually:

```bash
CASE=5 ./examples/perf_suite/main
CASE=5 examples/perf_suite/rust/target/release/perf_suite_rust
```

`CASE` is read through `getenv` in Saqima and `std::env` in Rust.

## Representative result

macOS / aarch64, 7 measured runs per case after a warm-up, CPU medians:

| Case | Saqima CPU | Rust CPU | Saqima/Rust CPU | Saqima RSS | Rust RSS |
|---|---:|---:|---:|---:|---:|
| heapsort | 230.4 ms | 264.1 ms | 0.87x | 9.1 MiB | 9.2 MiB |
| matrix-multiply | 98.2 ms | 101.1 ms | 0.97x | 4.4 MiB | 4.6 MiB |
| graph-bfs | 120.0 ms | 127.2 ms | 0.94x | 33.5 MiB | 33.6 MiB |
| edit-distance | 203.1 ms | 207.5 ms | 0.98x | 1.6 MiB | 1.7 MiB |
| hash-table | 93.3 ms | 82.7 ms | 1.13x | 48.7 MiB | 48.8 MiB |
| prime-sieve | 489.5 ms | 527.6 ms | 0.93x | 13.4 MiB | 13.5 MiB |
| rle-compress | 73.1 ms | 78.5 ms | 0.93x | 70.4 MiB | 68.5 MiB |
| crc32 | 226.1 ms | 208.7 ms | 1.08x | 62.5 MiB | 62.6 MiB |
| binary-search | 468.6 ms | 369.3 ms | 1.27x | 5.3 MiB | 5.4 MiB |
| mandelbrot-fixed | 94.9 ms | 94.9 ms | 1.00x | 1.4 MiB | 1.5 MiB |

- Ratio < 1.0 means Saqima used less CPU time.
- Geometric mean of the per-case CPU ratios: **1.00x**
- Total CPU over all ten cases: **Saqima 2097 ms, Rust 2061 ms (1.02x)**
- All ten checksums matched exactly.
- Peak RSS was within about 0.1-2 MiB for every case; the algorithm's data
  structure dominates memory on both sides.

## Interpretation

The important result is not "one language always wins". It is that after the
pointer-lowering fix, Saqima is competitive across all ten domains:

- dense loops, graph traversal, DP, matrix math, hashing and compression are
  effectively at parity
- Saqima is faster on the heapsort and sieve cases, which are dominated by raw
  array accesses and branchy integer work
- Rust is faster on hash-table probing, CRC and binary search in this run

There is a deliberate safety difference: Saqima's `U32Buf` uses unchecked raw
pointer access, while the Rust implementation uses safe `Vec` indexing with
bounds checks. That trade-off explains part of the heapsort gap in Saqima's
favor. Replacing Rust's hot indexing with `get_unchecked` would make that case
more equal but less idiomatic and less safe.

The suite is compute-bound, with only one checksum line of output, so it does
not hide differences behind I/O. Different runs and machines will vary, but the
checksums and memory footprint are stable.
