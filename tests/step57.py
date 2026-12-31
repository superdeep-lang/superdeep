"""Exercise all native flagship applications and compare decoded release outputs."""
import sys
import subprocess as sp
import tempfile
from pathlib import Path
from step54 import compare


def test(compiler, work):
    for name in ("web_mcp", "tui", "sdu", "infer", "raytracer", "https", "gpu"):
        src = {"gpu": "tests/step33.sd", "https": "bench/step33/https.sd"}.get(
            name, f"examples/flagship/{name}.sd")
        sp.run([compiler, "build", src, "--fast", "--strict-native", "--no-cache",
                "-o", work/name], timeout=180, check=True)
    sp.run([sys.executable, "-B", "tests/step33.py", work], timeout=210, check=True)
    sys.path.insert(0, str(Path("bench/step33").resolve()))
    from oracles import equivalent, pixels
    from weights import model
    (work/"weights.sdq").write_bytes(model())
    for name in ("raytracer", "infer"):
        sp.run([compiler, "build", f"examples/flagship/{name}.sd", "--release", "--no-cache",
                "-o", work/(name+"-llvm")], timeout=180, check=True)
    for suffix in ("", "-llvm"):
        sp.run([work/("raytracer"+suffix), "image"+suffix+".png"], cwd=work, timeout=90, check=True)
    assert pixels((work/"image.png").read_bytes()) == pixels((work/"image-llvm.png").read_bytes())
    equivalent(*(sp.check_output([work/app], cwd=work, timeout=90) for app in ("infer", "infer-llvm")))
    p = work/"window.sd"
    p.write_text("""
import std.simd
import std.math
fn main(){
    var v=Vec[f32]()
    for i in 0..9 { push(inout v, f32(i)) }
    let x=f32x8.load(v,parse_int(arg(0)))
    let y=simd.fma(x,x,x)
    simd.store(inout v,1,y)
    println(int(math.f32_to_bits(simd.hsum(y))),int(v[8]))
}
""")
    cases = compare(compiler, work, p, [([i], b"") for i in ("1","2","-1")])
    assert all(code != 0 and b"SIMD index out of bounds" in err for code, _, err in cases[1:])
    print("Decoded native pixels and inference match release. Vector window checks passed.")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        test(Path(sys.argv[1]).resolve(), Path(tmp))
