#!/usr/bin/env python3
"""Compares the speed of two hzksh checkouts built side by side.

    bench-compare.py BASE_DIR NEW_DIR [--report-only]

Each directory is a checkout where `cargo build --release -p hzksh` ran and
`cargo bench -p hzksh --bench interactive -- --save-baseline rN` ran one or
more times. Compared:

- startup: `hzksh -i -c exit` with a fresh HOME, both binaries in turns;
- every criterion benchmark: the best median of the saved runs.

Exits 1 when the new checkout is more than THRESHOLD slower in any of them
(and, for startup, by more than STARTUP_FLOOR_MS, below which it is noise),
unless --report-only. Writes a Markdown table to $GITHUB_STEP_SUMMARY.
"""

import json
import os
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

THRESHOLD = 0.30
STARTUP_RUNS = 60
STARTUP_FLOOR_MS = 0.5


def startup_ms(binaries):
    """Median startup of each binary, run in turns so both see the same noise."""
    homes = []
    for _ in binaries:
        home = tempfile.mkdtemp()
        config = Path(home, ".config", "hzksh")
        config.mkdir(parents=True)
        # No update check: it would reach the network.
        (config / "config.toml").write_text("[update]\ncheck = false\n")
        homes.append(home)
    times = [[] for _ in binaries]
    for run in range(STARTUP_RUNS + 5):
        for index, binary in enumerate(binaries):
            env = {"HOME": homes[index], "PATH": os.environ.get("PATH", ""), "TERM": "dumb"}
            start = time.perf_counter()
            subprocess.run([binary, "-i", "-c", "exit"], env=env, check=True,
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            elapsed = (time.perf_counter() - start) * 1000
            if run >= 5:  # the first runs write the history and caches
                times[index].append(elapsed)
    return [statistics.median(side) for side in times]


def criterion_medians(checkout):
    """{benchmark: best median in ns} over the baselines saved as r1, r2..."""
    root = Path(checkout, "target", "criterion")
    medians = {}
    for bench in sorted(root.iterdir()) if root.is_dir() else []:
        best = None
        title = bench.name
        for run in sorted(bench.glob("r[0-9]*")):
            estimates = run / "estimates.json"
            if not estimates.is_file():
                continue
            median = json.loads(estimates.read_text())["median"]["point_estimate"]
            best = median if best is None else min(best, median)
            info = run / "benchmark.json"
            if info.is_file():
                title = json.loads(info.read_text()).get("title", title)
        if best is not None:
            medians[title] = best
    return medians


def readable(ns):
    for unit, size in (("ms", 1e6), ("µs", 1e3)):
        if ns >= size:
            return f"{ns / size:.2f} {unit}"
    return f"{ns:.1f} ns"


def main(args):
    report_only = "--report-only" in args
    args = [arg for arg in args if arg != "--report-only"]
    if len(args) != 2:
        print(__doc__.strip(), file=sys.stderr)
        return 2
    base, new = args
    rows = []  # (name, base ns, new ns, floor ns)
    binaries = [str(Path(side, "target", "release", "hzksh")) for side in (base, new)]
    base_ms, new_ms = startup_ms(binaries)
    rows.append(("startup (-i -c exit)", base_ms * 1e6, new_ms * 1e6, STARTUP_FLOOR_MS * 1e6))
    base_benches, new_benches = criterion_medians(base), criterion_medians(new)
    for name in sorted(new_benches):
        if name in base_benches:
            rows.append((name, base_benches[name], new_benches[name], 0))

    slower = []
    lines = ["| | main | PR | change |", "|---|---:|---:|---:|"]
    for name, before, after, floor in rows:
        change = (after - before) / before
        regressed = change > THRESHOLD and after - before > floor
        mark = " (slower)" if regressed else ""
        lines.append(f"| {name} | {readable(before)} | {readable(after)} | {change:+.1%}{mark} |")
        if regressed:
            slower.append(name)
    table = "\n".join(lines)
    print(table)
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a") as out:
            out.write("### Speed against main\n\n" + table + "\n")

    if not slower:
        return 0
    print(f"\nmore than {THRESHOLD:.0%} slower than main: {', '.join(slower)}", file=sys.stderr)
    if report_only:
        print("allowed by the slower-ok label", file=sys.stderr)
        return 0
    print("if it is on purpose, add the slower-ok label to the PR", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
