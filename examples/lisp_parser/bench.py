#!/usr/bin/env python3
"""Benchmark the Saqima and Rust Lisp readers on identical input.

Both binaries read the same `sample.lisp` file from the run directory using a
whole-file read, redirect stdout to /dev/null, and report wall time, CPU time and
peak RSS. It also has a parse-only mode so the printer can be separated from the
parser.

Usage:
    python3 examples/lisp_parser/bench.py
    python3 examples/lisp_parser/bench.py --forms 10000 --items 80 --runs 9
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
PARSER_DIR = REPO / "examples" / "lisp_parser"
SAQIMA_SOURCE = PARSER_DIR / "main.sqi"
RUST_DIR = PARSER_DIR / "rust"


def run_build(command: list[str], cwd: Path) -> None:
    print("+", " ".join(command))
    result = subprocess.run(command, cwd=cwd)
    if result.returncode != 0:
        raise SystemExit(f"build failed: {' '.join(command)}")


def generate_input(path: Path, forms: int, items: int) -> None:
    payload = " ".join(str(index) for index in range(items))
    with path.open("w", encoding="ascii") as handle:
        for index in range(forms):
            handle.write(
                f"(define (f{index} x) "
                f"(list {payload} (+ x (* 2 {index}))))\n"
            )


def measure(
    command: list[str],
    cwd: Path,
    extra_env: dict[str, str] | None = None,
) -> tuple[float, float, int, int]:
    """Return (wall seconds, CPU seconds, max RSS bytes, exit code)."""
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
    pid, status, usage = os.wait4(process.pid, 0)
    wall = time.perf_counter() - start
    process.returncode = os.waitstatus_to_exitcode(status)
    stderr = process.stderr.read()
    if process.returncode != 0:
        raise SystemExit(
            f"run failed ({process.returncode}): {' '.join(command)}\n"
            f"{stderr.decode(errors='replace')}"
        )
    cpu = usage.ru_utime + usage.ru_stime
    # macOS reports bytes; Linux reports KiB.
    rss = usage.ru_maxrss if sys.platform == "darwin" else usage.ru_maxrss * 1024
    return wall, cpu, rss, process.returncode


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
    parser.add_argument("--forms", type=int, default=10_000)
    parser.add_argument("--items", type=int, default=200)
    parser.add_argument("--runs", type=int, default=9)
    parser.add_argument(
        "--saq",
        default=str(REPO / "target" / "debug" / "saq"),
        help="path to the saq executable",
    )
    parser.add_argument("--skip-build", action="store_true")
    parser.add_argument("--keep", action="store_true", help="keep benchmark files")
    args = parser.parse_args()

    saq = Path(args.saq).resolve()
    if not saq.is_file():
        raise SystemExit(
            f"missing saq binary: {saq}\n"
            "Build it first with: cargo build -p saqima-cli"
        )

    work = Path(tempfile.mkdtemp(prefix="saqima-lisp-bench-"))
    input_path = work / "sample.lisp"

    saq_bin = work / "lisp_parser_saqima"
    rust_bin = RUST_DIR / "target" / "release" / "lisp_parser_rust"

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

    # Both readers must produce byte-identical output on the sample. Both read
    # `sample.lisp` from the run directory, so the input path and whole-file
    # read strategy are identical.
    shutil.copyfile(PARSER_DIR / "sample.lisp", input_path)
    saqima_output = capture([str(saq_bin)], work)
    rust_output = capture([str(rust_bin)], work)
    if saqima_output != rust_output:
        raise SystemExit("sample output mismatch between Saqima and Rust")

    generate_input(input_path, args.forms, args.items)
    size = input_path.stat().st_size

    cases = [
        ("Saqima", "full", [str(saq_bin)], None),
        ("Saqima", "parse-only", [str(saq_bin)], {"LISP_QUIET": "1"}),
        ("Rust", "full", [str(rust_bin)], None),
        ("Rust", "parse-only", [str(rust_bin), "--quiet"], None),
    ]

    rows = []
    for language, mode, command, env in cases:
        wall, cpu, rss = median_run(command, work, args.runs, env)
        rows.append((language, mode, wall, cpu, rss))

    print()
    print(
        f"input: {args.forms:,} top-level forms x {args.items} list items "
        f"({size / 1024 / 1024:.2f} MiB), {args.runs} measured runs"
    )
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
    for mode in ("full", "parse-only"):
        saqima = by_key[("Saqima", mode)]
        rust = by_key[("Rust", mode)]
        print(
            f"{mode}: Rust CPU is {saqima[1] / rust[1]:.2f}x faster and uses "
            f"{(1 - rust[2] / saqima[2]) * 100:.1f}% less peak RSS"
        )

    if not args.keep:
        shutil.rmtree(work, ignore_errors=True)
    else:
        print(f"\nkept benchmark files in {work}")


if __name__ == "__main__":
    main()
