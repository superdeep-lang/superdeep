"""Recheck all previous proof roots, the Step 34 native fixture and original receipts."""
import argparse
from pathlib import Path
import os
import subprocess
import tempfile
from check_step29 import ROOT, check

if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--compiler", type=Path, default=ROOT / "target/release/deep")
    compiler = parser.parse_args().compiler.resolve()
    check(compiler, (
        "std/math.sd", "std/simd.sd", "tests/step30.sd",
        "std/thread.sd", "std/sync.sd", "std/ws.sd", "std/tty.sd",
        "std/fs.sd", "std/io.sd", "std/net.sd", "std/tls.sd", "std/http.sd", "tests/step31.sd",
        "tests/step32.sd", "std/gpu.sd", "tests/step33.sd", "bench/step33/https.sd",
        "examples/flagship/raytracer.sd", "examples/flagship/infer.sd",
        "examples/flagship/web_mcp.sd", "examples/flagship/tui.sd", "examples/flagship/sdu.sd",
        "tests/step34.sd",
    ))

    with tempfile.TemporaryDirectory(dir=ROOT / "build") as temp:
        for name in ("native", "llvm"):
            exe = Path(temp) / name
            flags = ["--strict-native"] if name == "native" else []
            result = subprocess.run([compiler, "build", "tests/step34.sd", "--backend=" + name,
                                     "--no-cache", *flags, "-o", exe], cwd=ROOT, check=True,
                                    stderr=subprocess.PIPE, env=dict(os.environ, SDEEP_INCREMENTAL_TRACE="1"))
            if name == "native" and b"direct objects=" not in result.stderr:
                raise SystemExit("Missing direct object trace")
            if subprocess.check_output([exe]) != b"step34 OK\n":
                raise SystemExit(f"Step 34 {name} sample mismatch")
    print("Step 34 strict native and LLVM executables passed")
