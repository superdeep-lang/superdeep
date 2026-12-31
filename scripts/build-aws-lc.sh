#!/bin/sh
# Build a separate, opt-in Linux provider from a clean, pinned AWS-LC checkout.
set -eu
if [ "$#" != 3 ]; then
    echo "usage: $0 AWS_LC_SOURCE EMPTY_BUILD_DIR OUTPUT.so" >&2
    exit 2
fi
src=$1
build=$2
out=$3
root=$(CDPATH='' cd "$(dirname "$0")/.." && pwd)
test "$(uname -s)" = Linux
test "$(git -C "$src" rev-parse HEAD)" = 99ba05918ab9a80159d7404f8aefc2c21fb668ed
test -z "$(git -C "$src" status --porcelain)"
test ! -e "$out"
mkdir "$build"
cmake -S "$src" -B "$build" -GNinja -DCMAKE_BUILD_TYPE=Release \
    -DBUILD_TESTING=OFF -DBUILD_TOOL=OFF -DBUILD_SHARED_LIBS=OFF \
    -DCMAKE_POSITION_INDEPENDENT_CODE=ON
cmake --build "$build" --target ssl -j4
gcc -std=c11 -O2 -Wall -Wextra -Werror -fPIC -fvisibility=hidden \
    -I"$src/include" -shared "$root/providers/aws_lc.c" \
    "$build/ssl/libssl.a" "$build/crypto/libcrypto.a" \
    -Wl,--exclude-libs,ALL,-z,defs,-z,now,-z,relro -pthread -ldl -o "$out"
test "$(nm -D --defined-only "$out" | awk '{print $3}')" = sdeep_aws_lc_v1
sha256sum "$out"
