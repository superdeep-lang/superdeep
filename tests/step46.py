"""Differential real apps, independently checked Web queries and Linux RSS."""
from pathlib import Path
import resource
import subprocess as sp
import sys
import tempfile

from step38_web import exercise


def build(sd, src, name, direct):
    flags = ["--backend=native", "--strict-native"] if direct else ["--backend=llvm"]
    sp.run([sd, "build", "examples/" + src + ".sd", "--fast", "--no-cache",
            *flags, "-o", name], check=True, timeout=120)


def main(sd, tmp):
    cases = {
        "sort": [([], b""), (["9", "-7", "3", "0", "-7", "13", "2"], b"")],
        "words": [([], b""), ([], "é x\nα β\t\t\n\nz".encode() * 1000)],
        "frequency": [([], b"a i q a i q q\na\tz"), ([], b"\x00 x \x00  z\n")],
        "calc/main": [(["(3 + 8)*4 - 1"], b""), ([], b"9+"),
                      (["excess", "arguments"], b"")],
        "flagship/web_mcp": [([], b""), ([], b"{}\ninvalid\n")],
    }
    native, llvm = tmp / "direct", tmp / "reference"
    for src, inputs in cases.items():
        build(sd, src, native, True)
        build(sd, src, llvm, False)
        for args, data in inputs:
            def run(binary):
                p = sp.run([binary, *args], input=data, capture_output=True, timeout=10)
                assert p.returncode >= 0, (src, p)
                return p.returncode, p.stdout, p.stderr
            assert run(native) == run(llvm), (src, args)
        print(src, len(inputs), "matching cases")
    # Run the oracle in a fresh interpreter so child peak excludes the compiler.
    for binary in (native, llvm):
        sp.run([sys.executable, "-B", __file__, "--oracle", binary], check=True)


if __name__ == "__main__":
    if not __debug__:
        sys.exit("Assertions required")
    if sys.argv[1] == "--oracle":
        exercise(sys.argv[2])
        if sys.platform == "linux":
            rss = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss
            print(Path(sys.argv[2]).name, "peak KiB", rss)
            assert rss < 131072, rss
    else:
        with tempfile.TemporaryDirectory() as directory:
            main(Path(sys.argv[1]).resolve(), Path(directory))
