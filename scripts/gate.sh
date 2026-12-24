#!/usr/bin/env bash
# The checks a pull request passes before it is merged, run on this
# machine: what ci.yml runs, without GitHub Actions.
#
#   scripts/gate.sh            fmt, clippy, tests, API docs, cargo audit
#   scripts/gate.sh --fix      formats the code first instead of failing on it
#   scripts/gate.sh --bench    also compares the speed with main (builds main
#                              in a worktree; several minutes)
#
# Prints GATE OK and exits 0 when everything passes.
set -uo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
fix=false
bench=false
for arg in "$@"; do
    case "$arg" in
        --fix) fix=true ;;
        --bench) bench=true ;;
        -h | --help) sed -n '2,10p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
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
if cargo test -q --workspace >"$log" 2>&1; then
    grep -oE "[0-9]+ passed" "$log" | awk '{n += $1} END {print n " passed"}'
else
    grep -E "^(---- |thread |failures:|test result: FAILED|error)" -A4 "$log" | head -80
    failed+=(tests)
fi
rm -f "$log"

step "API docs"
RUSTDOCFLAGS="-D warnings" cargo doc -q -p hzksh-api --no-deps || failed+=(docs)

step "cargo audit"
if command -v cargo-audit >/dev/null 2>&1; then
    cargo audit -q || failed+=(audit)
else
    echo "cargo-audit is not installed: cargo install --locked cargo-audit"
    failed+=(audit)
fi

if $bench; then
    step "speed against main"
    base="$(mktemp -d)/main"
    git worktree add -q --detach "$base" main
    for side in "$base" "$root"; do
        (cd "$side" && cargo build -q --release --locked -p hzksh &&
            for run in r1 r2; do
                cargo bench -q --locked -p hzksh --bench interactive -- \
                    --save-baseline "$run" --warm-up-time 1 --measurement-time 3 >/dev/null 2>&1
            done) || failed+=(bench)
    done
    python3 scripts/bench-compare.py "$base" "$root" || failed+=(bench)
    git worktree remove --force "$base"
fi

if [ ${#failed[@]} -gt 0 ]; then
    echo "GATE FAIL: ${failed[*]}"
    exit 1
fi
echo "GATE OK"
