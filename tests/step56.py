"""Native closure, automatic join and terminal ownership controls."""
from pathlib import Path
import json
import runpy
import subprocess as sp
import sys
import tempfile

from step54 import compare


if __name__ == "__main__":
    compiler = Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory() as d:
        root = Path(d)
        tree = root/"tree"
        for i in range(64):
            p = tree/str(i)/"sub"
            p.mkdir(parents=True)
            (p/"file").write_bytes(b"x"*i)
        (tree/"loop").symlink_to(tree)
        rows = compare(compiler, root, "examples/flagship/sdu.sd", [([tree, "--json"], b"")])
        assert json.loads(rows[0][1]) == {"files": 64, "bytes": sum(range(64))}
        probe = root/"guard.sd"
        probe.write_text("""
import std.thread
fn scope() {
    let task = thread.spawn(move || -> int { println("joined") return 42 })
}
fn main() {
    scope()
    println("after")
}
""")
        assert compare(compiler, root, probe, [([], b"")])[0][1] == b"joined\nafter\n"
        tui = "examples/flagship/tui.sd"
        compare(compiler, root, tui, [(["--snapshot"], b"")])
        exe = root/"tty"
        sp.run([compiler, "build", tui, "--strict-native", "--no-cache", "-o", exe], check=True)
        runpy.run_path("tests/step33.py")["terminal"](exe)
        print("Original PTY settings restored")
