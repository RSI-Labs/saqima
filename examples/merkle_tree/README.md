# Merkle tree benchmark: Saqima vs Rust

The same deterministic Merkle tree is implemented twice:

- Saqima: `examples/merkle_tree/main.sqi`
- Rust: `examples/merkle_tree/rust/src/main.rs`

Both build a full binary tree with `2^22` leaves, compute the root, then verify
`4,000,000` leaf paths. The root and verification count are compared before any
timing is reported.

## Algorithm

- Leaves are 32-byte blocks derived from their index; each block is hashed with
  32-bit FNV-1a.
- Internal nodes use the same 32-bit avalanche mix:
  `h = a ^ (b * 0x9e3779b9)`, followed by three xor-shift/multiply rounds.
- The tree is a flat array with `2 * leaves` slots. Leaves occupy `[N, 2N)`;
  internal nodes are built backwards from `N - 1` to `1`.
- Each verification starts at a leaf and walks to the root, mixing in the
  sibling at every level.
- Verified leaves are selected with
  `(check * 2654435761) & (N - 1)`.
- A negative check verifies that flipping one bit of the root rejects leaf 0.
- The hash is intentionally non-cryptographic: this is a throughput benchmark,
  not a production security primitive. A real Merkle tree should use SHA-256,
  BLAKE3 or another collision-resistant hash.

- Saqima uses a growable `U32Buf` backed by `alloc`/`realloc` and
  `ptr_load_i32`/`ptr_store_i32`.
- Rust uses `Vec<u32>`.
- Both store one 32-bit node per 4 bytes, so the tree itself is about 32 MiB.

## Build and run

```bash
cd /Users/xinranwang/Documents/GitHub/saqima

./target/debug/saq build examples/merkle_tree/main.sqi \
  --optimization release --run

cargo run --release --manifest-path examples/merkle_tree/rust/Cargo.toml

# Tree construction only:
MERKLE_BUILD_ONLY=1 ./examples/merkle_tree/main
MERKLE_BUILD_ONLY=1 examples/merkle_tree/rust/target/release/merkle_tree_rust
```

Expected output for the full run:

```text
1296999756
4000000
```

## Benchmark

Run:

```bash
python3 examples/merkle_tree/bench.py
```

The script builds both release binaries, verifies matching output, and reports
median wall time, CPU time and peak RSS over measured runs after a warm-up.

Representative result on macOS/aarch64, 9 measured runs:

| Implementation | Mode | Wall (median) | CPU (median) | Max RSS (median) |
|---|---|---:|---:|---:|
| Saqima | full | 873.3 ms | 857.1 ms | 33.4 MiB |
| Saqima | build-only | 90.6 ms | 87.2 ms | 33.4 MiB |
| Rust | full | 793.7 ms | 775.8 ms | 33.6 MiB |
| Rust | build-only | 30.9 ms | 28.3 ms | 33.6 MiB |

## Interpretation

- Tree construction is where the implementations differ most: Rust is about
  3.1x faster at building the 2^22-leaf tree.
- Full runtime is close: Rust is about 10% faster end to end. The path
  verification loop dominates the full workload, and its cost is roughly the
  same in both implementations (about 750–770 ms by subtraction in this run).
- Peak RSS is effectively identical, because both store the same flat 32-bit
  node array: `2^23` nodes x 4 bytes = 32 MiB, plus process overhead.
- The remaining construction difference is a codegen difference, not an
  algorithmic one. Saqima's `U32Buf` methods are inlined, but
  `ptr_load_i32`/`ptr_store_i32` currently lower to calls to the
  `saq_ptr_load_i32`/`saq_ptr_store_i32` runtime helpers instead of direct LLVM
  loads/stores, and `leaf_hash` is not inlined into the build loop. Rust emits
  direct loads/stores and inlines the hash.

Wall time is noisier than CPU time on a busy machine, so the ratios above use
CPU time. Rerun the script on your machine for local numbers.

## Can Saqima close the gap?

Yes. The language can express the same flat `U32Buf` algorithm; the gap comes
from the current backend lowering. To verify this, we manually inlined
`leaf_hash` in the source and patched the emitted LLVM IR:

- replaced `call @saq_ptr_load_i32(ptr p)` with `load i32, ptr p`
- replaced `call @saq_ptr_store_i32(ptr p, i32 v)` with `store i32 v, ptr p`
- compiled the patched IR with clang `-O3`

Separate 10-run experiment, CPU medians:

| Variant | Build-only | Full |
|---|---:|---:|
| Saqima, current backend | 86.5 ms | 875.2 ms |
| Saqima, inlined hash + direct loads/stores | 28.4 ms | 792.2 ms |
| Rust | 26.8 ms | 778.5 ms |

With those two codegen changes, Saqima's build-only time drops from 86.5 ms to
28.4 ms, essentially matching Rust's 26.8 ms; full runtime is within about 2%.
This is an LLVM-IR-level experiment, not a committed compiler change. Making it
permanent would require:

1. lowering `ptr_load_i32`/`ptr_store_i32` to inline LLVM loads/stores (or adding
   unchecked variants that do);
2. inlining small hot functions such as `leaf_hash` into loops.

The method calls themselves are not the bottleneck; clang already inlines the
`U32Buf::get`/`set` methods at `-O2`/`-O3`.
