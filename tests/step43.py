"""Two-source repair policy and candidate-bound provider controls."""
from hashlib import sha256
from pathlib import Path
import json
import resource
import subprocess as sp
import sys
import tempfile
import time

compiler = Path(sys.argv[1]).resolve()
source = Path("examples/verification/stock.sd")
suite = Path("tests/step28.sd")


def run(*args):
    p = sp.run([compiler, "qa", *args, "--json"], cwd=root, capture_output=True, timeout=300)
    assert p.stdout, p.stderr
    data = json.loads(p.stdout)
    assert data["ok"] == (p.returncode == 0), p
    return data


def digest(path):
    return sha256((root/path).read_bytes()).hexdigest()


def write(path, data):
    (root/path).write_text(json.dumps(data))
    return digest(path)


with tempfile.TemporaryDirectory() as folder:
    root = Path(folder)
    (root/suite.parent).mkdir()
    (root/source.parent).mkdir(parents=True)
    (root/suite).write_text(suite.read_text())
    other = source.with_name("cost.sd")
    (root/other).write_text("pub fn base(n:int)->int{return n + 5}")
    good = 'import cost\n' + source.read_text().replace("units + 5", "cost.base(units)")
    (root/source).write_text(good.replace("observed > 0 and current > 0", "observed > 0"))
    original = run(suite, "--isolated", "--save", "fault.json")
    assert original["stats"]["failed"] == 1
    (root/source).write_text(good)
    core = dict(schema=1, baseline="fault.json", baseline_sha256=digest("fault.json"),
                editable=str(source), min_user_proofs=original["roots"][0]["user"]["total"],
                protected=[dict(file=str(suite), sha256=digest(suite))],
                mutation=True, function="charge", min_mutants=4, max_survivors=0)
    plan = dict(schema=2, policy=core, providers=[],
                additional=[dict(file=str(other), function="base", min_mutants=1, max_survivors=0)])
    def gate(label, expected, reason=""):
        before = time.monotonic_ns()
        result = run("--verify-repair", suite, "plan.json", write("plan.json", plan))
        print(json.dumps(dict(case=label, expected=expected, accepted=result["ok"],
                              elapsed_ns=time.monotonic_ns()-before, reason=result["reason"],
                              candidate=result["candidate"], kills=result["mutation"]["killed"],
                              cumulative_child_maxrss=resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss)), flush=True)
        assert result["ok"] == expected and reason in result["reason"], result
        return result
    candidate = gate("absent", False, "incomplete multi-file")["candidate"]
    # A controlled independent process checks the actual candidate's price
    # behavior. The caller must protect the resulting policy digest.
    extra = root/"provider.sd"
    extra.write_text('import "examples/verification/stock.sd"\nfn main(){for i in 3..60 {assert(stock.charge(i,true)==i+5)}}')
    sp.run([compiler, "run", extra, "--release"], check=True, cwd=root, timeout=60)
    receipt = dict(schema=1, provider="pricing", candidate=candidate, complete=True, passed=57, failed=0, skipped=0)
    for name, overrides in [("empty", {"passed":0}), ("skipped", {"skipped":1}),
                            ("unrelated", {"candidate":"0"*64}), ("partial", {"complete":False}),
                            ("failed", {"failed":1}), ("ok", {})]:
        pin = write("provider.json", {**receipt, **overrides})
        plan["providers"] = [dict(name="pricing", file="provider.json", sha256=pin)]
        if name != "ok":
            gate(name, False, "incomplete provider")
    valid = gate("reviewed", True)
    assert len(valid["gates"]) == 6 and valid["mutation"]["killed"] >= 5
    assert set(x["file"] for x in valid["mutation"]["mutants"]) == {str(source), str(other)}
    (root/other).write_text("pub fn base(n:int)->int{return n + 6}")
    gate("changed-candidate", False, "incomplete provider")
    (root/"provider.json").write_text("{}")
    gate("changed-receipt", False, "provider digest")
    print("9 controls passed, 0 false accepts, 0 false rejects")
