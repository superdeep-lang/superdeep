"""Remaining direct entry points, including the trial campaign and SQL CLI."""
from pathlib import Path
import hashlib
import json
import subprocess as sp
import sys
import tempfile


def check(sd, work):
    def build(name):
        exe = work / "app"
        sp.run([sd, "build", name, "--strict-native", "--fast", "--no-cache", "-o", exe],
               check=True, timeout=120)
        return exe

    data = b'{"count": 123}\n'
    fixture = work / "input"
    fixture.write_bytes(data)
    for path, args, expected in [
            ("hello", ["QA"], b"Hello, QA!\n"), ("classes", [fixture], b"3 2 2 3\n"),
            ("lines", [], b"1\n"), ("verification/weak", [], b"")]:
        exe = build("examples/"+path+".sd")
        assert sp.check_output([exe, *args], input=data, timeout=10) == expected
        print(path, "direct OK")
    tool = build("examples/pycli/tool.sd")
    py = Path("examples/pycli/tool.py")
    jobs = py.with_name("jobs.json")
    for args in [["-h"], [jobs], ["-v", "--min=100", "--match", "^linux", "--", jobs]]:
        assert sp.check_output([tool, *args], timeout=10) == sp.check_output(
            [sys.executable, "-B", py, *args], timeout=10)
    print("Python CLI parity OK")
    db = build("apps/ssqlite/main.sd")
    wal = work / "cli.wal"
    for statement in ("CREATE TABLE log(k TEXT PRIMARY KEY, v FLOAT); "
                      "BEGIN; INSERT INTO log VALUES('durable',1.25); COMMIT;",
                      "BEGIN; INSERT INTO log VALUES('temporary',2.5)"):
        sp.run([db, wal, statement], check=True, timeout=10)
    assert sp.check_output([db, wal, "compact; select sum(v) from log"], timeout=10) == b"1.25\n"
    print("SQL CLI commit, uncommitted exit and reopen OK")
    trial = build("apps/qa/campaign.sd")
    for ok in (True, False):
        suite = work / "main.sd"
        suite.write_text("fn test_trial(){assert("+str(ok).lower()+")}")
        digest = hashlib.sha256(suite.read_bytes()).hexdigest()
        tree = dict(files=[dict(name=suite.name, digest=digest, spans=[])])
        p = sp.run([trial, sd, work, "--trials", suite.name, "2", "2", "--json"],
                   input=json.dumps(tree).encode(), capture_output=True, timeout=100)
        assert p.returncode == (20 if ok else 21), p
        result = json.loads(p.stdout)
        assert result["ok"] == ok and result["reliability"]["passes"] == (2 if ok else 0), result
        print("Direct trials", result["status"], result["reliability"])


if __name__ == "__main__":
    if not __debug__:
        sys.exit("Assertions required")
    with tempfile.TemporaryDirectory() as tmp:
        check(Path(sys.argv[1]).resolve(), Path(tmp))
