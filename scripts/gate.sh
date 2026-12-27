#!/usr/bin/env bash
# The checks a pull request passes before it is merged, run on this
# machine: what ci.yml runs, without GitHub Actions.
#
#   scripts/gate.sh             fmt, clippy, tests, API docs, the docs site
#                               (in target/site), cargo audit, and
#                               the speed and memory against the last release
#   scripts/gate.sh --fix       formats the code first instead of failing on it
#   scripts/gate.sh --slower-ok reports the speed without failing on it, for a
#                               change that is slower on purpose
#   scripts/gate.sh --no-bench  skips the speed check (while iterating; run the
#                               full gate before merging)
#
# The last release is built once in target/bench-base/<tag> and kept, so
# later runs only build this tree. Like the CI did, the check fails when
# something is more than 30% slower (10% for scripts and memory).
#
# Prints GATE OK and exits 0 when everything passes.
set -uo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
fix=false
bench=true
report_only=""
for arg in "$@"; do
    case "$arg" in
        --fix) fix=true ;;
        --bench) bench=true ;;
        --no-bench) bench=false ;;
        --slower-ok) report_only="--report-only" ;;
        -h | --help) sed -n '2,19p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "gate.sh: unknown option: $arg" >&2; exit 2 ;;
    esac
done

failed=()
step() { printf '\033[1;34m==>\033[0m %s\n' "$*"; }

step "fmt"
if $fix; then
    cargo fmt --all
elif ! cargo fmt --all --check >/dev/null; then
    echo "not formatted: run cargo fmt --all (or gate.sh --fix)"
    failed+=(fmt)
fi

step "clippy"
cargo clippy -q --workspace --all-targets -- -D warnings || failed+=(clippy)

step "tests"
log="$(mktemp)"
# Every test removes what it made in the temp dir (hzksh-testdir): what is
# new there after the tests is a leak.
tmp="${TMPDIR:-/tmp}"
tmp_before="$(ls -1d "$tmp"/hzksh-* 2>/dev/null | sort)"
# Tests run under a memory cap, compiled first without it: a test that
# makes the shell allocate without bound then fails alone instead of taking
# the whole machine (or the WSL VM) down with it. HZKSH_TEST_MEMORY in KiB.
# The cap is on written memory (-d), not address space (-v): glibc reserves
# 64 MB of address space per thread, so -v makes thread creation fail.
cap="${HZKSH_TEST_MEMORY:-4194304}"
if cargo test -q --workspace --no-run >"$log" 2>&1 &&
    (ulimit -d "$cap" && cargo test -q --workspace) >"$log" 2>&1; then
    grep -oE "[0-9]+ passed" "$log" | awk '{n += $1} END {print n " passed"}'
else
    grep -E "^(---- |thread |failures:|test result: FAILED|error)" -A4 "$log" | head -80
    failed+=(tests)
fi
rm -f "$log"
leaked="$(ls -1d "$tmp"/hzksh-* 2>/dev/null | sort | comm -13 <(printf '%s\n' "$tmp_before") -)"
if [ -n "$leaked" ]; then
    echo "the tests left $(printf '%s\n' "$leaked" | wc -l) folders in $tmp (use hzksh_testdir::TempDir):"
    printf '%s\n' "$leaked" | head -20
    failed+=(tmpdir)
fi

step "API docs"
RUSTDOCFLAGS="-D warnings" cargo doc -q -p hzksh-api --no-deps || failed+=(docs)

step "docs site"
site="$root/target/site"
if cargo run -q -p hzksh-docs -- "$site" && cargo run -q -p hzksh-docs -- man "$site/hzksh.1"; then
    if grep -l "{{" "$site"/*.html; then
        echo "unfilled {{slot}} in the pages above"
        failed+=(site)
    fi
    if command -v groff >/dev/null 2>&1 && [ -n "$(groff -man -ww -z -Tutf8 "$site/hzksh.1" 2>&1)" ]; then
        groff -man -ww -z -Tutf8 "$site/hzksh.1" 2>&1 | head -5
        failed+=(man)
    fi
else
    failed+=(site)
fi

step "cargo audit"
if command -v cargo-audit >/dev/null 2>&1; then
    cargo audit -q || failed+=(audit)
else
    echo "cargo-audit is not installed: cargo install --locked cargo-audit"
    failed+=(audit)
fi

if $bench; then
    tag="$(git describe --tags --abbrev=0 main 2>/dev/null)"
    step "speed and memory against $tag"
    base="$root/target/bench-base/$tag"
    if [ ! -x "$base/target/release/hzksh" ]; then
        echo "building $tag once in $base (kept for later runs)"
        [ -d "$base" ] || git worktree add -q --detach "$base" "$tag"
        (cd "$base" && cargo build -q --release --locked -p hzksh &&
            cargo bench -q --locked -p hzksh --bench interactive --no-run >/dev/null 2>&1) ||
            failed+=(bench)
    fi
    cargo build -q --release --locked -p hzksh || failed+=(bench)
    # Both sides render the prompt in this repository, in turns, so they
    # see the same noise.
    export HZKSH_BENCH_DIR="$root"
    for run in r1 r2; do
        for side in "$base" "$root"; do
            (cd "$side" && cargo bench -q --locked -p hzksh --bench interactive -- \
                --save-baseline "$run" --warm-up-time 1 --measurement-time 3 >/dev/null 2>&1) ||
                failed+=(bench)
        done
    done
    python3 scripts/bench-compare.py "$base" "$root" $report_only --names "$tag,this tree" ||
        failed+=(bench)
fi

if [ ${#failed[@]} -gt 0 ]; then
    echo "GATE FAIL: ${failed[*]}"
    exit 1
fi
echo "GATE OK"
