"""Black-box QA acceptance cases. Only the compiler test harness uses Python."""
from hashlib import sha256
import json
from pathlib import Path
import subprocess as sp
import sys
from tempfile import TemporaryDirectory

if not __debug__:
    raise SystemExit("Run the QA regression harness with Python assertions enabled")
compiler = Path(sys.argv[1]).resolve()
fixture = Path(__file__).with_suffix(".sd").resolve()


def call(*args, code=0):
    result = sp.run([compiler, *args], cwd=work, capture_output=True, timeout=45)
    assert result.returncode == code, (args, result)
    return result.stdout.decode()


def qa(code, *args, entry="main.sd"):
    output = call("qa", *([entry] if entry else []), *args, "--json", code=code)
    doc = json.loads(output)
    assert doc["schema"] == 1 and doc["kind"] == "qa", doc
    if "stats" in doc:
        config = doc["settings"]
        assert config["build"] == ("release" if "--release" in args else "fast" if "--fast" in args else "debug")
        assert config["include_main"] == ("--main" in args)
        stats = doc["stats"]
        assert stats["attempted"] <= stats["selected"]
        assert stats["executed"] == sum(stats[k] for k in ["passed", "failed", "crashed", "timed_out"])
        assert stats["discovered"] == len(doc["tests"]) == stats["selected"] + stats["excluded"]
        assert 0 <= stats["p50_ns"] <= stats["p95_ns"] <= stats["max_ns"] <= stats["elapsed_ns"]
        assert stats["proof_failures"] == sum(len(r["failures"]) for r in doc["roots"])
        assert sum(t["result"]["trials"] for t in doc["tests"]) == stats["property_trials"]
        assert stats["selected"] == sum(t["result"]["status"] != "excluded" for t in doc["tests"])
    assert doc["status"] == ("listed" if "--list" in args and not code else
                             ["passed", "failed", "incomplete"][code]), doc
    assert doc["ok"] == (doc["status"] == "passed")
    return doc


def results(doc):
    return {row["case"]["id"]: row["result"] for row in doc["tests"]}


with TemporaryDirectory() as directory:
    work = Path(directory)
    src = work / "main.sd"
    # QA-01. Both reasons must survive in both views even on a filtered run.
    bad = 'verified fn item(s:str,i:int)->int{return s[i]}\nfn test_ok(){assert(item("a",0)==97)}'
    good = bad.replace("return s[i]", "if i>=0 and i<len(s){return s[i]} return 0")
    src.write_text(bad)
    miss = qa(1, "--filter", "typo")
    assert miss["stats"]["proof_failures"] == 1 and miss["stats"]["executed"] == 0
    assert "unproven bounds" in miss["roots"][0]["failures"][0]
    assert "matched 0 of 1" in miss["blockers"][0]
    text = call("qa", "main.sd", "--filter", "typo", code=1)
    assert "unproven bounds" in text and "matched 0 of 1" in text
    src.write_text(good)
    assert qa(0, "--filter", "ok")["stats"]["passed"] == 1
    assert qa(2, "--exact", "test_o")["stats"]["executed"] == 0
    assert qa(0, "--list")["stats"]["executed"] == 0
    qa(2, "--timeout-ms", "0")
    qa(2, "--filter", "ok", "--exact", "test_ok")
    assert "missing required case test_removed" in qa(2, "--require", "test_removed")["blockers"]

    # QA-02, 03 and 25. A timeout cannot stop the next fresh process.
    src.write_text('''import std.qa
import std.time
// qa: Same title
fn test_first(){time.sleep_ms(5000)}
// qa: Same title
fn test_last(){println("noise") write(2,"SDEEPQA1") qa.event("done")}
fn test_skip(){qa.event("other") qa.skip("no simulator")}
''')
    report = qa(1, "--timeout-ms", "250", "--require-event", "done", "--require-event", "other")
    assert [t["case"]["title"] for t in report["tests"][:2]] == ["Same title"] * 2
    assert report["stats"]["timed_out"] == report["stats"]["passed"] == report["stats"]["skipped"] == 1
    assert "missing required event other" in report["blockers"]
    skipped = qa(2, "--exact", "test_skip")
    assert "no simulator" in skipped["blockers"][0] and skipped["stats"]["executed"] == 0
    assert qa(0, "--exact", "test_last")["stats"]["passed"] == 1
    src.write_text(src.read_text().replace("5000", "1").replace('qa.skip("no simulator")', 'qa.event("ready")'))
    assert qa(0, "--timeout-ms", "250")["stats"]["passed"] == 3
    assert qa(0, "--exact", "test_first")["stats"]["passed"] == 1

    # QA-04 and 27. An unchanged id is insufficient evidence of idempotence.
    for mode in [[], ["--fast"], ["--release"]]:
        doc = qa(0, *mode, "--require-event", "resumed", "--require-event", "lost-response", entry=fixture)
        assert doc["stats"]["passed"] == 3 and doc["stats"]["property_trials"] == 100
    src.write_text(fixture.read_text().replace('qa.event("lost-response")', 'write(2, "lost-response")'))
    assert "missing required event lost-response" in qa(2, "--require-event", "lost-response")["blockers"]
    src.write_text(fixture.read_text().replace("let before = order.reservations",
                                              "let before = order.reservations\n    order.reservations += 1"))
    result = results(qa(1, "--release"))["test_retry"]
    assert result["message"] == "reservations expected 1, actual 2", result
    assert "main.sd:37:" in result["location"], result

    # QA-05 and 06. Validate the configuration before drawing. An empty
    # vector must not hide a reversed element domain.
    src.write_text('''import std.prop
pub struct Value { bound: int }
impl prop.Property[int] for Value {
    pub fn holds(self, n:int)->bool { return n < self.bound }
}
pub struct Vector { bound:int }
impl prop.Property[Vec[int]] for Vector {
    pub fn holds(self, v:Vec[int])->bool {
        for n in v { if n >= self.bound { return false } }
        return true
    }
}
pub struct Text { limit:int }
impl prop.Property[str] for Text {
    pub fn holds(self, s:str)->bool { return len(s) <= self.limit }
}
fn test_int(){prop.check_int(Value(50),23,1,60,99)}
fn test_vec(){prop.check_vec(Vector(50),77,10,12,60,99)}
fn test_negative_band(){prop.check_int(Value(-100),23,1,-99,-60)}
fn test_bad_range(){prop.check_vec(Vector(0),77,1,0,60,59)}
fn test_negative_size(){prop.check_str(Text(0),1,1,-1)}
fn test_valid(){
    prop.check_str(Text(9),1,17,9)
    prop.check_vec(Vector(100),77,11,12,60,99)
    prop.check_int(Value(100),23,8,60,99)
}
''' + "".join(f"fn test_bad_{k}_{i}(){{prop.check_{k}({p},1,{n},{bounds})}}\n"
              for i, n in enumerate([0, -1]) for k, p, bounds in [
                  ("int", "Value(1)", "60,99"), ("vec", "Vector(1)", "0,60,99"),
                  ("str", "Text(1)", "0")]))
    props = results(qa(1))
    for name, row in props.items():
        if name.startswith("test_bad_") and name != "test_bad_range":
            assert row["message"] == "property trials must be positive" and row["trials"] == 0
    assert props["test_bad_range"]["message"] == "reversed range"
    assert props["test_negative_size"]["message"] == "negative string limit"
    assert props["test_int"]["message"].endswith("input=60"), props
    assert props["test_vec"]["message"].endswith("input=[60]")
    assert props["test_negative_band"]["message"].endswith("input=-60")
    assert qa(0, "--exact", "test_valid")["stats"]["property_trials"] == 36

    # QA-29 and 30. The same strict scope as verify, independent of filtering.
    src.write_text('import std.prop\nfn test_run(){assert(true)}')
    root = work / "proof.sd"
    root.write_text(good)
    controls = qa(0, "--proof", root)
    # Step 28 discharged the generator's optional checks. Retain both
    # controls so optional unresolved checks cannot disappear from reports.
    prop = controls["roots"][0]["embedded"]
    assert prop["total"] == prop["discharged"] > 0 and prop["failed"] == 0, controls
    src.write_text('import std.sim\nfn test_run(){assert(true)}')
    controls = qa(0, "--proof", root)
    # Step 35 discharged the remaining simulator indices. Keep a
    # separate module with optional unresolved checks as a control.
    simulator = controls["roots"][0]["embedded"]
    assert simulator["total"] == simulator["discharged"] > 0 and simulator["failed"] == 0, controls
    src.write_text('import std.cli\nfn test_run(){assert(true)}')
    controls = qa(0, "--proof", root)
    embedded = controls["roots"][0]["embedded"]
    assert embedded["total"] > embedded["discharged"] and embedded["failed"] == 0, controls
    assert controls["roots"][1]["user"]["required"] > 0
    assert "missing.sd" in qa(2, "--proof", root, "--proof", "missing.sd")["blockers"][0]
    root.write_text(bad.replace("verified ", ""))
    failure = qa(1, "--proof", root)
    assert failure["stats"]["passed"] == failure["roots"][1]["user"]["failed"] == 1

    # Pin exact test bytes from an independent caller, including imported helpers.
    helper = work / "helper.sd"
    helper.write_text('fn test_run(){assert(true)}')
    src.write_text('import helper\nfn test_run(){assert(true)}')
    pin = sha256(helper.read_bytes()).hexdigest()
    assert set(results(qa(0, "--pin", "helper.sd", pin))) == {"test_run", "helper.sd::test_run"}
    helper.write_text("fn test_run(){}")
    stale = qa(2, "--pin", "helper.sd", pin)
    assert stale["stats"]["executed"] == 0 and "digest changed" in stale["blockers"][0]
    src.write_text("fn test_run(){}")
    assert "missing from suite" in qa(2, "--pin", "helper.sd", pin)["blockers"][0]

    # No completion, no success. User output may be arbitrary binary.
    src.write_text(r'''import std.process
fn test_closed(){close(2)}
fn test_exit(){process.exit(0)}
fn test_bytes(){write(2,"noise") fail("bad\xFF\0猫")}
fn test_large(){for i in 0..17000{print("''' + "x" * 1024 + '''")}}
fn main()->int{return 1}''')
    rows = results(qa(1, "--main"))
    assert rows["test_closed"]["status"] == "incomplete"
    assert rows["test_exit"]["status"] == rows["main"]["status"] == "failed"
    assert rows["test_bytes"]["message"] == r"bad\xff\x00猫", rows
    assert rows["test_large"]["status"] == "incomplete" and "16 MiB" in rows["test_large"]["message"]
    src.write_text('fn main()->int{return 0}')
    qa(2)
    qa(0, "--main")
    src.write_text("fn test_generic[T](){} fn test_other(){}")
    assert "type parameters" in qa(2)["roots"][0]["error"]

    # Package code gets a separate scope. It cannot register a project test.
    (work / "superdeep.toml").write_text('[project]\nentry="main.sd"\n[dependencies]\nlib={path="dep"}\n')
    (work / "dep").mkdir()
    (work / "dep/lib.sd").write_text('pub fn item(s:str,i:int)->int{return s[i]} fn test_noise(){fail("package")}')
    src.write_text('import "pkg:lib"\nfn test_local(){assert(lib.item("a",0)==97)}')
    call("lock")
    doc = qa(0, entry=None)
    assert doc["stats"]["discovered"] == 1 and doc["roots"][0]["package"]["total"] > 0
    assert qa(1, "--proof", "main.sd")["roots"][1]["package"]["failed"] == 1

print("QA-01 through QA-06, QA-25, QA-27, QA-29 and QA-30 passed with controls")
