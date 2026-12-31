"""Audit test-selection predictions against full executions on known stock edits."""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess as sp
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
SUITE = Path("tests/step35.sd")
IMPL = Path("examples/verification/stock.sd")


def check(compiler, output):
    if not __debug__:
        raise SystemExit("requires assertions")
    output.mkdir(parents=True)
    with tempfile.TemporaryDirectory() as temp:
        work = Path(temp)
        for path in (SUITE, IMPL):
            (work/path).parent.mkdir(parents=True)
            shutil.copyfile(ROOT/path, work/path)
        stock = work/IMPL
        original = stock.read_text()
        condition = "observed > 0 and current > 0"
        rows = []
        for index, change in enumerate([
                condition, "observed > 0", "current > 0", "false", "current == 1",
                "observed > 0 or current > 0", condition, "current >= 0",
                "current > 0 and observed > 0", "current < 1"]):
            # Expectations concern the actual two observed inputs (1,1)
            # and (1,0). They do not certify any of the alternative edits.
            broken = index % 2 == 1
            text = original.replace(condition, change)
            assert text.count(change) >= 1 and original.count(condition) == 1
            stock.write_text(text)
            args = ["--changed", "clean.json"] if index else ["--save", "clean.json"]
            start = time.monotonic_ns()
            r = sp.run([compiler, "qa", SUITE, "--isolated", "--json", *args], cwd=work,
                       capture_output=True, timeout=120)
            elapsed = time.monotonic_ns()-start
            (output/f"edit-{index}.json").write_bytes(r.stdout)
            assert r.returncode == int(broken), (index, r.stderr[:300], r.stdout[-500:])
            d = json.loads(r.stdout)
            assert not d["blockers"] and d["stats"]["executed"] == 4 and d["stats"]["failed"] == int(broken)
            if not index:
                continue
            assert not d["misses"], (index, d["misses"])
            if broken:
                assert "test_schedule" in d["predicted"], d["predicted"]
                token, = [t["property"] for t in d["tests"] if t.get("property")]
                early = index in (3, 9)
                assert token["rule"] == ("invariant/missing-sale" if early else "invariant/sold-twice")
                assert token["reduced"] == ("[0,1,2]" if early else "[0,1,2,3,4]")
            rows.append(dict(change=change, failed=broken, elapsed_ns=elapsed, predicted=d["predicted"],
                             misses=d["misses"], implementation=hashlib.sha256(text.encode()).hexdigest()))
        # The prefix is evidence of the failing action. A passing repair
        # must still finish the full plan, including its previously unseen tail.
        def observe(name, code, *args):
            r = sp.run([compiler, "qa", SUITE, "--isolated", "--json", *args], cwd=work,
                       capture_output=True, timeout=120)
            (output/(name+".json")).write_bytes(r.stdout)
            assert r.returncode == code, (name, r.stderr[:500], r.stdout[-500:])
            return json.loads(r.stdout)

        stock.write_text(original.replace(condition, "false"))
        early = observe("early", 1, "--save", "early.json")
        first, = [r["property"] for r in early["tests"] if r.get("property")]
        assert first["rule"] == "invariant/missing-sale" and first["reduced"] == "[0,1,2]"
        assert json.loads(first["original"])["actions"] == "[6,0,6,1,6,2,6,3,6,4]"
        shutil.copyfile(work/"early.json", output/"snapshot.json")
        for label, flags in [("debug", []), ("fast", ["--fast"]), ("release", ["--release"])]:
            for state, source, code in [("fault", "false", 1), ("fixed", condition, 0)]:
                stock.write_text(original.replace(condition, source))
                d = observe(label+"-"+state, code, "--replay", "early.json", *flags)
                assert not d["blockers"] and d["stats"]["executed"] == 1
                assert [r["property"] for r in d["tests"] if r.get("property")] == [first]
        stock.write_text(original.replace(condition, "observed > 0"))
        wrong = observe("different-rule", 2, "--replay", "early.json")
        assert wrong["blockers"] and wrong["stats"]["passed"] == 0
        (output/"audit.json").write_text(json.dumps(rows, indent=2)+"\n")
        print("Nine audited edits, five failing schedules, zero missed failures")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    a = parser.parse_args()
    check(a.compiler.resolve(), a.output.resolve())
