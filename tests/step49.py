"""Independent QA event-ledger and private PNG staging controls."""
import hashlib
import json
from pathlib import Path
import subprocess as sp
import sys
import tempfile


def build(sd, source, dest):
    sp.run([sd, "build", source, "--fast", "--strict-native", "--no-cache", "-o", dest],
           check=True, timeout=180)
    return dest


def exercise(work, runner, approve):
    png = Path("examples/browser/goldens/desktop.png")
    digest = hashlib.sha256(png.read_bytes()).hexdigest()
    dst = work / "copy.png"
    cmd = [approve, "--update-golden", png]
    assert sp.run([*cmd, "0"*64, dst], capture_output=True, timeout=15).returncode == 1
    assert not dst.exists()
    assert sp.check_output([*cmd, digest, dst], timeout=15).decode().strip() == digest
    assert dst.read_bytes() == png.read_bytes()

    # Send one fixed compiler plan to a separately built native coordinator.
    # The synthetic child supplies valid success/failure and incomplete records.
    child = work / "fixture"
    child.write_text("#!" + sys.executable + """
import os,sys
assert "PATH" not in os.environ and os.path.basename(os.getcwd())=="case-0"
mode = sys.argv[3]
if mode!="incomplete":
    sys.stderr.buffer.write(bytes(24)+b"SDEEPQA1")
sys.exit(int(mode=="failed"))
""")
    child.chmod(0o700)
    counts = dict(total=0, discharged=0, required=0, failed=0)
    root = dict(rules=[], contracts="", witnesses=[], path="main.sd", strict=False,
                user=counts, package=counts, embedded=counts, failures=[], error="")
    case = dict(id="sample", title="sample", file="main.sd", line=1, column=1,
                dependency="abc", identity="abc", uncontrolled="")
    settings = dict(compiler="fixture", version="4", target="host", build="fast",
                    filter="", exact="", required=["sample"], events=[], timeout_ms=3000,
                    include_main=False)
    for code, status in enumerate(("passed", "failed", "incomplete")):
        stage = work / status
        stage.mkdir()
        context = dict(tree="abc", lock="", fixtures=[], provider=status,
                       deterministic=False, isolated=True, reverse=False, rows=[],
                       adapter=dict(run="", pin="", capability="", ids=[]))
        plan = dict(context=context, mode="fresh", previous="", save="", roots=[root],
                    pins=[], cases=[case], settings=settings, list=False, machine=True)
        p = sp.run([runner, child, stage], input=json.dumps(plan).encode(),
                   capture_output=True, timeout=15)
        assert p.returncode == 20+code, p
        response = json.loads(p.stdout)
        assert response["status"] == status and response["ok"] == (code == 0), response
        assert response["stats"][status] == 1, response
    print("Native staging digest, isolated QA pass, failure and incomplete controls passed")


if __name__ == "__main__":
    if not __debug__:
        sys.exit("Assertions required")
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        if sys.argv[1] == "--binaries":
            exercise(work, *sys.argv[2:])
        else:
            exercise(work, build(sys.argv[1], "apps/qa/main.sd", work/"coordinator"),
                     build(sys.argv[1], "examples/browser/approve.sd", work/"approve"))
