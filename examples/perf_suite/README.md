# Saqima vs Rust: 30-workload performance suite

This suite compares the same algorithms implemented in Saqima and Rust. It is
used to validate compiler/backend work across different memory patterns, branch
patterns, arithmetic, and data structures.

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
| 10 | `radix-sort` | 8,000,000 `u32` values, four-pass LSD radix sort |
| 11 | `merge-sort` | 2,000,000 `u32` values, bottom-up merge sort |
| 12 | `convolution` | 2,000,000 samples convolved with a 64-tap kernel |
| 13 | `spmv-csr` | 262,144-row CSR sparse matrix-vector multiply |
| 14 | `dijkstra-grid` | weighted 512 x 512 grid, binary-heap Dijkstra |
| 15 | `bloom-filter` | 8,000,000 inserts and lookups, 2^26 bits |
| 16 | `union-find` | 4,000,000 elements with 8,000,000 union operations |
| 17 | `binary-heap` | 4,000,000 pushes followed by 4,000,000 pops |
| 18 | `topological-sort` | 1,000,000-node DAG with four outgoing edges per node |
| 19 | `game-of-life` | 512 x 512 grid, 64 generations |
| 20 | `n-queens` | 14-queens backtracking |
| 21 | `polynomial-multiply` | 8192 x 8192 naive coefficient convolution |
| 22 | `kmp-search` | KMP search over 16,000,000 symbols |
| 23 | `base64` | encode/decode 3,000,000 `u32` words as bytes |
| 24 | `varint` | LEB128 encode/decode 4,000,000 values |
| 25 | `matrix-transpose` | 2048 x 2048 blocked transpose |
| 26 | `prefix-sum` | inclusive scan over 16,000,000 values |
| 27 | `histogram` | 64,000,000 generated values, 256 bins |
| 28 | `bitonic-sort` | 2^20 values, bitonic sort |
| 29 | `floyd-warshall` | all-pairs shortest paths on 512 nodes |

The suite covers sorting, dense and sparse numerical kernels, graph traversal,
dynamic programming, hash tables, probabilistic filters, union-find, heaps,
topological ordering, cellular automata, backtracking, polynomial arithmetic,
string matching, encoding, scans, histograms, and all-pairs shortest paths.

## Build and run

From the repository root:

```bash
cargo build -p saqima-cli
python3 examples/perf_suite/bench.py
```

The script builds the Saqima suite with `--optimization release` (O3) and the
Rust suite with `cargo build --release`. It runs every case after a warm-up and
reports median CPU time and peak RSS.

Select one case manually:

```bash
CASE=20 ./examples/perf_suite/main
CASE=20 examples/perf_suite/rust/target/release/perf_suite_rust
```

`CASE` is read through `getenv` in Saqima and `std::env` in Rust.

## Closing the gaps

The first version of this suite exposed several gaps. They were closed with
backend and source changes:

- `ptr_load_i32` / `ptr_store_i32` lower to direct LLVM loads/stores instead of
  runtime helper calls;
- small private leaf functions are emitted with `alwaysinline`;
- indexed pointer builtins `ptr_load_i32_at` / `ptr_store_i32_at` lower to
  `inttoptr` + `inbounds getelementptr`, instead of manually computing
  `base + index * 4`. This gives LLVM array-bounds/addressing information and
  lets it vectorize convolution, polynomial multiplication, Floyd-Warshall and
  other indexed loops;
- `U32Buf` and the standard-library `I32Vec` use the indexed builtins;
- binary search uses `(low + high) >> 1` instead of signed division;
- convolution uses a fixed 64-tap window rather than a varying tail bound.

After these changes the previously large convolution and polynomial gaps are
gone, and binary search is slightly faster on the Saqima side.

## Representative result

macOS / aarch64, 5 measured runs per case after a warm-up, CPU medians:

| Case | Saqima CPU | Rust CPU | Saqima/Rust CPU | Saqima RSS | Rust RSS |
|---|---:|---:|---:|---:|---:|
| heapsort | 176.7 ms | 230.0 ms | 0.77x | 9.1 MiB | 9.2 MiB |
| matrix-multiply | 105.6 ms | 95.6 ms | 1.10x | 4.5 MiB | 4.6 MiB |
| graph-bfs | 100.6 ms | 111.2 ms | 0.90x | 33.5 MiB | 33.6 MiB |
| edit-distance | 71.0 ms | 277.1 ms | 0.26x | 1.6 MiB | 1.8 MiB |
| hash-table | 71.5 ms | 74.3 ms | 0.96x | 48.8 MiB | 48.9 MiB |
| prime-sieve | 431.5 ms | 479.9 ms | 0.90x | 13.4 MiB | 13.5 MiB |
| rle-compress | 66.8 ms | 72.7 ms | 0.92x | 70.4 MiB | 70.6 MiB |
| crc32 | 210.0 ms | 197.1 ms | 1.07x | 62.5 MiB | 62.6 MiB |
| binary-search | 207.3 ms | 220.5 ms | 0.94x | 5.3 MiB | 5.4 MiB |
| mandelbrot-fixed | 91.6 ms | 93.0 ms | 0.99x | 1.5 MiB | 1.5 MiB |
| radix-sort | 61.8 ms | 61.7 ms | 1.00x | 62.6 MiB | 62.7 MiB |
| merge-sort | 155.9 ms | 159.1 ms | 0.98x | 16.8 MiB | 16.9 MiB |
| convolution | 9.6 ms | 9.6 ms | 1.00x | 9.1 MiB | 9.2 MiB |
| spmv-csr | 18.3 ms | 17.9 ms | 1.03x | 68.5 MiB | 67.6 MiB |
| dijkstra-grid | 11.2 ms | 10.9 ms | 1.03x | 2.5 MiB | 2.6 MiB |
| bloom-filter | 59.8 ms | 60.5 ms | 0.99x | 9.5 MiB | 9.6 MiB |
| union-find | 230.3 ms | 246.6 ms | 0.93x | 32.0 MiB | 32.1 MiB |
| binary-heap | 512.8 ms | 482.3 ms | 1.06x | 16.8 MiB | 16.8 MiB |
| topological-sort | 32.2 ms | 41.7 ms | 0.77x | 28.3 MiB | 28.4 MiB |
| game-of-life | 42.7 ms | 70.7 ms | 0.60x | 3.5 MiB | 3.6 MiB |
| n-queens | 549.5 ms | 1169.5 ms | 0.47x | 1.5 MiB | 1.5 MiB |
| polynomial-multiply | 8.7 ms | 8.5 ms | 1.02x | 1.6 MiB | 1.7 MiB |
| kmp-search | 113.2 ms | 85.6 ms | 1.32x | 62.5 MiB | 62.6 MiB |
| base64 | 20.3 ms | 21.5 ms | 0.95x | 74.0 MiB | 74.1 MiB |
| varint | 30.0 ms | 29.1 ms | 1.03x | 49.2 MiB | 49.3 MiB |
| matrix-transpose | 25.4 ms | 25.5 ms | 1.00x | 33.5 MiB | 33.6 MiB |
| prefix-sum | 16.9 ms | 17.4 ms | 0.97x | 62.5 MiB | 62.6 MiB |
| histogram | 65.7 ms | 65.8 ms | 1.00x | 1.4 MiB | 1.5 MiB |
| bitonic-sort | 226.3 ms | 236.1 ms | 0.96x | 5.5 MiB | 5.6 MiB |
| floyd-warshall | 59.6 ms | 59.5 ms | 1.00x | 2.5 MiB | 2.6 MiB |
- Ratio < 1.0 means Saqima used less CPU time.
- Geometric mean of the per-case CPU ratios: **0.90x**
- Total CPU over all 30 cases: **Saqima 3783.0 ms, Rust 4731.1 ms (0.80x)**
- All 30 checksums matched exactly.
- Peak RSS was within about 0.1–2 MiB for every case; the algorithm's data
  structure dominates memory on both sides.

## Interpretation

The important result is not "one language always wins". After the pointer
lowering and automatic inlining fixes, Saqima is competitive across all 30
domains:

- dense loops, graph traversal, DP, matrix math, sorting and scans are close
- Saqima wins the 14-queens and Game of Life workloads by a wide margin in this
  run
- Rust wins convolution and polynomial multiplication by a wide margin, which
  is consistent with LLVM vectorizing those independent multiply-add loops in
  the Rust version
- Rust is also faster on binary search, KMP, CRC, and hash-table probing
- after adding GEP-indexed pointer builtins, convolution, polynomial
  multiplication, binary search, edit distance and Floyd-Warshall close the
  previous gaps; convolution and polynomial are now effectively at parity
- total CPU and the geometric mean both favor Saqima in this run; KMP remains
  the largest remaining Rust advantage (about 1.32x)

There is a deliberate safety difference: Saqima's `U32Buf` uses unchecked raw
pointer access, while the Rust implementation uses safe `Vec` indexing with
bounds checks. That trade-off explains part of the N-Queens and search gaps.
Replacing Rust's hot indexing with `get_unchecked` would make those cases more
equal but less idiomatic and less safe.

The suite is compute-bound, with only one checksum line of output, so it does
not hide differences behind I/O. Small private leaf functions are marked
`alwaysinline` by the backend, so Saqima timings do not depend on manual source
inlining. Per-case ratios move by several percent between runs on a busy
machine; the checksums and memory footprint are stable.
