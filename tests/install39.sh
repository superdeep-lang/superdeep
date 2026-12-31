#!/bin/sh
# Optional argument is the previous release executable.
set -eu
prefix=$(mktemp -d)
trap 'rm -rf "$prefix"' EXIT
# A different tool may own "deep". Refuse the whole install before writing.
for name in deep superdeep; do
    other="$prefix/conflict-$name"
    mkdir -p "$other/bin"
    printf 'unrelated\n' >"$other/bin/$name"
    if sh scripts/install.sh --prefix "$other" 2>"$other/error"; then
        echo "Unexpected replacement of $name" >&2
        exit 1
    fi
    grep -Fq 'Refusing to replace' "$other/error"
    test "$(cat "$other/bin/$name")" = unrelated
    test "$(ls -A "$other/bin")" = "$name"
done
mkdir -p "$prefix/linked/bin"
ln -s missing "$prefix/linked/bin/deep"
if sh scripts/install.sh --prefix "$prefix/linked" 2>"$prefix/linked/error"; then
    echo "Unexpected replacement of symlink" >&2
    exit 1
fi
test -L "$prefix/linked/bin/deep"
test ! -e "$prefix/linked/bin/missing"
probe() {
    sh scripts/install.sh --prefix "$prefix"
    for name in deep superdeep; do
        cmp "target/release/$name" "$prefix/bin/$name"
        test "$("$prefix/bin/$name" --version)" = "deep 0.1.0-alpha.1"
        python3 -B tests/step39.py "$prefix/bin/$name"
    done
}
probe
test ! -e "$prefix/bin/sdeep"
if [ "$#" = 1 ]; then
    for name in deep superdeep; do
        install -m755 "$1" "$prefix/bin/$name"
        "$prefix/bin/$name" --version
    done
    probe
fi
