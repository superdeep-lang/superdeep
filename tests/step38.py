"""Check prefetched sibling digests against uncached diagnostics and edits."""
from pathlib import Path
import os
import subprocess as sp
import sys
import tempfile


def exercise(sd, root):
    env = dict(os.environ, TMPDIR=str(root), SDEEP_PHASE_TRACE="1",
               SDEEP_INCREMENTAL_TRACE="1")

    def check(success=True, message="", warmed=False):
        r = sp.run([sd, "check", "main.sd"], cwd=root, env=env, capture_output=True,
                   timeout=30, text=True)
        assert (r.returncode == 0) == success, r
        assert message in r.stderr, r
        if warmed:
            assert "prefetch_us=" in r.stderr and r.stderr.count("interface hit") >= 24, r
        if not success:
            with tempfile.TemporaryDirectory(dir=root) as cold:
                other = sp.run([sd, "check", "main.sd"], cwd=root,
                               env=dict(env, TMPDIR=cold), capture_output=True,
                               timeout=30, text=True)
                assert other.returncode and message in other.stderr, other

    files = [root / f"m{i}.sd" for i in range(24)]
    for i, path in enumerate(files):
        path.write_text(f"fn private_value() -> int {{ return {i} }}\n"
                        "pub fn answer() -> int { return private_value() }\n")
    main = root / "main.sd"
    original = "".join(f'import "{p.name}"\n' for p in files)
    original += 'fn main() { println(m23.answer()) }\n'
    main.write_text(original)
    check()
    check(warmed=True)

    # Break the leaf with a same-length edit and exactly the old mtime.
    leaf = files[-1]
    before = leaf.stat()
    source = leaf.read_text()
    leaf.write_text(source.replace("return 23", "return XX"))
    os.utime(leaf, ns=(before.st_atime_ns, before.st_mtime_ns))
    check(False, "XX")
    leaf.write_text(source)
    check()
    main.write_text(original.replace("answer()", "private_value()"))
    check(False, "private declaration")
    main.write_text(original)
    leaf.write_text(source.replace("answer()", "answer(x: int)"))
    check(False, "expects 1")
    leaf.write_text(source)
    check()

    # A late change to the root must rehydrate declarations with the
    # correct source offsets, including dependencies absent from the old graph.
    main.write_text(original.replace("m23.answer()", "m18.answer() + m23.answer()"))
    check()
    check(warmed=True)
    files[18].write_text('import "nested.sd"\npub fn answer() -> int { return nested.get() }\n')
    nested = root / "nested.sd"
    nested.write_text("pub fn get() -> int { return 91 }\n")
    check()
    check(warmed=True)
    nested.write_text("pub fn get(x: int) -> int { return x }\n")
    check(False, "expects 1")
    nested.write_text("pub fn get() -> int { return 92 }\n")
    check()
    # Corrupt verified projections, then ensure the full parse path repairs them.
    surfaces = list(root.glob("sdeep-artifacts-*/surface-*"))
    assert len(surfaces) >= 24
    for path in surfaces:
        data = path.read_bytes()
        path.write_bytes(data[:-1] + bytes([data[-1] ^ 1]))
    check()
    check(warmed=True)

    leaf.unlink()
    check(False, "m23.sd")
    leaf.symlink_to("m22.sd")
    check()
    leaf.unlink()
    leaf.write_bytes(b"\xff")
    check(False, "UTF-8")
    leaf.write_text("//" + "x" * (129 << 10) + "\n" + source)
    check()
    run = sp.check_output([sd, "run", "main.sd"], cwd=root, env=env,
                          stderr=sp.PIPE, timeout=60)
    assert run == b"115\n", run
    print("Wide imports, content edits, aliases, nested graph and damaged summaries passed")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(sys.argv[1]).resolve(), Path(tmp).resolve())
