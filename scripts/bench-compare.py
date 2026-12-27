#!/usr/bin/env python3
"""Compares the speed of two hzksh checkouts built side by side.

    bench-compare.py BASE_DIR NEW_DIR [--report-only] [--names BASE,NEW]

Each directory is a checkout where `cargo build --release -p hzksh` ran and
`cargo bench -p hzksh --bench interactive -- --save-baseline rN` ran one or
more times. Compared:

- startup: `hzksh -i -c exit` with a fresh HOME, both binaries in turns;
- every criterion benchmark: the best median of the saved runs;
- scripts: `hzksh -c true` and two loops, timed in turns, and the memory
  (peak RSS) of `hzksh -c true`, the median of the runs.

The peak RSS of `-c true` is almost all pages of the binary mapped from the
page cache, and the kernel maps the neighbours of each page touched when
they are cached: the same binary measures from 7.0 to 7.6 MiB from one run
to the next. The smallest of 15 runs moved by up to 8% between two
identical binaries; the median moves by about 1%.

Startup and scripts run copies of both binaries made side by side: the
binary the linker just wrote started up to 0.3 ms slower than a
byte-identical copy of it (how the file sits in the page cache), which made
a fresh build look slower than an old one.

Exits 1 when the new checkout is more than THRESHOLD slower in any of them
(SCRIPT_THRESHOLD for the scripts, which vary less; startups by more than
STARTUP_FLOOR_MS, below which it is noise), unless --report-only. Writes a
Markdown table to $GITHUB_STEP_SUMMARY.
"""

import json
import os
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

THRESHOLD = 0.30
SCRIPT_THRESHOLD = 0.10
STARTUP_RUNS = 60
STARTUP_FLOOR_MS = 0.5
SCRIPT_RUNS = 15
SCRIPTS = [
    ("script: -c true", "true"),
    ("script: for ((...)) loop, 200k turns", "for ((i=0;i<200000;i++)); do :; done"),
    ("script: while [ ] loop, 100k turns", "i=0; while [ $i -lt 100000 ]; do i=$((i+1)); done"),
]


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
    for home in homes:
        shutil.rmtree(home, ignore_errors=True)
    return [statistics.median(side) for side in times]


def run_measured(binary, script, env):
    """Seconds of `binary -c script`."""
    start = time.perf_counter()
    subprocess.run([binary, "-c", script], env=env, check=True,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    return time.perf_counter() - start


def peak_kib(binary, script, env):
    """Peak memory of `binary -c script`, from GNU time: a child of this
    Python would count the Python it was forked from."""
    with tempfile.NamedTemporaryFile("r") as out:
        subprocess.run(["/usr/bin/time", "-f", "%M", "-o", out.name, binary, "-c", script],
                       env=env, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        return int(out.read().strip().splitlines()[-1])


def script_rows(binaries):
    """(name, base, new, floor, threshold) rows for the scripts, in ns and KiB."""
    home = tempfile.mkdtemp()
    env = {"HOME": home, "PATH": os.environ.get("PATH", ""), "TERM": "dumb"}
    rows = []
    for name, script in SCRIPTS:
        times = [[] for _ in binaries]
        memory = [[] for _ in binaries]
        for _ in range(SCRIPT_RUNS):
            for index, binary in enumerate(binaries):
                times[index].append(run_measured(binary, script, env) * 1e9)
                if script == "true" and os.path.exists("/usr/bin/time"):
                    memory[index].append(peak_kib(binary, script, env))
        base, new = (statistics.median(side) for side in times)
        floor = STARTUP_FLOOR_MS * 1e6 if script == "true" else 0
        rows.append((name, base, new, floor, SCRIPT_THRESHOLD))
        if all(memory):
            base_kib, new_kib = (statistics.median(side) for side in memory)
            rows.append(("memory: -c true", base_kib * 1024, new_kib * 1024, 0, SCRIPT_THRESHOLD))
    shutil.rmtree(home, ignore_errors=True)
    return rows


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


def readable(ns, name=""):
    if name.startswith("memory"):
        return f"{ns / 1024 / 1024:.1f} MiB"
    for unit, size in (("ms", 1e6), ("µs", 1e3)):
        if ns >= size:
            return f"{ns / size:.2f} {unit}"
    return f"{ns:.1f} ns"


def main(args):
    report_only = "--report-only" in args
    args = [arg for arg in args if arg != "--report-only"]
    # Column titles: main and the PR in the CI, a release and this tree
    # in scripts/gate.sh.
    names = ["main", "PR"]
    if "--names" in args:
        at = args.index("--names")
        names = args[at + 1].split(",", 1)
        del args[at:at + 2]
    if len(args) != 2:
        print(__doc__.strip(), file=sys.stderr)
        return 2
    base, new = args
    rows = []  # (name, base ns, new ns, floor ns, threshold)
    copies = tempfile.mkdtemp()
    binaries = []
    for index, side in enumerate((base, new)):
        copy = Path(copies, f"hzksh-{index}")
        shutil.copy2(Path(side, "target", "release", "hzksh"), copy)
        binaries.append(str(copy))
    try:
        base_ms, new_ms = startup_ms(binaries)
        rows.append(("startup (-i -c exit)", base_ms * 1e6, new_ms * 1e6,
                     STARTUP_FLOOR_MS * 1e6, THRESHOLD))
        rows.extend(script_rows(binaries))
    finally:
        shutil.rmtree(copies, ignore_errors=True)
    base_benches, new_benches = criterion_medians(base), criterion_medians(new)
    for name in sorted(new_benches):
        if name in base_benches:
            rows.append((name, base_benches[name], new_benches[name], 0, THRESHOLD))

    slower = []
    lines = [f"| | {names[0]} | {names[1]} | change |", "|---|---:|---:|---:|"]
    for name, before, after, floor, threshold in rows:
        change = (after - before) / before
        regressed = change > threshold and after - before > floor
        mark = " (slower)" if regressed else ""
        lines.append(f"| {name} | {readable(before, name)} | {readable(after, name)} | {change:+.1%}{mark} |")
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
    print(f"\nslower or bigger than main: {', '.join(slower)}", file=sys.stderr)
    if report_only:
        print("allowed by the slower-ok label", file=sys.stderr)
        return 0
    print("if it is on purpose, add the slower-ok label to the PR", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
