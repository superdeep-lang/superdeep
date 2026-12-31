#!/bin/bash
# Run from a clean, full Git checkout using the reviewed release SHA.
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ "$(uname -sm)" != "Darwin arm64" ]]; then
    echo 'Run in a native arm64 shell on Apple Silicon.' >&2
    exit 2
fi
expected="${1:?Pass the expected full Git revision}"
[[ "$(git rev-parse HEAD)" == "$expected" && -z "$(git status --porcelain)" ]] || {
    echo 'Expected a clean checkout at the supplied revision.' >&2
    exit 2
}
umask 077
mkdir -p build
out="$(mktemp -d "$PWD/build/apple.XXXXXXXX")"
echo "Evidence directory $out"
exec > >(tee "$out/session.log") 2>&1
trap 'echo "Stopped at line $LINENO. Evidence remains in $out."' ERR
sw_vers
uname -sm
xcrun --show-sdk-version
python3 --version
export PATH="$PWD/target/release:$PATH"
python3 -B scripts/check-candidate.py "$expected" "$out/portable"
sd="$PWD/target/release/deep"
for mode in debug fast release; do
    case "$mode" in
        debug) "$sd" build tests/step33.sd -o "$out/check-$mode" ;;
        *) "$sd" build tests/step33.sd "--$mode" -o "$out/check-$mode" ;;
    esac
    "$out/check-$mode" cpu
    /usr/bin/leaks --atExit -- "$out/check-$mode" metal bench/step33/custom.metal
done
"$sd" build bench/step37/matrix.sd --release -o "$out/matrix"
"$out/matrix" cpu
"$out/matrix" metal hardware
for app in raytracer infer; do
    "$sd" build "examples/flagship/$app.sd" --release -o "$out/$app"
done
python3 -B bench/step33/weights.py "$out/weights.sdq"
"$out/raytracer" "$out/cpu.png"
"$out/raytracer" "$out/metal.png" --gpu metal
"$out/infer" "$out/weights.sdq" >"$out/cpu.txt"
"$out/infer" "$out/weights.sdq" --gpu metal >"$out/metal.txt"
PYTHONPATH=bench/step33 python3 -B - "$out" <<'PY'
import sys
from pathlib import Path
from oracles import pixels, equivalent
d = Path(sys.argv[1])
if not __debug__ or pixels((d/"cpu.png").read_bytes()) != pixels((d/"metal.png").read_bytes()):
    raise SystemExit("Pixel comparison failed")
print("Maximum probability difference", equivalent((d/"cpu.txt").read_bytes(), (d/"metal.txt").read_bytes()))
PY
/usr/bin/leaks --atExit -- "$out/raytracer" "$out/leaks.png" --gpu metal
/usr/bin/leaks --atExit -- "$out/infer" "$out/weights.sdq" --gpu metal
[[ "$(git rev-parse HEAD)" == "$expected" && -z "$(git status --porcelain)" ]]
echo "$expected" >"$out/apple-passed.txt"
echo "Apple checks passed for $expected. Inspect the logs in $out."
