"""Step 25 black-box compiler tests. The shipping runner only needs deep."""
from hashlib import sha256
import json
from pathlib import Path
import shutil
import subprocess as sp
import sys
from tempfile import TemporaryDirectory

if not __debug__:
    raise SystemExit("Run the QA regression harness with Python assertions enabled")
compiler = Path(sys.argv[1]).resolve()
fixtures = Path(__file__).parent.resolve()


def call(*args, code=0, exe=compiler):
    r = sp.run([exe, *args], cwd=work, capture_output=True, timeout=120)
    assert r.returncode == code, (args, r.returncode, r.stderr[:1000], r.stdout[-1200:])
    return r.stdout.decode()


def qa(code, *args, entry="main.sd"):
    d = json.loads(call("qa", entry, *args, "--json", code=code))
    assert d["ok"] == (code == 0) and d["status"] == ["passed", "failed", "incomplete"][code], d
    return d


def blocked(d, text):
    assert any(text in s for s in d["blockers"]), d["blockers"]


def write(text, name="main.sd"):
    (work / name).write_text(text)


def replay():
    # QA-07, QA-08. Zero fails for a different reason than the original.
    bad = (fixtures / "step25_freight.sd").read_text()
    write(bad)
    d = qa(1, "--save", "bad.json")
    prop = d["tests"][0]["property"]
    assert (prop["trial"], prop["original"], prop["reduced"], prop["rule"]) == (7, "59", "50", "fee-cap"), prop
    (work / "other").mkdir()
    write(bad, "other/main.sd")
    d = qa(1, "--replay", "bad.json", entry="other/main.sd")
    assert d["stats"]["selected"] == 1 and d["stats"]["property_trials"] == 0
    assert d["tests"][0]["property"] == prop
    assert "original=59 passed=false reduced=50 passed=false" in d["tests"][0]["result"]["message"]
    assert qa(1, "--failed", "bad.json")["stats"]["property_trials"] == 8
    write(bad.replace("n >= 50", "n == 50"))
    assert "original=59 passed=true reduced=50 passed=false" in qa(1, "--replay", "bad.json")["tests"][0]["result"]["message"]
    fixed = bad.replace("return 9", "return 5")
    write(fixed)
    d = qa(0, "--release", "--replay", "bad.json")
    assert d["stats"]["property_trials"] == 0 and d["tests"][0]["property"] == prop
    # Fixing the cap leaves a separate defect. The audit must still
    # generate fresh orders and find it, even after a successful replay.
    audit = qa(1, "--changed", "bad.json")
    other = audit["tests"][0]["property"]
    assert other["rule"] == "empty-order" and other["original"] == "0" and not audit["misses"]
    write(bad.replace("if n >= 50 { return 9 }", "if n == 0 { return 0 }"))
    assert qa(0, "--changed", "bad.json")["stats"]["property_trials"] == 50
    raw = (work / "bad.json").read_text()
    for key, value, message in [("schema", 2, "generator schema"), ("original", "0", "checksum")]:
        data = json.loads(raw)
        item = data["snapshot"]["records"][0]
        token = json.loads(item["token"])
        token[key] = value
        item["token"] = json.dumps(token, separators=(",", ":"))
        write(json.dumps(data, separators=(",", ":")), "tampered.json")
        blocked(qa(2, "--replay", "tampered.json"), message)
    write(bad.replace("0, 99", "0, 98"))
    blocked(qa(2, "--replay", "bad.json"), "incompatible test")
    write(bad.replace("n == 0", "n == 1"))
    blocked(qa(2, "--replay", "bad.json"), "predicate identity")
    write("fn test_other() {assert(true)}")
    blocked(qa(2, "--replay", "bad.json"), "missing baseline case test_freight")
    blocked(qa(2, "--save", "bad.json"), "exclusively save")
    assert raw == (work / "bad.json").read_text()
    # A code change can preserve the case declaration yet drift in a
    # controlled dependency. Do not bless a replay under another trace.
    setup = """import std.sim
fn setup() {var w = sim.world(10, 1) w.advance(5)}
"""
    traced = setup + bad.replace(") { prop.check_rule", ") { setup() prop.check_rule")
    write(traced)
    qa(1, "--deterministic", "--save", "trace.json")
    write(traced.replace("return 9", "return 5").replace("advance(5)", "advance(6)"))
    blocked(qa(2, "--deterministic", "--replay", "trace.json"), "controlled events changed")
    types = (fixtures / "step20_prop.sd").read_text().split("fn main()")[0]
    write(types + """
fn test_number(){prop.check_int(Limit(7),42,8,10,99)}
fn test_text(){prop.check_str(Length(0),123,8,9)}
fn test_vec(){prop.check_vec(Small(6),77,16,12,50,100)}
fn test_pair(){prop.check_int(Limit(100),42,1,0,99) prop.check_int(Limit(7),42,8,10,99)}
""")
    first = qa(1, "--save", "types.json")
    again = qa(1, "--replay", "types.json")
    assert again["stats"]["failed"] == 4 and again["stats"]["property_trials"] == 1
    assert again["tests"][-1]["property"]["ordinal"] == 2
    assert [r["property"] for r in first["tests"]] == [r["property"] for r in again["tests"]]


def impact():
    # QA-09. An imported dependency changes two calls away.
    write("import middle\nfn test_price(){assert(middle.price()==5)}\nfn test_other(){assert(true)}")
    write("import leaf\npub fn price()->int{return leaf.value()}", "middle.sd")
    write("pub fn value()->int{return 5}", "leaf.sd")
    qa(0, "--save", "graph.json")
    write("pub fn value()->int{return 9}", "leaf.sd")
    d = qa(1, "--changed", "graph.json")
    assert d["predicted"] == ["test_price"] and not d["misses"] and d["stats"]["executed"] == 2, d
    write("pub fn value()->int{return 5}", "leaf.sd")
    write("pub fn other()->int{return 0}", "unrelated.sd")
    d = qa(0, "--changed", "graph.json")
    assert not d["predicted"] and d["stats"]["executed"] == 2
    # QA-10 and QA-11. Host data and provider changes always run fresh.
    write('fn test_file(){assert(read_file("fixture.txt")=="ready")}\nfn test_other(){assert(true)}')
    write("ready", "fixture.txt")
    qa(0, "--fixture", "fixture.txt", "--save", "files.json")
    write("stale", "fixture.txt")
    d = qa(1, "--fixture", "fixture.txt", "--changed", "files.json")
    assert len(d["predicted"]) == 2 and not d["misses"]
    write("ready", "fixture.txt")
    assert qa(0, "--fixture", "fixture.txt", "--changed", "files.json")["predicted"] == ["test_file"]
    write('import std.qa\nfn test_endpoint(){if qa.provider()=="live" {assert(read_file("fixture.txt")=="healthy")}}')
    qa(0, "--provider", "fake", "--save", "endpoint.json")
    d = qa(1, "--provider", "live", "--changed", "endpoint.json")
    assert d["context"]["provider"] == "live" and d["predicted"] == ["test_endpoint"]
    write("healthy", "fixture.txt")
    qa(0, "--provider", "live", "--changed", "endpoint.json")


def proofs():
    # QA-12 and QA-31. Keep both the witness and the original rule.
    src = """pub verified fn freight(n:int)->int requires(n>=0 and n<=99) ensures(result<=5) {
    if n>=50 {return 9}
    return 5
}
fn test_freight(){assert(freight(0)==5)}
"""
    write(src)
    d = qa(1)
    assert d["stats"]["attempted"] == 0
    w = d["roots"][0]["witnesses"][0]
    assert w["kind"] == "ensures" and w["site"] and {"name": "n", "value": 64} in w["values"], w
    write(src.replace("return 9", "return 5"))
    counts = qa(0, "--save", "proof.json")["roots"][0]["user"]
    assert counts["discharged"] == counts["total"] >= 2, counts
    write(src.replace("result<=5", "result<=9"))
    d = qa(2, "--changed", "proof.json")
    blocked(d, "changed or removed contract")
    assert "freight" in str(d["blockers"]) and d["stats"]["proof_failures"] == 0
    write(src.replace("return 9", "return 4"))
    qa(0, "--changed", "proof.json")


def control():
    # QA-26. A shared work directory reveals an order dependency.
    write("""import std.fs
fn test_read(){assert(not fs.exists("leak"))}
fn test_write(){assert(is_Ok(fs.write_file("leak","reserved")))}
""")
    assert qa(1, "--reverse")["tests"][-1]["case"]["id"] == "test_read"
    (work / "leak").unlink()
    for order in [[], ["--reverse"]]:
        assert qa(0, "--isolated", *order)["stats"]["passed"] == 2
        assert not (work / "leak").exists()
    # QA-28 and QA-33. Uncontrolled dependencies are found transitively.
    write("import std.time\nfn helper()->int{return time.unix_ms()}\nfn test_clock(){assert(helper()>0)}")
    blocked(qa(2, "--deterministic"), "os_clock")
    write('import std.qa\nfn test_table(){qa.example("paid") qa.example("paid")}')
    blocked(qa(2), "duplicate or invalid example paid")
    example = fixtures / "step25.sd"
    rows = ["--require-row", "test_retry/lost", "--require-row", "test_retry/retry"]
    blocked(qa(2, "--require-row", "test_retry/missing", entry=example), "missing required row test_retry/missing")
    traces = []
    for mode in [[], ["--fast"], ["--release"]]:
        d = qa(0, "--deterministic", "--isolated", *rows, *mode, entry=example)
        r = d["tests"][0]["result"]
        assert d["stats"]["examples"] == 2
        assert r["rows"] == ["lost", "retry"] and "advance 25" in r["trace"]
        traces.append(r["trace"])
    assert len(set(traces)) == 1


def parity():
    # QA-32. Build and execute the kernels, then pass each target's actual
    # observations to the same Superdeep oracle. Only the negative Wasm
    # control receives a deliberately altered boundary.
    kernel = "pub fn freight(n:int)->int{if n>=50{return 9} return 5}"
    write(kernel, "kernel.sd")
    write("import kernel\nfn main(){for i in 0..100{println(kernel.freight(i))}}", "native.sd")
    native = {}
    for mode in ["debug", "fast", "release"]:
        flags = [] if mode == "debug" else ["--" + mode]
        native["native/" + mode] = call("run", "native.sd", *flags)
    write("""import {instantiate} from './kernel.mjs';
import {readFileSync} from 'node:fs';
const api = await instantiate(readFileSync('kernel.wasm'));
for(let i=0;i<100;i++) console.log(String(api.freight(i)));
""", "host.mjs")
    hosts = [host for host in ["node", "bun"] if shutil.which(host)]
    for wrong in [False, True]:
        if wrong:
            write(kernel.replace("if n>=50", "if n==50{return 8} if n>=50"), "kernel.sd")
        targets = dict(native)
        call("build", "kernel.sd", "--target", "wasm32", "--release", "-o", "kernel.wasm")
        call("bind", "kernel.sd", "--wasm", "-o", "kernel.mjs")
        for host in hosts:
            targets["wasm/" + host] = call("host.mjs", exe=host)
        cases = ["import std.qa"]
        for i, (name, output) in enumerate(targets.items()):
            values = [int(v) for v in output.splitlines()]
            assert len(values) == 100
            cases.append(f'''fn test_target_{i}(){{
    let values={values}
    for n in 0..100 {{
        let expected = 5 + 4 * (n / 50)
        qa.compare_int("{name}",n,values[n],expected)
    }}
}}''')
        write("\n".join(cases))
        d = qa(1 if wrong and hosts else 0)
        assert d["stats"]["failed"] == (len(hosts) if wrong else 0)
        if wrong:
            for host, test in zip(hosts, d["tests"][3:]):
                assert test["result"]["message"] == f"wasm/{host} input=50 expected 9, actual 8", test
    print("parity hosts", hosts)


def adapters():
    # QA-41, QA-42. Every protocol fault comes from a real child process.
    write("fn test_local(){assert(true)}")

    def build(src):
        call("build", src, "-o", "driver")
        pin = sha256((work / "driver").read_bytes()).hexdigest()
        return ["--adapter", "driver", pin, "--adapter-case", "sum"]

    args = build(fixtures / "step25_adapter.sd")
    d = qa(0, *args, "--save", "adapter.json")
    assert d["stats"]["adapter_passed"] == d["stats"]["adapter_requested"] == 1
    a = d["adapter"]
    assert a["engine"] == "arithmetic/1" and a["items"][0]["status"] == "passed"
    assert a["run"] == d["context"]["adapter"]["run"]
    assert qa(0, *args, "--changed", "adapter.json")["adapter"]["run"] != a["run"]
    blocked(qa(2, "--changed", "adapter.json"), "required inventory")
    assert qa(1, *args, "--adapter-case", "unknown")["adapter"]["items"][1]["status"] == "failed"
    args[2] = "0" * 64
    assert "digest" in call("qa", "main.sd", *args, "--json", code=2)
    write("""import std.adapter
import std.time
import std.process
fn main(){
    let q = adapter.request()
    let fault = q.capability
    var items = Vec[adapter.Item]()
    if q.phase=="run" {
        if fault=="oversize" {for i in 0..8193 {print("0123456789abcdef0123456789abcdef")} return}
        if fault=="timeout" {time.sleep_ms(2000)}
        if fault=="malformed" {println("hello") return}
        if fault!="missing" {push(inout items,adapter.Item("sum","passed",""))}
        if fault=="duplicate" {push(inout items,adapter.Item("sum","passed",""))}
        if fault=="extra" {push(inout items,adapter.Item("other","passed",""))}
    }
    let id = if fault=="stale" {"previous"} else {q.run}
    let version = if fault=="version" {2} else {1}
    let r = adapter.Response(version,id,q.phase,q.target,q.capability,"stub/1",fault!="partial",move(items))
    println(r.to_json())
    if fault=="nonzero" and q.phase=="run" {flush() process.exit(3)}
}
""", "fake.sd")
    args = build("fake.sd")
    for fault, why in [
        ("missing", "missing adapter IDs sum tax"),
        ("duplicate", "duplicate adapter ID sum"),
        ("extra", "unknown adapter ID"),
        ("stale", "stale adapter run ID"),
        ("version", "unsupported adapter version"),
        ("partial", "incomplete adapter response"),
        ("timeout", "adapter deadline exceeded"),
        ("oversize", "exceeds 256 KiB"),
        ("nonzero", "adapter process status 3"),
        ("malformed", "invalid adapter response"),
    ]:
        extra = ["--adapter-case", "tax"] if fault == "missing" else []
        d = qa(2, *args, "--adapter-capability", fault, "--timeout-ms", "500", *extra)
        assert d["adapter"] is None and d["stats"]["passed"] == 1
        assert d["stats"]["adapter_passed"] == d["stats"]["adapter_failed"] == 0
        blocked(d, why)


with TemporaryDirectory() as temp:
    work = Path(temp)
    replay()
    impact()
    proofs()
    control()
    parity()
    adapters()
    print("Step 25 passed with controls")
