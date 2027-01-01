"""Exercise the installed CLI from an empty directory, without Git or a manifest."""
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile

compiler = Path(sys.argv[1]).resolve()


def run(action, *args, code=0):
    p = subprocess.run([compiler, action, *args, "--json"], cwd=root,
                       timeout=45, capture_output=True)
    assert p.returncode == code, (action, args, p)
    result = json.loads(p.stdout or p.stderr)
    if code:
        assert not result.get("ok"), result
    return result


with tempfile.TemporaryDirectory() as folder:
    root = Path(folder)
    meta = run("describe")
    assert meta["version"] == "0.1.0-alpha.1"
    assert len(meta["compiler_id"]) == 64
    commands = set(meta["machine_commands"])
    assert commands == {"check", "verify", "build", "test", "bench", "describe", "explain", "qa", "doctor"}
    assert commands <= set(meta["commands"])
    assert "game" in meta["commands"]
    probe = run("doctor")
    assert probe["ok"] and probe["compiler_id"] == meta["compiler_id"]
    for name in sorted(commands):
        run(name, "missing.sd", code=2 if name == "qa" else 1)
    path = root / "main.sd"
    path.write_text('fn main() { println("ok") }\nfn test_a() {}\nfn bench_a() {}\n')
    run("check", path)
    run("explain", path)
    assert run("verify", path)["scope"]["project"] == 0
    assert run("verify", path, "--min-proofs", "1", code=2)["scope"]["minimum"] == 1
    for name in ("test", "bench"):
        assert run(name, path, "--filter", "absent", code=2)["kind"] == "empty"
        assert run(name, path, "--filter", "absent", "--allow-empty")["failed"] == 0
        assert run(name, path)["failed"] == 0
    run("qa", path)
    for flags, backend in ((["--strict-native"], "native"), (["--release"], "llvm")):
        report = run("build", path, *flags, "-o", "app")
        assert report["compiler_id"] == meta["compiler_id"]
        assert report["backend"] == backend and report["fallback"] is None
        assert report["sha256"] == hashlib.sha256((root / "app").read_bytes()).hexdigest()
    path.write_text('fn main() { println(f32(1.5)) }')
    report = run("build", path, "--fast")
    assert report["backend"] == "llvm" and report["fallback"]
    assert "output" not in run("build", path, "--strict-native", code=1)
    path.write_text("fn first(s:str) -> int { if len(s) > 0 { return s[0] } return 0 }")
    assert run("verify", path, "--min-proofs", "1")["scope"]["required"] >= 1
    print("machine commands passed", meta["revision"], meta["compiler_id"])
