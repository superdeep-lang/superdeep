"""Recheck all previous proof roots, the Step 33 compute and flagship surface and original receipts."""
import argparse
from pathlib import Path
from check_step29 import ROOT, check

if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--compiler", type=Path, default=ROOT / "target/release/deep")
    # std.flate is the first inherited root. The fixture instantiates generic
    # thread and sync bodies and imports net and tls with their namespaces.
    check(parser.parse_args().compiler.resolve(), (
        "std/math.sd", "std/simd.sd", "tests/step30.sd",
        "std/thread.sd", "std/sync.sd", "std/ws.sd", "std/tty.sd",
        "std/fs.sd", "std/io.sd", "std/net.sd", "std/tls.sd", "std/http.sd", "tests/step31.sd",
        "tests/step32.sd", "std/gpu.sd", "tests/step33.sd", "bench/step33/https.sd",
        "examples/flagship/raytracer.sd", "examples/flagship/infer.sd",
        "examples/flagship/web_mcp.sd", "examples/flagship/tui.sd", "examples/flagship/sdu.sd",
    ))
