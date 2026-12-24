#!/usr/bin/env bash
# Builds a release on this machine, the files release.yml publishes for
# Linux, without GitHub Actions:
#
#   scripts/release.sh             build and check into dist/; publishes nothing
#   scripts/release.sh --publish   then create the GitHub release vX.Y.Z
#                                  (HEAD must be tagged vX.Y.Z and pushed)
#
# Files: hzksh-X.Y.Z-<target>.tar.gz for x86_64 and aarch64, glibc 2.28+
# and static musl, each with hzksh.1; .deb, .rpm and Arch packages (glibc
# build) and .apk (musl build); PKGBUILD, hzksh.install, install.sh;
# SHA256SUMS and its minisign signature SHA256SUMS.minisig. macOS builds
# need a Mac and are left out.
#
# Needs: cargo-zigbuild and zig (cross builds), nfpm (packages), groff,
# envsubst, and minisign or rsign with the release key
# (HZKSH_SIGNING_KEY, default ~/.config/hzksh-release/minisign.key).
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
publish=false
case "${1:-}" in
    "") ;;
    --publish) publish=true ;;
    -h | --help) sed -n '2,18p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "release.sh: unknown option: $1" >&2; exit 2 ;;
esac

say() { printf '\033[1;34m==>\033[0m %s\n' "$*"; }
fail() { printf '\033[1;31merror:\033[0m %s\n' "$*" >&2; exit 1; }

missing=()
for tool in cargo-zigbuild zig nfpm groff envsubst; do
    command -v "$tool" >/dev/null 2>&1 || missing+=("$tool")
done
signer=""
command -v minisign >/dev/null 2>&1 && signer=minisign
[ -z "$signer" ] && command -v rsign >/dev/null 2>&1 && signer=rsign
[ -n "$signer" ] || missing+=("minisign or rsign")
if [ ${#missing[@]} -gt 0 ]; then
    fail "missing: ${missing[*]}
  cargo install --locked cargo-zigbuild rsign2
  zig 0.13.0 from https://ziglang.org/download/ and nfpm from https://github.com/goreleaser/nfpm/releases"
fi
key="${HZKSH_SIGNING_KEY:-$HOME/.config/hzksh-release/minisign.key}"
[ -f "$key" ] || fail "no signing key at $key (set HZKSH_SIGNING_KEY)"

version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)"
tag="v$version"
# The README's install commands name this version.
readme_status=0
scripts/bump.sh --readme "$version" || readme_status=$?
case "$readme_status" in
    0) ;;
    3) $publish && fail "README.md named another version and now names $version: commit it first" ;;
    *) fail "scripts/bump.sh --readme $version failed" ;;
esac
if $publish; then
    [ -z "$(git status --porcelain)" ] || fail "the working tree has changes"
    [ "$(git rev-parse "$tag^{commit}" 2>/dev/null)" = "$(git rev-parse HEAD)" ] ||
        fail "HEAD is not tagged $tag"
    git ls-remote --exit-code --tags origin "$tag" >/dev/null || fail "$tag is not pushed"
    ! gh release view "$tag" >/dev/null 2>&1 || fail "release $tag already exists"
fi

dist="$root/dist"
rm -rf "$dist"
mkdir -p "$dist"

say "Manual page and documentation"
cargo run --locked -q -p hzksh-docs -- man "$dist/hzksh.1"
[ -z "$(groff -man -ww -z -Tutf8 "$dist/hzksh.1" 2>&1)" ] || fail "groff warns about hzksh.1"
cargo run --locked -q -p hzksh-docs -- "$dist/html"

targets=(
    "x86_64-unknown-linux-gnu x86_64-unknown-linux-gnu.2.28"
    "aarch64-unknown-linux-gnu aarch64-unknown-linux-gnu.2.28"
    "x86_64-unknown-linux-musl x86_64-unknown-linux-musl"
    "aarch64-unknown-linux-musl aarch64-unknown-linux-musl"
)
for pair in "${targets[@]}"; do
    read -r target zig_target <<<"$pair"
    say "Building $target"
    cargo zigbuild -q --release --locked -p hzksh --target "$zig_target"
    name="hzksh-$version-$target"
    mkdir -p "$dist/$name"
    cp "target/$target/release/hzksh" LICENSE README.md "$dist/hzksh.1" "$dist/$name/"
    cp -r "$dist/html" "$dist/$name/html"
    tar -C "$dist" -czf "$dist/$name.tar.gz" "$name"
done

# The x86_64 builds run here: a broken link or a missing symbol shows now.
for libc in gnu musl; do
    out="$("$dist/hzksh-$version-x86_64-unknown-linux-$libc/hzksh" -c 'echo "runs $((6 * 7))"')"
    [ "$out" = "runs 42" ] || fail "the x86_64 $libc build does not run: $out"
done

say "Packages"
packages() { # libc, formats...
    local libc="$1"; shift
    for target in x86_64 aarch64; do
        local dir="dist/hzksh-$version-$target-unknown-linux-$libc"
        export VERSION="$version" BINARY="$dir/hzksh" MANPAGE="$dir/hzksh.1.gz" HTML="$dir/html"
        gzip -9n -c "$dir/hzksh.1" >"$MANPAGE"
        export ARCH=amd64
        [ "$target" = aarch64 ] && ARCH=arm64
        # nfpm does not expand variables in file paths: fill them in first.
        envsubst '$VERSION $ARCH $BINARY $MANPAGE $HTML' <packaging/nfpm.yaml >"$dist/nfpm.yaml"
        for format in "$@"; do
            case "$format" in
                deb) file="hzksh_${version}-1_${ARCH}.deb" ;;
                rpm) file="hzksh-${version}-1.${target}.rpm" ;;
                archlinux) file="hzksh-${version}-1-${target}.pkg.tar.zst" ;;
                apk) file="hzksh-${version}-r1.${target}.apk" ;;
            esac
            nfpm package -f "$dist/nfpm.yaml" -p "$format" -t "dist/$file" >/dev/null
        done
    done
}
packages gnu deb rpm archlinux
# Alpine is musl-based: its package carries the static build.
packages musl apk
rm -f "$dist/nfpm.yaml"
for dir in "$dist"/hzksh-"$version"-*/; do rm -rf "$dir"; done
rm -rf "$dist/hzksh.1" "$dist/html"

cp packaging/arch/hzksh.install install.sh "$dist/"
sha() { sha256sum "$1" | cut -d' ' -f1; }
sed -e "s/@VERSION@/$version/" \
    -e "s/@SHA_X86_64@/$(sha "$dist/hzksh-$version-x86_64-unknown-linux-gnu.tar.gz")/" \
    -e "s/@SHA_AARCH64@/$(sha "$dist/hzksh-$version-aarch64-unknown-linux-gnu.tar.gz")/" \
    packaging/arch/PKGBUILD >"$dist/PKGBUILD"
(cd "$dist" && sha256sum -- * >SHA256SUMS)

say "Signing SHA256SUMS"
comment="hzksh $version"
case "$signer" in
    minisign) minisign -S -s "$key" -t "$comment" -x "$dist/SHA256SUMS.minisig" -m "$dist/SHA256SUMS" ;;
    rsign) rsign sign -W -s "$key" -t "$comment" -x "$dist/SHA256SUMS.minisig" "$dist/SHA256SUMS" >/dev/null ;;
esac
public="$(sed -n 2p packaging/minisign.pub)"
case "$signer" in
    minisign) minisign -Vq -P "$public" -x "$dist/SHA256SUMS.minisig" -m "$dist/SHA256SUMS" ;;
    rsign) rsign verify -q -P "$public" -x "$dist/SHA256SUMS.minisig" "$dist/SHA256SUMS" ;;
esac || fail "the signature does not match packaging/minisign.pub: wrong key?"

# install.sh from these files, the way a user installs a release.
say "Checking install.sh --from dist"
check="$(mktemp -d)"
trap 'rm -rf "$check"' EXIT
HOME="$check" HZKSH_NO_PROMPT=1 HZKSH_REQUIRE_SIGNATURE=1 HZKSH_INSTALL_DIR="$check/bin" \
    HZKSH_MAN_DIR="$check/man" sh install.sh --binary --from "$dist" >/dev/null
[ "$("$check/bin/hzksh" --version)" = "hzksh $version" ] || fail "install.sh --from did not install $version"

ls -l "$dist"
if ! $publish; then
    say "Built $tag in dist/; scripts/release.sh --publish creates the release"
    exit 0
fi
say "Publishing $tag"
notes="$(mktemp)"
scripts/release-notes.sh "$(git describe --tags --abbrev=0 "$tag^")" "$tag" >"$notes"
gh release create "$tag" "$dist"/* --title "hzksh $version" --notes-file "$notes"
rm -f "$notes"
