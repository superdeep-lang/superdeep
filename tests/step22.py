"""Exercise Step 22 through the public CLI, offline cache and editor protocol."""
import json
import os
from pathlib import Path
import subprocess as sp
import sys
from lsp import Client

compiler = Path(sys.argv[1]).resolve()
root = Path(sys.argv[2]).resolve()
project = root / "app"
project.mkdir()


def run(*args, error=None, offline=False):
    env = dict(os.environ, PATH="") if offline else os.environ
    p = sp.run([compiler, *args], cwd=project, capture_output=True, timeout=30, env=env)
    if error:
        assert p.returncode == 1 and error in p.stderr, (p, error)
    else:
        assert p.returncode == 0, p
    return p.stdout


def packages():
    def git(*args):
        return sp.check_output(["git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
                                "-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false",
                                *args], cwd=repo).decode().strip()

    repo = root / "repo"
    repo.mkdir()
    git("init", "-q", "--object-format=sha1")
    sub = repo / "child"
    sub.mkdir()
    (sub / "lib.sd").write_text("pub fn get()->int{return 41}")
    (repo / "superdeep.toml").write_text('[dependencies]\nchild={path="child"}\n')
    (repo / "lib.sd").write_text('import "pkg:child"\npub fn get()->int{return child.get()+1}')
    git("add", ".")
    git("commit", "-qm", "dependency")
    pin = git("rev-parse", "HEAD")
    (repo / "lib.sd").write_text("pub fn get()->int{return 1}")
    git("commit", "-qam", "conflict")
    other = git("rev-parse", "HEAD")
    main = project / "main.sd"
    main.write_text('import "pkg:left"\nimport "pkg:right"\nfn main(){println(left.get()+right.get())}')
    manifest = project / "superdeep.toml"
    manifest.write_text('[dependencies]\nright={path="../right"}\nleft={path="../left"}\n')
    edge = '[dependencies]\nshared={git="../repo",rev="' + pin + '"}\n'
    for alias in ["left", "right"]:
        d = root / alias
        d.mkdir()
        (d / "lib.sd").write_text('import "pkg:shared"\npub fn get()->int{return shared.get()}')
        (d / "superdeep.toml").write_text(edge)
    lock = project / "sdeep.lock"
    run("lock", error=b"deep fetch")
    run("fetch")
    assert not lock.exists()
    assert run("lock") == b"locked 4 dependencies\n"
    first = lock.read_bytes()
    assert [row.split(b"\t")[0] for row in first.splitlines()[1:]] == [b"child", b"left", b"right", b"shared"]
    assert pin.encode() in first
    repo.rename(root / "gone")
    run("lock")
    assert lock.read_bytes() == first
    run("check", offline=True)
    assert run("run") == b"84\n"
    main.write_text('import "pkg:shared"\nfn main(){}')
    run("check", offline=True, error=b"undeclared package")
    right = root / "right/superdeep.toml"
    right.write_text(edge + "# changed manifest\n")
    run("check", offline=True, error=b"mismatch")
    right.write_text(edge.replace(pin, other))
    run("lock", error=b"conflicting")
    right.write_text(edge.replace(pin, other).replace("shared", "alternate"))
    run("fetch", error=b"conflicting pinned revisions")
    right.write_text('[dependencies]\nright={path="."}\n')
    for command in ("lock", "fetch"):
        run(command, error=b"cycle")
    assert lock.read_bytes() == first


def bench():
    (project / "superdeep.toml").write_text('entry="main.sd"\n')
    (project / "main.sd").write_text('fn bench_fast(){println("ignored")}\nfn bench_bad(){assert(false)}')
    rows = json.loads(run("bench", "--filter", "fast", "--rounds", "6", "--json", "--release"))
    row, = rows["benchmarks"]
    assert row["name"] == "bench_fast" and row["ok"] and rows["failed"] == 0 and row["rounds"] == 6
    assert 0 <= row["min_ns"] <= row["median_ns"] <= row["p95_ns"] and row["ops_per_sec"] >= 0
    assert json.loads(run("bench", "--filter", "none", "--allow-empty","--json"))["benchmarks"] == []
    assert b"ops/s" in run("bench", "main.sd", "--filter", "fast")
    run("bench", "--rounds", "0", error=b"--rounds")
    run("bench", "--filter", "bad", error=b"bench_bad")
    (project / "main.sd").write_text('fn bench_wrong(x:int){}')
    run("bench", error=b"take no arguments")


def editor():
    source = '''@derive(Eq, Debug, Json)
struct Point { x: int }
fn answer() -> int { return 42 }
fn main() {
    let p = Point(answer())
    println(f"{p.debug()} {answer()}")
    assert(p == as_Ok(Point.from_json(p.to_json())))
}
'''
    path = project / "main.sd"
    path.write_text(source)
    client = Client(compiler)
    client.initialize()
    uri = path.as_uri()
    try:
        errors = client.open(uri, source)
        assert not [d for d in errors if d["severity"] == 1], errors
        for line, name, target in [(5, "debug", 0), (5, "answer", 2), (6, "from_json", 0), (6, "to_json", 0)]:
            args = dict(textDocument={"uri": uri}, position=dict(line=line, character=source.splitlines()[line].index(name)))
            info = client.request("textDocument/hover", **args)
            assert name in info["contents"]["value"], info
            result = client.request("textDocument/definition", **args)
            assert result["range"]["start"]["line"] == target, result
        bad = client.change(uri, 2, source.replace("{answer()}", "{unknown}"))
        assert any("unknown" in d["message"] and d["range"]["start"]["line"] == 5 for d in bad["diagnostics"])
    finally:
        client.stop()


{"packages": packages, "bench": bench, "editor": editor}[sys.argv[3]]()
