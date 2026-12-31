#!/bin/sh
# Install both compiler entry points from this checkout. No network or sudo.
set -eu

usage() {
    echo 'Usage: scripts/install.sh [--prefix DIR]  (default $PREFIX or $HOME/.local)'
}

case "${1-}" in
    --help|-h) usage; exit 0 ;;
    --prefix) [ "$#" -eq 2 ] || { usage >&2; exit 2; }; prefix=$2 ;;
    '') prefix=${PREFIX:-"$HOME/.local"} ;;
    *) usage >&2; exit 2 ;;
esac
[ -n "$prefix" ] || { usage >&2; exit 2; }
case "$prefix" in /*) ;; *) prefix=$PWD/$prefix ;; esac
case "$(uname -s)-$(uname -m)" in
    Linux-x86_64|Darwin-arm64) ;;
    *) echo "Supported hosts are Linux x86-64 and macOS arm64." >&2; exit 1 ;;
esac
for tool in cargo rustc clang install; do
    command -v "$tool" >/dev/null 2>&1 || { echo "Missing $tool" >&2; exit 1; }
done

root=$(CDPATH='' cd "$(dirname "$0")/.." && pwd)
target=${CARGO_TARGET_DIR:-"$root/target"}
case "$target" in /*) ;; *) target=$PWD/$target ;; esac
cd "$root"
# Preflight both destinations. Never execute a pre-existing program just to
# identify it. The help banner is embedded in current and earlier Superdeep binaries.
for name in deep superdeep; do
    dest=$prefix/bin/$name
    if [ ! -L "$dest" ]; then
        [ -e "$dest" ] || continue
        if [ -f "$dest" ] && LC_ALL=C grep -aFq 'deep (alias: superdeep)' "$dest"; then
            continue
        fi
    fi
    printf 'Refusing to replace %s. Use --prefix DIR for a separate installation.\n' "$dest" >&2
    exit 1
done
cargo build --release --locked --offline --bins --target-dir "$target"
mkdir -p "$prefix/bin"
for name in deep superdeep; do
    install -m 755 "$target/release/$name" "$prefix/bin/$name"
    "$prefix/bin/$name" --version
done
printf 'Installed both commands in %s/bin\n' "$prefix"
