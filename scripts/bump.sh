#!/usr/bin/env bash
# bump.sh VERSION: starts the release of VERSION (1.2.3). It sets the
# workspace version in Cargo.toml and Cargo.lock and the version in the
# README's install commands; commit the result as "chore: release VERSION".
#
# bump.sh --readme VERSION: only the README, as scripts/release.sh runs it.
# Exits 0 when the README already named VERSION, 3 after changing it.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
readme_only=false
if [ "${1:-}" = "--readme" ]; then
    readme_only=true
    shift
fi
version="${1:-}"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || {
    echo "usage: scripts/bump.sh [--readme] X.Y.Z" >&2
    exit 2
}

# The install lines name the version in package file names and in
# HZKSH_VERSION=; any other version in the README is left alone.
readme() {
    local before after
    before="$(cat README.md)"
    sed -E -i \
        -e "s/(hzksh[_-])[0-9]+\.[0-9]+\.[0-9]+(-1|-r1)/\1$version\2/g" \
        -e "s/(HZKSH_VERSION=)[0-9]+\.[0-9]+\.[0-9]+/\1$version/g" \
        -e "s/^(hzksh )[0-9]+\.[0-9]+\.[0-9]+( is available)/\1$version\2/" \
        README.md
    after="$(cat README.md)"
    [ "$before" = "$after" ]
}

if $readme_only; then
    readme && exit 0
    echo "README.md now names $version"
    exit 3
fi
sed -E -i "0,/^version = \"[^\"]*\"/s//version = \"$version\"/" Cargo.toml
cargo update -q --workspace --offline 2>/dev/null || cargo update -q --workspace
readme || true
git --no-pager diff --stat
