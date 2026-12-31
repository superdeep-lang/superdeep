"""Recheck 29 proof roots and the historical receipt pins."""
import argparse
from pathlib import Path
from check_step29 import ROOT, check

if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--compiler", type=Path, default=ROOT / "target/release/deep")
    check(parser.parse_args().compiler.resolve(), ("std/math.sd", "std/simd.sd", "tests/step30.sd"))
