"""Step 37 cumulative proof, receipt and strict native gates."""
import argparse
import json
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
        "std/explore.sd", "std/sim.sd", "tests/step35.sd", "std/mcp.sd",
        "tests/step36.sd", "examples/orders/reserve.sd", "examples/orders/retry.sd",
        "examples/orders/confirm.sd", "bench/step37/matrix.sd", "tests/step37.sd",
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

    evidence = []
    for flags in ([], ["--fast"], ["--release"]):
        lines = subprocess.check_output([compiler, "run", "tests/step37.sd", *flags],
                                        cwd=ROOT, timeout=120).splitlines()
        records = [json.loads(line) for line in lines]
        if ([r["status"] for r in records] != ["violated", "proved", "sampled"] or
                records[0]["path"] != "[0,1,2,3]" or records[0]["reason"] != "sold-twice" or
                records[1]["states"] != 10 or not records[1]["reached"] or records[2]["trials"] != 64):
            raise SystemExit(f"unexpected witness result {flags} {records}")
        evidence.append(lines)
    if not evidence[0] == evidence[1] == evidence[2]:
        raise SystemExit("witness observations differed across build modes")
    print("Step 37 witness, closure and sampling matched across debug, fast and release")
