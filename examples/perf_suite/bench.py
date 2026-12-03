#!/usr/bin/env python3
"""Run the 30-workload Saqima/Rust performance suite.

Each workload is selected with CASE=0..29. The script builds both release
binaries, verifies every checksum, then reports median CPU time and peak RSS for
each workload.

Usage:
    python3 examples/perf_suite/bench.py
    python3 examples/perf_suite/bench.py --saq /path/to/saq --runs 9
"""

from __future__ import annotations

import argparse
import math
import os
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SUITE_DIR = REPO / "examples" / "perf_suite"
SAQIMA_SOURCE = SUITE_DIR / "main.sqi"
RUST_DIR = SUITE_DIR / "rust"

CASES = [
    (0, "heapsort"),
    (1, "matrix-multiply"),
    (2, "graph-bfs"),
    (3, "edit-distance"),
    (4, "hash-table"),
    (5, "prime-sieve"),
    (6, "rle-compress"),
    (7, "crc32"),
    (8, "binary-search"),
    (9, "mandelbrot-fixed"),
    (10, "radix-sort"),
    (11, "merge-sort"),
    (12, "convolution"),
    (13, "spmv-csr"),
    (14, "dijkstra-grid"),
    (15, "bloom-filter"),
    (16, "union-find"),
    (17, "binary-heap"),
    (18, "topological-sort"),
    (19, "game-of-life"),
    (20, "n-queens"),
    (21, "polynomial-multiply"),
    (22, "kmp-search"),
    (23, "base64"),
    (24, "varint"),
    (25, "matrix-transpose"),
    (26, "prefix-sum"),
    (27, "histogram"),
    (28, "bitonic-sort"),
    (29, "floyd-warshall"),
]


def run_build(command: list[str], cwd: Path) -> None:
    print("+", " ".join(command))
    result = subprocess.run(command, cwd=cwd)
    if result.returncode != 0:
        raise SystemExit(f"build failed: {' '.join(command)}")


def run_once(
    command: list[str],
    case: int,
    cwd: Path,
) -> tuple[float, float, int, bytes]:
    env = os.environ.copy()
    env["CASE"] = str(case)
    start = time.perf_counter()
    process = subprocess.Popen(
        command,
        cwd=cwd,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        env=env,
    )
    pid, status, usage = os.wait4(process.pid, 0)
    wall = time.perf_counter() - start
    process.returncode = os.waitstatus_to_exitcode(status)
    stdout = process.stdout.read()
    stderr = process.stderr.read()
    if process.returncode != 0:
        raise SystemExit(
            f"run failed ({process.returncode}): {' '.join(command)} "
            f"CASE={case}\n{stderr.decode(errors='replace')}"
        )
    cpu = usage.ru_utime + usage.ru_stime
    rss = usage.ru_maxrss if sys.platform == "darwin" else usage.ru_maxrss * 1024
    return wall, cpu, rss, stdout


def median_for_case(
    command: list[str],
    case: int,
    cwd: Path,
    runs: int,
) -> tuple[float, float, int, bytes]:
    _, _, _, stdout = run_once(command, case, cwd)  # warm up
    samples = [run_once(command, case, cwd) for _ in range(runs)]
    return (
        statistics.median(sample[0] for sample in samples),
        statistics.median(sample[1] for sample in samples),
        int(statistics.median(sample[2] for sample in samples)),
        stdout,
    )


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runs", type=int, default=7)
    parser.add_argument(
        "--saq",
        default=str(REPO / "target" / "debug" / "saq"),
        help="path to the saq executable",
    )
    parser.add_argument("--skip-build", action="store_true")
    args = parser.parse_args()

    saq = Path(args.saq).resolve()
    if not saq.is_file():
        raise SystemExit(
            f"missing saq binary: {saq}\n"
            "Build it first with: cargo build -p saqima-cli"
        )

    work = Path(tempfile.mkdtemp(prefix="saqima-perf-suite-"))
    saq_bin = work / "perf_saqima"
    rust_bin = RUST_DIR / "target" / "release" / "perf_suite_rust"

    if not args.skip_build:
        run_build(
            [
                str(saq),
                "build",
                str(SAQIMA_SOURCE),
                "--optimization",
                "release",
                "--output",
                str(saq_bin),
            ],
            REPO,
        )
        run_build(["cargo", "build", "--release"], RUST_DIR)
    if not saq_bin.is_file() or not rust_bin.is_file():
        raise SystemExit("missing benchmark binary; rerun without --skip-build")

    print()
    print(f"{'case':20} {'Saqima CPU':>12} {'Rust CPU':>12} {'Saq/Rust':>10} {'Saqima RSS':>12} {'Rust RSS':>12}")
    print("-" * 86)

    ratios = []
    saqima_total = 0.0
    rust_total = 0.0
    for case, name in CASES:
        saq_wall, saq_cpu, saq_rss, saq_out = median_for_case(
            [str(saq_bin)], case, work, args.runs
        )
        rust_wall, rust_cpu, rust_rss, rust_out = median_for_case(
            [str(rust_bin)], case, REPO, args.runs
        )
        if saq_out != rust_out:
            raise SystemExit(
                f"checksum mismatch for {name}: "
                f"Saqima={saq_out!r} Rust={rust_out!r}"
            )
        ratio = saq_cpu / rust_cpu
        ratios.append(ratio)
        saqima_total += saq_cpu
        rust_total += rust_cpu
        print(
            f"{name:20} {saq_cpu * 1000:9.1f} ms {rust_cpu * 1000:9.1f} ms "
            f"{ratio:10.2f}x {saq_rss / 1048576:9.1f} MiB {rust_rss / 1048576:9.1f} MiB"
        )

    geomean = math.exp(sum(math.log(ratio) for ratio in ratios) / len(ratios))
    print()
    print(f"geometric mean CPU ratio (Saqima/Rust): {geomean:.2f}x")
    print(
        f"total CPU: Saqima {saqima_total * 1000:.1f} ms, "
        f"Rust {rust_total * 1000:.1f} ms "
        f"({saqima_total / rust_total:.2f}x)"
    )
    print(f"runs per case: {args.runs} after one warm-up")
    print(f"all {len(CASES)} checksums matched")

    shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    main()
