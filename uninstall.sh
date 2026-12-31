#!/bin/sh
# Remove an apanel installation made by install.sh.
# Usage: ./uninstall.sh [--prefix DIR] [--purge] [--yes] [--help]
set -eu

usage() {
    cat <<USAGE
Usage: ./uninstall.sh [OPTIONS]

  --prefix DIR   Prefix used at install time (default: /usr/local)
  --purge        Also delete the config directory, INCLUDING your own layouts
  -y, --yes      Do not ask for confirmation when purging
  -h, --help     Show this help
USAGE
}

die() { echo "error: $*" >&2; exit 1; }

prefix="${PREFIX:-/usr/local}"
purge=0
yes=0
while [ $# -gt 0 ]; do
    case "$1" in
        --prefix) [ $# -ge 2 ] || die "--prefix needs a directory"; prefix="$2"; shift ;;
        --prefix=*) prefix="${1#*=}" ;;
        --purge) purge=1 ;;
        -y|--yes) yes=1 ;;
        -h|--help) usage; exit 0 ;;
        *) die "unknown option: $1 (see --help)" ;;
    esac
    shift
done
[ -n "$prefix" ] || die "prefix must not be empty"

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

for f in "$prefix/bin/apanel" "$prefix/share/man/man1/apanel.1"; do
    if [ -e "$f" ] || [ -L "$f" ]; then
        $SUDO rm -f "$f"
        echo "removed $f"
    else
        echo "not found: $f"
    fi
done

# a copy left in the earlier default location
if [ "$prefix" != "$HOME/.local" ]; then
    for f in "$HOME/.local/bin/apanel" "$HOME/.local/share/man/man1/apanel.1"; do
        if [ -f "$f" ]; then rm -f "$f"; echo "removed old copy $f"; fi
    done
fi

config="${XDG_CONFIG_HOME:-$HOME/.config}/apanel"
if [ "$purge" -eq 1 ] && [ -d "$config" ]; then
    if [ "$yes" -ne 1 ]; then
        printf 'Delete %s and everything in it? [y/N] ' "$config"
        read -r answer || answer=""
        case "$answer" in
            y|Y|yes) ;;
            *) echo "kept $config"; exit 0 ;;
        esac
    fi
    rm -rf "$config"
    echo "removed $config"
elif [ -d "$config" ]; then
    echo "kept your layouts in $config (use --purge to delete them)"
fi
