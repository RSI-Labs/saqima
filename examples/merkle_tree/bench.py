#!/usr/bin/env python3
"""Benchmark the Saqima and Rust Merkle-tree implementations.

Both programs build a full binary tree with 2^22 leaves and verify 4,000,000
leaf paths. The script builds both release binaries, checks that their roots and
verification counts are identical, then reports wall time, CPU time and peak
RSS.

Usage:
    python3 examples/merkle_tree/bench.py
    python3 examples/merkle_tree/bench.py --runs 15
"""

from __future__ import annotations

import argparse
import os
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
TREE_DIR = REPO / "examples" / "merkle_tree"
SAQIMA_SOURCE = TREE_DIR / "main.sqi"
RUST_DIR = TREE_DIR / "rust"


def run_build(command: list[str], cwd: Path) -> None:
    print("+", " ".join(command))
    result = subprocess.run(command, cwd=cwd)
    if result.returncode != 0:
        raise SystemExit(f"build failed: {' '.join(command)}")


def measure(
    command: list[str],
    cwd: Path,
    extra_env: dict[str, str] | None = None,
) -> tuple[float, float, int]:
    """Return (wall seconds, CPU seconds, max RSS bytes)."""
    env = os.environ.copy()
    if extra_env:
        env.update(extra_env)
    start = time.perf_counter()
    process = subprocess.Popen(
        command,
        cwd=cwd,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
        env=env,
    )
    _, status, usage = os.wait4(process.pid, 0)
    wall = time.perf_counter() - start
    process.returncode = os.waitstatus_to_exitcode(status)
    stderr = process.stderr.read()
    if process.returncode != 0:
        raise SystemExit(
            f"run failed ({process.returncode}): {' '.join(command)}\n"
            f"{stderr.decode(errors='replace')}"
        )
    cpu = usage.ru_utime + usage.ru_stime
    rss = usage.ru_maxrss if sys.platform == "darwin" else usage.ru_maxrss * 1024
    return wall, cpu, rss


def capture(command: list[str], cwd: Path) -> bytes:
    result = subprocess.run(
        command,
        cwd=cwd,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    if result.returncode != 0:
        raise SystemExit(
            f"verification failed ({result.returncode}): {' '.join(command)}\n"
            f"{result.stderr.decode(errors='replace')}"
        )
    return result.stdout


def median_run(
    command: list[str],
    cwd: Path,
    runs: int,
    extra_env: dict[str, str] | None = None,
) -> tuple[float, float, int]:
    measure(command, cwd, extra_env)  # warm up
    samples = [measure(command, cwd, extra_env) for _ in range(runs)]
    return (
        statistics.median(sample[0] for sample in samples),
        statistics.median(sample[1] for sample in samples),
        int(statistics.median(sample[2] for sample in samples)),
    )


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runs", type=int, default=9)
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

    work = Path(tempfile.mkdtemp(prefix="saqima-merkle-bench-"))
    saq_bin = work / "merkle_saqima"
    rust_bin = RUST_DIR / "target" / "release" / "merkle_tree_rust"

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

    saqima_output = capture([str(saq_bin)], work)
    rust_output = capture([str(rust_bin)], RUST_DIR)
    if saqima_output != rust_output:
        raise SystemExit(
            "Merkle output mismatch:\n"
            f"Saqima: {saqima_output!r}\n"
            f"Rust:   {rust_output!r}"
        )

    cases = [
        ("Saqima", "full", [str(saq_bin)], work, None),
        ("Saqima", "build-only", [str(saq_bin)], work, {"MERKLE_BUILD_ONLY": "1"}),
        ("Rust", "full", [str(rust_bin)], RUST_DIR, None),
        ("Rust", "build-only", [str(rust_bin)], RUST_DIR, {"MERKLE_BUILD_ONLY": "1"}),
    ]
    rows = []
    for language, mode, command, cwd, env in cases:
        wall, cpu, rss = median_run(command, cwd, args.runs, env)
        rows.append((language, mode, wall, cpu, rss))

    print()
    print(
        "workload: 2^22 leaves, 4,000,000 verified paths, "
        f"{args.runs} measured runs"
    )
    print(f"output: {saqima_output.decode().strip().replace(chr(10), ', ')}")
    print()
    print("| Implementation | Mode | Wall (median) | CPU (median) | Max RSS (median) |")
    print("|---|---|---:|---:|---:|")
    for language, mode, wall, cpu, rss in rows:
        print(
            f"| {language} | {mode} | {wall * 1000:.1f} ms | "
            f"{cpu * 1000:.1f} ms | {rss / 1024 / 1024:.1f} MiB |"
        )

    by_key = {(language, mode): (wall, cpu, rss) for language, mode, wall, cpu, rss in rows}
    print()
    for mode in ("build-only", "full"):
        saqima = by_key[("Saqima", mode)]
        rust = by_key[("Rust", mode)]
        print(
            f"{mode}: Rust CPU is {saqima[1] / rust[1]:.2f}x faster; "
            f"peak RSS difference is {abs(saqima[2] - rust[2]) / 1024 / 1024:.1f} MiB"
        )

    shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    main()
