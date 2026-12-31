#!/bin/sh
# Build apanel and install it. Do not use sudo; it is asked for when needed.
# Usage: ./install.sh [--prefix DIR] [--with-examples] [--help]
set -eu

usage() {
    cat <<USAGE
Usage: ./install.sh [OPTIONS]

  --prefix DIR      Install under DIR (default: /usr/local)
  --with-examples   Also copy the example layouts into the config directory.
                    Existing files are never overwritten.
  -h, --help        Show this help
USAGE
}

die() { echo "error: $*" >&2; exit 1; }

prefix="${PREFIX:-/usr/local}"
examples=0
while [ $# -gt 0 ]; do
    case "$1" in
        --prefix) [ $# -ge 2 ] || die "--prefix needs a directory"; prefix="$2"; shift ;;
        --prefix=*) prefix="${1#*=}" ;;
        --with-examples) examples=1 ;;
        -h|--help) usage; exit 0 ;;
        *) die "unknown option: $1 (see --help)" ;;
    esac
    shift
done
[ -n "$prefix" ] || die "prefix must not be empty"
# Make a relative prefix absolute before changing directory.
case "$prefix" in /*) ;; *) prefix="$PWD/$prefix" ;; esac

# Under sudo, cargo may be missing and your config would go to root's home.
if [ "$(id -u)" -eq 0 ] && [ -n "${SUDO_USER:-}" ]; then
    die "run this without sudo; it asks for sudo itself when $prefix needs it"
fi

# sudo only if the nearest existing folder on the way there is not ours to write
SUDO=""
for dir in "$prefix/bin" "$prefix/share/man/man1"; do
    while [ ! -e "$dir" ]; do dir="$(dirname "$dir")"; done
    [ -w "$dir" ] || SUDO="sudo"
done

cd "$(dirname "$0")"

# Check everything up front so the failure message is readable.
missing=""
command -v cargo >/dev/null 2>&1 || missing="$missing cargo(Rust)"
command -v cc >/dev/null 2>&1 || missing="$missing C-compiler"
command -v pkg-config >/dev/null 2>&1 || missing="$missing pkg-config"
if command -v pkg-config >/dev/null 2>&1 && ! pkg-config --exists xkbcommon; then
    missing="$missing libxkbcommon-dev"
fi
if [ -n "$missing" ]; then
    echo "error: missing requirements:$missing" >&2
    echo "  Debian/Ubuntu: sudo apt install build-essential pkg-config libxkbcommon-dev" >&2
    echo "  Fedora:        sudo dnf install gcc pkgconf-pkg-config libxkbcommon-devel" >&2
    echo "  Arch:          sudo pacman -S base-devel libxkbcommon" >&2
    echo "  Rust:          https://rustup.rs" >&2
    exit 1
fi

echo "Building apanel (release)..."
cargo build --release --locked
bin="${CARGO_TARGET_DIR:-target}/release/apanel"
[ -x "$bin" ] || die "build finished but $bin was not found"

$SUDO mkdir -p "$prefix/bin" "$prefix/share/man/man1"
# Remove first: overwriting a running binary in place fails with "text file busy".
$SUDO rm -f "$prefix/bin/apanel"
$SUDO cp "$bin" "$prefix/bin/apanel"
$SUDO chmod 755 "$prefix/bin/apanel"
$SUDO cp man/apanel.1 "$prefix/share/man/man1/apanel.1"
$SUDO chmod 644 "$prefix/share/man/man1/apanel.1"
echo "Installed $prefix/bin/apanel"

# The earlier default location usually comes first in PATH and would win.
old="$HOME/.local"
if [ "$prefix" != "$old" ]; then
    for f in "$old/bin/apanel" "$old/share/man/man1/apanel.1"; do
        if [ -f "$f" ]; then rm -f "$f"; echo "removed old copy $f"; fi
    done
fi

if [ "$examples" -eq 1 ]; then
    config="${XDG_CONFIG_HOME:-$HOME/.config}/apanel"
    mkdir -p "$config"
    for f in examples/*.tsx examples/apanel.d.ts examples/tsconfig.json; do
        dest="$config/$(basename "$f")"
        if [ -e "$dest" ]; then
            echo "  kept existing $dest"
        else
            cp "$f" "$dest"
            echo "  copied $dest"
        fi
    done
fi

case ":$PATH:" in
    *":$prefix/bin:"*) ;;
    *) echo "note: add it to your PATH:  export PATH=\"$prefix/bin:\$PATH\"" ;;
esac
echo "Done. Try:  apanel --help"
