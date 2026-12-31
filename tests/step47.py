"""Interleave LLVM and direct database opens and preserve damaged logs."""
from pathlib import Path
import subprocess as sp
import sys
import tempfile


def audit(sd, work):
    def build(src, label, native):
        flags = ["--backend=native", "--strict-native"] if native else ["--backend=llvm"]
        out = work / label
        sp.run([sd, "build", src, "--fast", "--no-cache", *flags, "-o", out],
               check=True, timeout=120)
        return out

    for native in (True, False):
        test = build("tests/step19_db.sd", "replay", native)
        assert sp.check_output([test, work / f"db{native}"], timeout=60) == b"sdeepdb OK\n"
    assert (work / "dbTrue").read_bytes() == (work / "dbFalse").read_bytes()

    path = work / "shared"
    apps = [build("apps/sdeepdb/main.sd", name, direct)
            for name, direct in [("direct", True), ("reference", False)]]

    def run(i, *args, code=0):
        p = sp.run([apps[i], path, *args], capture_output=True, timeout=10)
        assert p.returncode == code, (args, p)
        if code == 1:
            assert b"WAL" in p.stderr
        return p.stdout

    run(0, "put", "a", "5")
    run(1, "put", "aa", "6")
    assert run(0, "prefix", "a") == b"a\t5\naa\t6\n"
    run(0, "delete", "aa")
    run(1, "get", "aa", code=2)
    run(0, "compact")
    assert run(1, "get", "a") == b"5\n"
    data = path.read_bytes()
    for idx in (1, data.index(b"a5"), len(data) - 2):
        broken = bytearray(data)
        broken[idx] ^= 1
        path.write_bytes(broken)
        for i in (0, 1):
            run(i, "get", "a", code=1)
            assert path.read_bytes() == broken
    print("Matching replay, shared reopen, compaction and three preserved WAL failures")


if __name__ == "__main__":
    if not __debug__:
        sys.exit("Assertions required")
    with tempfile.TemporaryDirectory() as tmp:
        audit(Path(sys.argv[1]).resolve(), Path(tmp))
