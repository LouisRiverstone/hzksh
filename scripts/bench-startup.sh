#!/usr/bin/env bash
# Startup time of hzksh loading its rc files (`-i -c exit`). Other shells
# given as arguments are measured the same way, for comparison.
# Uses hyperfine when installed.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cargo build --release --quiet --manifest-path "$root/Cargo.toml"
shells=("$root/target/release/hzksh" "$@")

if command -v hyperfine >/dev/null; then
    exec hyperfine --warmup 3 -N "${shells[@]/%/ -i -c exit}"
fi

runs=30
for shell in "${shells[@]}"; do
    for _ in 1 2 3; do "$shell" -i -c exit >/dev/null 2>&1; done
    start=$(date +%s%N)
    for _ in $(seq "$runs"); do "$shell" -i -c exit >/dev/null 2>&1; done
    end=$(date +%s%N)
    printf '%-40s %8.2f ms\n' "$shell -i -c exit" "$(echo "($end - $start) / $runs / 1000000" | bc -l)"
done
