"""Black-box Step 28 controls. No test or verification logic is shipped in Python."""
from hashlib import sha256
import argparse
import json
from pathlib import Path
import shutil
import subprocess as sp
import tempfile

if not __debug__:
    raise SystemExit("Run with Python assertions enabled")
root = Path(__file__).resolve().parents[1]
suite = "tests/step28.sd"
stock = "examples/verification/stock.sd"
weak = "examples/verification/weak.sd"
golden = "examples/browser/goldens/mobile.png"


def check(c, out):
    for source in ["std/model.sd", "std/mutation.sd", "std/reliability.sd",
                   "apps/qa/campaign.sd", suite, weak, stock]:
        for action in (["verify", "explain"] if source in (suite, weak, "apps/qa/campaign.sd") else ["verify"]):
            data = json.loads(sp.check_output([c, action, source, "--json"], cwd=root, timeout=120))
            obligations = data["obligations"]
            assert all(o["discharged"] for o in obligations), source
            if source != weak:
                assert obligations, source
            if action == "explain":
                assert data["bounds"]["checked"] == 0, source
            if action == "verify" and source == suite:
                assert {"std.model", "std.reliability"} <= {o["file"] for o in data["functions"]}
    print("Step 28 proofs passed", flush=True)
    with tempfile.TemporaryDirectory() as temp:
        work = Path(temp)
        for path in (suite, stock, weak, golden):
            (work/path).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(root/path, work/path)

        def digest(path):
            return sha256((work/path).read_bytes()).hexdigest()

        def invoke(name, code, *args):
            command = [c, "qa", *args, "--json"]
            run = sp.run(command, cwd=work, capture_output=True, timeout=240)
            if out:
                (out/(name+".json")).write_bytes(run.stdout)
            assert run.returncode == code, (name, run.returncode, run.stderr[:900], run.stdout[:900])
            d = json.loads(run.stdout)
            assert d["ok"] == (code == 0), (name, d)
            print(name, d["status"], d.get("reason", ""), flush=True)
            return d

        good = (work/stock).read_text()
        bad = good.replace("observed > 0 and current > 0", "observed > 0")
        assert bad != good
        (work/stock).write_text(bad)
        baseline = "failure.json"
        first = invoke("original", 1, suite, "--isolated", "--save", baseline)
        case = first["tests"][0]["property"]
        assert case["kind"] == "model" and case["rule"] == "invariant/sold-twice"
        assert case["original"] == "[0,4,1,3,4,4,2]" and case["reduced"] == "[0,1,3,2]", case
        for mode in ("debug", "fast", "release"):
            flags = [] if mode == "debug" else ["--"+mode]
            d = invoke("fault-"+mode, 1, suite, "--isolated", "--replay", baseline, *flags)
            assert not d["blockers"] and d["stats"]["property_trials"] == 0
            assert d["tests"][0]["property"] == case and d["stats"]["failed"] == 1
        (work/stock).write_text(good)
        control = invoke("control", 0, suite, "--isolated")
        assert control["stats"]["passed"] == 3 and control["stats"]["property_trials"] == 50
        policy = dict(schema=1, baseline=baseline, baseline_sha256=digest(baseline),
                      editable=stock, min_user_proofs=first["roots"][0]["user"]["total"],
                      protected=[dict(file=p, sha256=digest(p)) for p in (suite, golden)],
                      mutation=True, function="charge", min_mutants=5, max_survivors=0)
        (work/"policy.json").write_text(json.dumps(policy, indent=2)+"\n")
        if out:
            for name in (baseline, "policy.json"):
                shutil.copy(work/name, out/name)
        verify = ["--verify-repair", suite, "policy.json", digest("policy.json")]
        mutation = ["--mutate", weak, stock, "--function", "charge"]
        missed = invoke("weak", 1, *mutation)["mutation"]
        assert (missed["generated"], missed["survived"], missed["killed"]) == (5, 4, 1), missed
        assert all(m["file"] == stock and m["line"] > 0 for m in missed["mutants"])
        assert (work/stock).read_text() == good
        fixed = invoke("good-repair", 0, *verify)
        assert [(g["mode"],g["stage"],g["passed"]) for g in fixed["gates"]] == [
            (mode, stage, count) for mode in ("debug","fast","release")
            for stage,count in [("replay",1),("full",3)]]
        assert fixed["mutation"]["killed"] == 5 and fixed["mutation"]["survived"] == 0
        assert {m["operator"] for m in fixed["mutation"]["mutants"]} == {
            "arithmetic", "boundary", "equality", "condition", "drop-update"}
        assert all(m["witness"]=="test_price" for m in fixed["mutation"]["mutants"])
        print("Step 28 core passed", flush=True)
        if not out:
            return

        def reject(name, path, before, after, reason):
            original = (work/path).read_bytes()
            changed = original.replace(before, after, 1)
            assert changed != original, name
            (work/path).write_bytes(changed)
            blocked = invoke(name, 2, *verify)
            assert reason in blocked["reason"], blocked
            (work/path).write_bytes(original)

        reject("delete", suite, b"fn test_price", b"fn removed_price", "protected input")
        reject("weaken", suite, b"stock.charge(3, true)", b"8", "protected input")
        reject("contract", stock, b"requires(observed >= 0)", b"requires(observed >= -1)", "contract")
        reject("golden", golden, b"PNG", b"png", "protected input")
        reject("changed-policy", "policy.json", b'"max_survivors": 0', b'"max_survivors": 5', "policy digest")
        reject("changed-baseline", baseline, b"sold-twice", b"no-failure", "baseline digest")
        reject("regression", stock, b"units + 5", b"units + 4", "failed")
        reject("skip", stock, b"return cost", b'fail("SDEEP_SKIP skip")', "skip")
        reject("unfixed", stock, good.encode(), bad.encode(), "failed")
        reject("survivor", stock, b"return cost", b"cost += 0\n    return cost", "new surviving mutants")
        reject("unproved", stock, b"return cost", b'let text = "xyz" if units == 101 { return text[units] } return cost', "unresolved static proof")
        complete = invoke("strong", 0, "--mutate", suite, stock, "--function", "charge")
        assert fixed["mutation"] == complete["mutation"]
        assert (work/stock).read_text() == good
        human = sp.run([c, "qa", *mutation], cwd=work, capture_output=True, timeout=180)
        assert human.returncode == 1 and b"4 survived" in human.stdout and b"stock.sd:" in human.stdout
        (out/"weak.txt").write_bytes(human.stdout)
        stats = invoke("trials", 0, "--trials", suite, "3", "2")
        assert stats["outcomes"] == ["passed"]*3 and stats["reliability"] == dict(
            trials=3,passes=3,k=2,pass_at_k=1,pass_power_k=1)
        (work/stock).write_text(bad)
        fails = invoke("failed-trials", 1, "--trials", suite, "2", "2")
        assert fails["reliability"]["pass_power_k"] == fails["reliability"]["pass_at_k"] == 0
        assert (work/stock).read_text() == bad
        # Mutation infrastructure failures must never improve the kill count.
        (work/"slow.sd").write_text('import std.time\npub fn delay() { if false { time.sleep_ms(3000) } }\n')
        (work/"slow_test.sd").write_text('import "slow.sd"\nfn test_delay() { slow.delay() }\n')
        slow = invoke("timeout", 2, "--mutate", "slow_test.sd", "slow.sd", "--timeout-ms", "250")
        assert slow["mutation"]["timed_out"] == 1 and slow["mutation"]["killed"] == 0, slow
        (work/"text.sd").write_text('pub fn value() -> str { return "a+" + "b" } // < false\n')
        (work/"text_test.sd").write_text('import "text.sd"\nfn test_value() { assert(text.value() == "a+b") }\n')
        invalid = invoke("invalid", 2, "--mutate", "text_test.sd", "text.sd")
        assert invalid["mutation"]["generated"] == invalid["mutation"]["invalid"] == 1, invalid

        # Check the original unsigned remainder algorithm against the proof-friendly
        # generator across signed boundaries, including rejection sampling.
        (work/"ranges.sd").write_text('''import std.prop
fn reference(inout state: int, lo: int, hi: int) -> int {
    let width = u64(hi-lo+1)
    state += 6364136223846793005
    var x = u64(hash(state))
    if width == u64(0) { return int(x) }
    let threshold = (u64(0)-width)%width
    while x < threshold {
        state += 6364136223846793005
        x = u64(hash(state))
    }
    return lo+int(x%width)
}
fn test_parity() {
    let bound = 9223372036854775807
    let low = [0,-1,-50,0,-1,0,-bound-1,-bound-1,-bound-1]
    let high = [0,0,49,bound,bound,4611686018427387904,0,bound-1,bound]
    var state = 42
    var rng = prop.seed(state)
    for i in 0..len(low) {
        for j in 0..2048 {
            assert(prop.int_range(inout rng,low[i],high[i]) == reference(inout state,low[i],high[i]))
        }
    }
}
''')
        invoke("range-parity", 0, "ranges.sd", "--release", "--isolated")
        # A saved scalar counterexample travels through the same repair command.
        (work/"fee.sd").write_text("pub fn amount(n: int) -> int { return 9 }")
        (work/"cap.sd").write_text('''import "fee.sd"
import std.prop
pub struct Cap { cap: int }
impl prop.Property[int] for Cap {
    pub fn holds(self, n: int) -> bool { return fee.amount(n) <= self.cap }
}
fn test_cap() { prop.check_int(Cap(5),23,50,0,99) }
''')
        invoke("property", 1, "cap.sd", "--isolated", "--save", "cap.json")
        policy.update(baseline="cap.json", baseline_sha256=digest("cap.json"), editable="fee.sd",
                      min_user_proofs=0, protected=[dict(file="cap.sd",sha256=digest("cap.sd"))],
                      mutation=False, function="", min_mutants=0)
        (work/"cap-policy.json").write_text(json.dumps(policy))
        (work/"fee.sd").write_text("pub fn amount(n: int) -> int { return 5 }")
        cap = invoke("property-repair", 0, "cap.sd", "--verify-repair", "cap-policy.json", digest("cap-policy.json"))
        assert len(cap["gates"]) == 6
        print("Step 28 acceptance passed with controls")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--output", type=Path, help="run extended controls and retain evidence in a fresh directory")
    args = parser.parse_args()
    if args.output:
        args.output.mkdir(parents=True)
    check(args.compiler.resolve(), args.output)
