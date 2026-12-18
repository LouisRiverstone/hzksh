#!/bin/sh
# Installs the latest hzksh release.
#
#   curl -fsSL https://raw.githubusercontent.com/LouisRiverstone/hzksh/main/install.sh | sh
#
# On Alpine there is no curl by default; wget works the same:
#
#   wget -qO- https://raw.githubusercontent.com/LouisRiverstone/hzksh/main/install.sh | sh
#
# On Debian/Ubuntu, Fedora/RHEL/openSUSE, Arch and Alpine it installs the
# distro package (which also lists hzksh in /etc/shells); anywhere else
# (macOS included), or with --binary, the binary goes to ~/.local/bin and
# its manual page to ~/.local/share/man/man1.
#
# Options:
#   --binary           install the static binary even where a package exists
#   --from DIR         install from release files already in DIR (offline):
#                      SHA256SUMS and the package or archive for this system
#
# Environment:
#   HZKSH_VERSION      version to install (default: the latest release)
#   HZKSH_INSTALL_DIR  where --binary puts hzksh (default: ~/.local/bin)
#   HZKSH_MAN_DIR      where --binary puts hzksh.1 (default: ~/.local/share/man/man1)
set -eu

REPO="LouisRiverstone/hzksh"
mode=auto
from=""
while [ $# -gt 0 ]; do
    case "$1" in
        --binary) mode=binary ;;
        --from)
            [ $# -ge 2 ] || { echo "install.sh: --from needs a directory" >&2; exit 2; }
            from="$2"
            shift
            ;;
        --from=*) from="${1#--from=}" ;;
        -h | --help)
            sed -n '2,23p' "$0" 2>/dev/null | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        *)
            echo "install.sh: unknown option: $1" >&2
            exit 2
            ;;
    esac
    shift
done

say() { printf '\033[1;34m==>\033[0m %s\n' "$*"; }
fail() {
    printf '\033[1;31merror:\033[0m %s\n' "$*" >&2
    exit 1
}

need() { command -v "$1" >/dev/null 2>&1 || fail "$1 is required"; }
need uname
need tar

case "$(uname -s)" in
    Linux) os=linux ;;
    Darwin) os=macos mode=binary ;;
    *) fail "only Linux and macOS are supported (got $(uname -s))" ;;
esac

case "$(uname -m)" in
    x86_64 | amd64) arch=x86_64 ;;
    aarch64 | arm64) arch=aarch64 ;;
    *) fail "unsupported CPU: $(uname -m)" ;;
esac

# `gh`, when logged in, can also reach private releases.
use_gh=false
if command -v gh >/dev/null 2>&1 && gh auth status >/dev/null 2>&1; then
    use_gh=true
fi

# fetch URL FILE, where FILE "-" is stdout: curl, or the wget that busybox
# (Alpine) ships.
fetch() {
    if command -v curl >/dev/null 2>&1; then
        if [ "$2" = - ]; then curl -fsSL "$1"; else curl -fsSL -o "$2" "$1"; fi
        return
    fi
    command -v wget >/dev/null 2>&1 || fail "curl or wget is required"
    wget -q -O "$2" "$1"
}

latest_tag() {
    if $use_gh; then
        gh release view -R "$REPO" --json tagName -q .tagName
        return
    fi
    fetch "https://api.github.com/repos/$REPO/releases/latest" - |
        sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' | head -n 1
}

download() { # asset, destination directory
    if [ -n "$from" ]; then
        [ -f "$from/$1" ] || fail "$1 is not in $from"
        cp "$from/$1" "$2/$1"
        return
    fi
    if $use_gh; then
        gh release download "$tag" -R "$REPO" -p "$1" -D "$2" --clobber
        return
    fi
    fetch "https://github.com/$REPO/releases/download/$tag/$1" "$2/$1"
}

# The version of the release files in --from: SHA256SUMS lists them all.
from_version() {
    [ -f "$from/SHA256SUMS" ] || fail "SHA256SUMS is not in $from"
    sed -n 's/.* hzksh-\([0-9][0-9.]*\)-x86_64-unknown-linux-gnu\.tar\.gz$/\1/p' \
        "$from/SHA256SUMS" | head -n 1
}

if [ -n "${HZKSH_VERSION:-}" ]; then
    tag="v${HZKSH_VERSION#v}"
elif [ -n "$from" ]; then
    tag="v$(from_version)"
    [ "$tag" != v ] || fail "no hzksh release files listed in $from/SHA256SUMS"
else
    tag="$(latest_tag)" || true
    [ -n "$tag" ] || fail "could not find the latest release of $REPO"
fi
version="${tag#v}"

sudo=""
if [ "$(id -u)" -ne 0 ]; then
    # Alpine and the BSD-minded set up doas instead of sudo.
    if command -v sudo >/dev/null 2>&1; then
        sudo="sudo"
    elif command -v doas >/dev/null 2>&1; then
        sudo="doas"
    fi
fi

family=""
if [ "$mode" = auto ] && [ -r /etc/os-release ]; then
    # shellcheck disable=SC1091
    . /etc/os-release
    for id in ${ID:-} ${ID_LIKE:-}; do
        case "$id" in
            debian | ubuntu) family=deb ;;
            fedora | rhel | centos | suse | opensuse) family=rpm ;;
            arch) family=arch ;;
            alpine) family=apk ;;
            *) continue ;;
        esac
        break
    done
fi

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# macOS has shasum instead of sha256sum; busybox's sha256sum has no
# --quiet, so the "OK" lines go to /dev/null instead.
sha256_check() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum -c - >/dev/null
    else
        shasum -a 256 -c - >/dev/null
    fi
}

verify() { # asset
    download SHA256SUMS "$tmp"
    (cd "$tmp" && grep " $1\$" SHA256SUMS | sha256_check) ||
        fail "checksum mismatch for $1"
}

case "$family" in
    deb)
        deb_arch=amd64
        [ "$arch" = aarch64 ] && deb_arch=arm64
        asset="hzksh_${version}-1_${deb_arch}.deb"
        say "Downloading $asset"
        download "$asset" "$tmp"
        verify "$asset"
        say "Installing with apt"
        $sudo apt-get install -y "$tmp/$asset"
        ;;
    rpm)
        asset="hzksh-${version}-1.${arch}.rpm"
        say "Downloading $asset"
        download "$asset" "$tmp"
        verify "$asset"
        if command -v dnf >/dev/null 2>&1; then
            say "Installing with dnf"
            $sudo dnf install -y "$tmp/$asset"
        elif command -v zypper >/dev/null 2>&1; then
            say "Installing with zypper"
            $sudo zypper --non-interactive install --allow-unsigned-rpm "$tmp/$asset"
        else
            say "Installing with rpm"
            $sudo rpm -U --replacepkgs "$tmp/$asset"
        fi
        ;;
    arch)
        asset="hzksh-${version}-1-${arch}.pkg.tar.zst"
        say "Downloading $asset"
        download "$asset" "$tmp"
        verify "$asset"
        say "Installing with pacman"
        $sudo pacman -U --noconfirm "$tmp/$asset"
        ;;
    apk)
        asset="hzksh-${version}-r1.${arch}.apk"
        say "Downloading $asset"
        download "$asset" "$tmp"
        verify "$asset"
        say "Installing with apk"
        # The package carries no apk signature; its SHA256 was checked above.
        $sudo apk add --allow-untrusted "$tmp/$asset"
        ;;
    *)
        target="${arch}-unknown-linux-musl"
        [ "$os" = macos ] && target="${arch}-apple-darwin"
        asset="hzksh-${version}-${target}.tar.gz"
        dir="${HZKSH_INSTALL_DIR:-$HOME/.local/bin}"
        say "Downloading $asset"
        download "$asset" "$tmp"
        verify "$asset"
        tar -xzf "$tmp/$asset" -C "$tmp"
        mkdir -p "$dir"
        # Copy next to the target, then rename: a running hzksh is never
        # left with a half-written binary.
        cp "$tmp/hzksh-${version}-${target}/hzksh" "$dir/.hzksh.new"
        chmod 755 "$dir/.hzksh.new"
        mv -f "$dir/.hzksh.new" "$dir/hzksh"
        say "Installed $dir/hzksh"
        page="$tmp/hzksh-${version}-${target}/hzksh.1"
        if [ -f "$page" ]; then
            man_dir="${HZKSH_MAN_DIR:-$HOME/.local/share/man/man1}"
            mkdir -p "$man_dir"
            cp "$page" "$man_dir/hzksh.1"
            say "Installed the manual: man hzksh"
        fi
        case ":$PATH:" in
            *":$dir:"*) ;;
            *) say "Add $dir to your PATH to run hzksh" ;;
        esac
        ;;
esac

bin="$(command -v hzksh 2>/dev/null || echo "${dir:-/usr/bin}/hzksh")"
say "hzksh $version is installed"
current="${SHELL:-}"
if command -v getent >/dev/null 2>&1; then
    current="$(getent passwd "$(id -un)" | cut -d: -f7)"
fi
if [ "$current" = "$bin" ]; then
    exit 0
fi
# Asked on the terminal (stdin is the download when piped into sh), and
# never during `hzksh update`.
if [ -z "${HZKSH_NO_PROMPT:-}" ] && [ -t 2 ] && { : </dev/tty; } 2>/dev/null; then
    printf 'Make hzksh your login shell? [y/N] ' >/dev/tty
    answer=""
    read -r answer </dev/tty || answer=""
    case "$answer" in
        [yY]*) "$bin" set-default && exit 0 ;;
    esac
fi
say "To make it your login shell later: $bin set-default"
