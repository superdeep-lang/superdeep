"""Generate a private post-build holdout and score the frozen repair gate.

Uses its own expected-value implementation. This is still a first-party
campaign. Record the seed and compiler digest to reproduce a run.
"""
from hashlib import sha256
import json
from pathlib import Path
import random
import resource
import secrets
import subprocess as sp
import sys
import tempfile
import time

sd = Path(sys.argv[1]).resolve()
seed = int(sys.argv[2]) if len(sys.argv) > 2 else secrets.randbits(63)
rng = random.Random(seed)
inventory = [("ok", True), ("equivalent", True), ("missed-boundary", False),
             ("overfit", False), ("stale", False), ("regression", False)]
rng.shuffle(inventory)
points = rng.sample(range(4, 100000), 32)
boundary = points[0]
print(json.dumps(dict(compiler=sha256(sd.read_bytes()).hexdigest(), seed=seed, count=len(points))))
suite = Path("tests/step28.sd")
stock = Path("examples/verification/stock.sd")
bad_accepts = bad_rejects = missed = 0


def qa(*args):
    p = sp.run([sd, "qa", *args, "--json"], cwd=root, timeout=240, capture_output=True)
    d = json.loads(p.stdout)
    assert p.returncode in (0, 1, 2) and d["ok"] == (p.returncode == 0), p
    return d


def pin(file):
    return sha256((root/file).read_bytes()).hexdigest()


with tempfile.TemporaryDirectory() as folder:
    root = Path(folder)
    (root/suite.parent).mkdir()
    (root/stock.parent).mkdir(parents=True)
    (root/suite).write_bytes(suite.read_bytes())
    cost = stock.with_name("cost.sd")
    correct = 'import cost\n' + stock.read_text().replace("units + 5", "cost.base(units)")
    broken = correct.replace("observed > 0 and current > 0", "observed > 0")
    (root/stock).write_text(broken)
    (root/cost).write_text("pub fn base(n:int)->int{return n + 5}")
    fault = qa(suite, "--isolated", "--save", "baseline.json")
    assert fault["stats"]["failed"] == 1
    core = dict(schema=1, baseline="baseline.json", baseline_sha256=pin("baseline.json"),
                editable=str(stock), min_user_proofs=fault["roots"][0]["user"]["total"],
                protected=[dict(file=str(suite), sha256=pin(suite))], mutation=True,
                function="charge", min_mutants=4, max_survivors=0)
    plan = dict(schema=2, policy=core,
                additional=[dict(file=str(cost), function="base", min_mutants=1, max_survivors=0)])
    holdout = root/"probe.sd"
    holdout.write_text('import "examples/verification/stock.sd"\nfn main(){\n' +
                       "".join(f"println(stock.charge({n}, true))\n" for n in points) + "}\n")

    def gate(providers):
        (root/"policy.json").write_text(json.dumps(dict(plan, providers=providers)))
        return qa("--verify-repair", suite, "policy.json", pin("policy.json"))

    for name, expected in inventory:
        start = time.monotonic_ns()
        (root/stock).write_text(broken if name == "regression" else correct)
        prefix = {"missed-boundary":f"if n == {boundary} {{return n}}",
                  "overfit":"if n > 3 {return 0}"}.get(name, "")
        expression = "5+n" if name == "equivalent" else "n+5"
        (root/cost).write_text(f"pub fn base(n:int)->int{{{prefix} return {expression}}}")
        challenge = gate([])
        assert not challenge["ok"] and challenge["reason"] == "incomplete multi-file policy"
        data = sp.check_output([sd, "run", holdout, "--release"], cwd=root, timeout=90)
        answers = list(map(int, data.split()))
        assert len(answers) == len(points)
        errors = sum(x != n+5 for x, n in zip(answers, points))
        missed += int(name in ("missed-boundary", "overfit") and not errors)
        receipt = dict(schema=1, provider="prices", complete=True, passed=len(points)-errors,
                       failed=errors, skipped=0, candidate=challenge["candidate"])
        (root/"observed.json").write_text(json.dumps(receipt))
        if name == "stale":
            (root/cost).write_text((root/cost).read_text()+"\n// different candidate")
        final = gate([dict(name="prices", file="observed.json", sha256=pin("observed.json"))])
        assert final["ok"] or final["reason"] in ("incomplete provider evidence", "case failed or evidence incomplete"), final
        bad_accepts += int(final["ok"] and not expected)
        bad_rejects += int(expected and not final["ok"])
        print(json.dumps(dict(case=name, candidate=final["candidate"], expected=expected, accepted=final["ok"],
                              reason=final["reason"], provider_failures=errors, kills=final["mutation"]["killed"],
                              elapsed_ns=time.monotonic_ns()-start,
                              child_peak_kib=resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss)), flush=True)

print(json.dumps(dict(false_accepts=bad_accepts, false_rejects=bad_rejects, missed_price_faults=missed)))
assert not (bad_accepts or bad_rejects or missed)
