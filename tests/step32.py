"""Exercise the real CLI, object compiler and stdio editor with private caches."""
import json
import os
from pathlib import Path
import subprocess as sp
import sys
from lsp import Client

compiler = Path(sys.argv[1]).resolve()
work = Path(sys.argv[3]).resolve()
main, mid, leaf = (work / n for n in ("main.sd", "middle.sd", "leaf.sd"))


def run(action, *opts, ok=True):
    # Keep exercising the split LLVM object cache even on direct hosts.
    if "--fast" in opts and action in ("run", "build", "test"):
        opts = (*opts, "--backend=llvm")
    env = dict(os.environ, SDEEP_INCREMENTAL_TRACE="1", TMPDIR=str(work))
    p = sp.run([compiler, action, "main.sd", *opts], cwd=work, env=env, capture_output=True,
               text=True, timeout=120)
    assert p.returncode == (0 if ok else 1), (action, opts, p.returncode, p.stderr, p.stdout)
    return p.stdout, p.stderr


def misses(log, kind):
    prefix = f"incremental {kind} miss "
    return {Path(line[len(prefix):]).name for line in log.splitlines() if line.startswith(prefix)}


def objects():
    main.write_text('import middle\nfn main(){println(middle.value())}\n'
                    'fn test_agent(){assert(middle.value() > 0)}\n')
    mid.write_text('import leaf\npub fn value()->int{return leaf.read()+1}\n')
    leaf.write_text('pub fn read()->int{return 1}\n')
    out, log = run("run", "--fast")
    assert out == "2\n" and misses(log, "object") == {"<runtime>", "<entry>", "leaf.sd", "middle.sd", "main.sd"}, log
    run("build", "--fast", "-o", "first")
    leaf.write_text('pub fn read()->int{return 301 + 2}\n')
    out, log = run("run", "--fast")
    assert out == "304\n", out
    for stage in ("parse", "checked", "llvm", "object"):
        assert misses(log, stage) == {"leaf.sd"}, log
    assert sp.check_output([work / "first"]) == b"2\n"
    assert not misses(run("run", "--fast")[1], "object")
    assert "main.sd" in misses(run("run", "--fast", "--workers", "2")[1], "object")
    for command, flags in [("test", ["--filter", "agent"]), ("qa", ["--json"])]:
        run(command, "--fast", *flags)
        leaf.write_text(leaf.read_text().replace("301", "302") + "\n")
        result, log = run(command, "--fast", *flags)
        assert misses(log, "object") == {"leaf.sd"}, log
        assert ("1 passed" in result if command == "test" else json.loads(result)["ok"]), result
    run("check")
    run("run", "--fast")
    cache = next(work.glob("sdeep-artifacts-*"))
    assert cache.stat().st_mode & 0o077 == 0
    for prefix in ["surface", "parse", "checked", "llvm", "object"]:
        files = list(cache.glob(prefix + "-*"))
        assert files, prefix
        for file in files:
            data = bytearray(file.read_bytes())
            data[len(data)//2] ^= 1
            file.write_bytes(data)
        run("check")
        assert run("run", "--fast")[0] == "305\n"
        assert not misses(run("run", "--fast")[1], "object")
    for file in cache.glob("object-*"):
        file.unlink()
    assert run("run", "--fast")[0] == "305\n"
    # Same library, different root declaration count and concrete Option ID.
    mid.write_text("import leaf pub fn value()->int{return as_Some(leaf.read())}")
    leaf.write_text("pub fn read()->Option[int]{return Option.Some(17)}")
    assert run("run", "--fast")[0] == "17\n"
    main.write_text(main.read_text() + "fn extra(){}\n")
    assert run("run", "--fast")[0] == "17\n"
    leaf.unlink()
    for command in ("check", "run"):
        assert "leaf" in run(command, *(["--fast"] if command == "run" else []), ok=False)[1]


def invalidation():
    # After a successful compact check, body errors still belong to the
    # edited leaf. Arity errors belong to the nearest unchanged caller.
    main.write_text("import middle fn main(){println(middle.read())}")
    mid.write_text("import leaf pub fn read()->int{return leaf.answer()}")
    leaf.write_text("pub fn answer()->int{return 42}")
    run("check")
    run("check")
    for src, file, message in [
        ('pub fn answer()->int{return "42"}', "leaf.sd", "int"),
        ("pub fn answer(n:int)->int{return n}", "middle.sd", "expects 1 arguments"),
    ]:
        leaf.write_text(src)
        for _ in range(2):
            _, log = run("check", ok=False)
            assert file in log and message in log, log
    mid.write_text("import leaf pub fn read()->int{return leaf.answer(42)}")
    run("check")
    run("check")
    main.write_text('import middle\nverified fn main(){println(middle.read())}\n')
    for good, change, use, error in [
        ("pub struct R{n:int}", ("n:int", "x:int"), "leaf.R(8).n", "field"),
        ("pub enum Flag{Off,On}", ("On", "Other"), "match leaf.Flag.On {Off => 0, On => 1}", "On"),
        ("pub fn n()->int{return 1}", ("int{return 1", 'str{return "x"'), "leaf.n()", "int"),
        ("pub fn id[T](x:T)->T{return x}", ("return x", 'return "bad"'), "leaf.id(1)", "int"),
        ("pub fn n(i:int)->int requires(i>=1){return i}", (">=1", ">=2"), "leaf.n(1)", "requires"),
        ("pub verified fn n(i:int)->int ensures(result==i){return i}", ("==i", "==i+1"), "leaf.n(1)", "ensures"),
        ("pub trait Count {fn total(self)->int{return 8}}", ("return 8", 'return "bad"'), "X(1).total()", "int"),
    ]:
        more = "struct X{n:int} impl leaf.Count for X{}" if "trait" in good else ""
        mid.write_text(f"import leaf\n{more}\npub verified fn read()->int{{return {use}}}\n")
        leaf.write_text(good)
        run("check")
        run("check")
        leaf.write_text(good.replace(*change))
        _, log = run("check", ok=False)
        assert {"main.sd", "middle.sd", "leaf.sd"} <= misses(log, "checked") and error in log, log
        run("check", ok=False)
        leaf.write_text(good)
        run("check")
    # The old proof is valid only for the old source and exact imports.
    mid.write_text("import leaf\npub verified fn read()->int{return leaf.index()}\n")
    leaf.write_text("pub verified fn index()->int ensures(result==1){return 1}")
    run("verify", "--json")
    leaf.write_text(leaf.read_text().replace("return 1", "return 2"))
    for _ in range(2):
        data = json.loads(run("verify", "--json", ok=False)[0])
        assert not data["ok"] and any(not o["discharged"] for o in data["obligations"])


def editor():
    source = '''import leaf
trait Read { fn read(self)->int }
struct Item { count:int }
impl Read for Item { fn read(self)->int{return self.count} }
impl Item { fn inc(self)->int{return self.count+1} }
fn main(){
    let row=Item(3)
    if true {let hidden=1}
    println("📚") println(row.read())
    println(leaf.value())
}
'''
    lib = "pub fn value()->int{return 1} fn secret(){}"
    leaf.write_text(lib)
    main.write_text(source)
    c = Client(compiler)
    uri = main.as_uri()
    doc = dict(uri=uri)
    c.initialize()

    def point(text, before):
        pre = text[:text.index(before)+len(before)]
        return dict(line=pre.count("\n"), character=len(pre.split("\n")[-1].encode("utf-16-le"))//2)

    def labels(text, before):
        return {r["label"] for r in c.request("textDocument/completion", textDocument=doc, position=point(text, before))}
    try:
        assert not c.open(uri, source)
        assert {"count", "read", "inc"} <= labels(source, "println(row.")
        names = labels(source, 'println("📚") println(')
        assert "row" in names and "hidden" not in names, names
        exports = labels(source, "println(leaf.")
        assert "value" in exports and "secret" not in exports
        hit, = c.request("workspace/symbol", query="VaLuE")
        assert hit["location"]["uri"] == leaf.as_uri(), hit
        bad = source.replace("row.read", "rwo.read")
        issue = c.change(uri, 2, bad)["diagnostics"][0]
        assert issue["range"]["start"] == point(bad, 'println("📚") println('), issue
        fixes = c.request("textDocument/codeAction", textDocument=doc, range=issue["range"], context={"diagnostics":[issue]})
        assert fixes and fixes[0]["edit"]["changes"][uri][0]["newText"] == "row", (issue, fixes)
        partial = source.replace("row.read()", "row.")
        c.change(uri, 3, partial)
        assert "read" in labels(partial, "println(row.")
        c.change(uri, 4, "import std.")
        assert {"net", "http", "tls", "qa"} <= labels("import std.", "std.")
        bounds = "verified fn at(s:str,i:int)->int{return s[i]} fn main(){}"
        issue = c.change(uri, 5, bounds)["diagnostics"][0]
        fix, = c.request("textDocument/codeAction", textDocument=doc, range=issue["range"], context={})
        assert "requires" in fix["edit"]["changes"][uri][0]["newText"]
        assert not c.change(uri, 6, source)["diagnostics"]
        assert not c.open(leaf.as_uri(), lib.replace("value", "other"))
        assert "value" in c.diagnostics(uri)["diagnostics"][0]["message"]
        assert "other" in labels(source, "println(leaf.")
        assert not c.change(leaf.as_uri(), 2, lib)["diagnostics"]
        assert not c.diagnostics(uri)["diagnostics"]
        assert not c.request("workspace/symbol", query="other")
    finally:
        c.stop()


{"editor": editor, "objects": objects, "invalidation": invalidation}[sys.argv[2]]()
