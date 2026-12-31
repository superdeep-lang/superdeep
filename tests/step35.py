"""Exercise the actual QA CLI. Replays use a pinned, disposable project."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import shutil
import subprocess as sp
import tempfile
from time import monotonic_ns

ROOT = Path(__file__).resolve().parents[1]
SUITE = "tests/step35.sd"
STOCK = "examples/verification/stock.sd"


def digest(path):
    return sha256(path.read_bytes()).hexdigest()


def check(compiler, out):
    if not __debug__:
        raise SystemExit("requires Python assertions")
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        for name in [SUITE, STOCK]:
            (work/name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT/name, work/name)
        measurements = {}

        def qa(label, code, *args):
            start = monotonic_ns()
            run = sp.run([compiler, "qa", *args, "--json"], cwd=work,
                         capture_output=True, timeout=240)
            dest = out/(label+".json")
            dest.write_bytes(run.stdout)
            measurements[label] = dict(elapsed_ns=monotonic_ns()-start, sha256=digest(dest))
            assert run.returncode == code, (label, run.stderr[:500], run.stdout[:500])
            data = json.loads(run.stdout)
            assert data["ok"] == (code == 0), data
            return data

        stock = work/STOCK
        good = stock.read_text()
        bad = good.replace("observed > 0 and current > 0", "observed > 0")
        assert good != bad
        stock.write_text(bad)
        broken_sha = digest(stock)
        baseline = "failure.json"
        first = qa("broken", 1, SUITE, "--isolated", "--save", baseline)
        assert first["stats"]["failed"] == 1
        case, = [r["property"] for r in first["tests"] if r.get("property")]
        assert case["kind"] == "schedule" and case["rule"] == "invariant/sold-twice"
        assert case["reduced"] == "[0,1,2,3,4]"
        assert json.loads(case["original"])["actions"] == "[6,0,6,1,6,2,6,3,6,4]"
        policy = dict(schema=1, baseline=baseline, baseline_sha256=digest(work/baseline),
                      editable=STOCK, min_user_proofs=first["roots"][0]["user"]["total"],
                      protected=[dict(file=SUITE, sha256=digest(work/SUITE))],
                      mutation=False, function="", min_mutants=0, max_survivors=0)
        (work/"policy.json").write_text(json.dumps(policy)+"\n")
        verify = ["--verify-repair", SUITE, "policy.json", digest(work/"policy.json")]
        for file in [baseline, "policy.json"]:
            shutil.copyfile(work/file, out/file)
        for mode in ["debug", "fast", "release"]:
            flags = [] if mode == "debug" else ["--"+mode]
            data = qa("fault-"+mode, 1, SUITE, "--isolated", "--replay", baseline, *flags)
            assert data["stats"]["failed"] == 1 and not data["blockers"]
            assert [t["property"] for t in data["tests"] if t.get("property")] == [case]
        rejected = qa("unchanged", 2, *verify)
        assert rejected["reason"] == "case failed or evidence incomplete"
        # Avoid a vacuous repair that never delivers the item.
        empty = good.replace("return 1", "return 0")
        assert empty != good
        stock.write_text(empty)
        no_sale = qa("no-sale", 2, *verify)
        assert no_sale["status"] == "incomplete"
        stock.write_text(good)
        fixed = qa("fixed", 0, *verify)
        assert [(g["mode"], g["stage"], g["passed"]) for g in fixed["gates"]] == [
            (mode, stage, n) for mode in ("debug", "fast", "release")
            for stage, n in [("replay", 1), ("full", 4)]]
        (work/SUITE).write_text((work/SUITE).read_text().replace("stock=1", "stock=2"))
        assert "protected" in qa("drift", 2, *verify)["reason"]
        manifest = dict(schema=1, toolchain=digest(compiler), version=sp.check_output(
            [compiler, "--version"], text=True).strip(), implementation=digest(stock),
            broken=broken_sha, model=policy["protected"][0]["sha256"], schedule=case,
            observations=measurements, controls=dict(reproduced=3, repaired=3,
            false_accept=0, rejected=3, false_reject=0, accepted=1))
        (out/"manifest.json").write_text(json.dumps(manifest, indent=2)+"\n")
        print("Schedule replays and repair controls passed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--output", type=Path, default=ROOT/"build/step35")
    args = parser.parse_args()
    check(args.compiler.resolve(), args.output.resolve())
