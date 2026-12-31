"""Hermetic pinning, content identity and certificate replay without a network."""
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import subprocess as sp
import sys
from lsp import Client

compiler = Path(sys.argv[1]).resolve()
workspace = Path(sys.argv[2]).resolve()
project = workspace / "app"
project.mkdir()
src = project / "main.sd"
manifest = project / "superdeep.toml"
lock = project / "sdeep.lock"
repo = workspace / "repo"
local = workspace / "local"
repo.mkdir()
local.mkdir()


def invoke(*args, error=None, offline=False, cwd=project):
    env = dict(os.environ, PATH="") if offline else os.environ
    r = sp.run([compiler, *args], cwd=cwd, env=env, capture_output=True, timeout=40)
    if error is not None:
        assert r.returncode == 1 and error in r.stderr and not r.stdout, (args, r)
    else:
        assert r.returncode == 0, (args, r.stderr)
    return r.stdout


def git(*args):
    return sp.check_output(["git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
                            "-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false", *args],
                           cwd=repo).decode().strip()


def certificate():
    record = invoke("verify", "--certificate", offline=True)
    fields = json.loads(record)
    canonical = json.dumps(fields["payload"], separators=(",", ":"), sort_keys=True).encode()
    assert fields["sha256"] == sha256(canonical).hexdigest()
    return record


git("init", "-q", "--object-format=sha1")
(repo / "lib.sd").write_text("pub fn value()->int{return 12}")
git("add", "lib.sd")
git("commit", "-qm", "first")
pin = git("rev-parse", "HEAD")
(repo / "lib.sd").write_text("pub fn value()->int{return 77}")
git("commit", "-qam", "later")
(local / "lib.sd").write_text("import internal\npub fn value()->int{return internal.part()}")
inner = local / "internal.sd"
inner.write_text("pub fn part()->int{return 30}")
src.write_text('import "pkg:one"\nimport "pkg:two"\nfn main(){println(one.value()+two.value())}')
settings = ('[project]\nentry="main.sd"\n[dependencies]\none={path="../local"}\n'
            'two={git="../repo",rev="' + pin + '"}\n')
manifest.write_text(settings)
invoke("verify", error=b"sdeep.lock")
invoke("lock", error=b"deep fetch")
invoke("fetch")
invoke("fetch")
assert not lock.exists()
invoke("lock")
original_lock = lock.read_bytes()
assert pin.encode() in original_lock
invoke("lock")
assert original_lock == lock.read_bytes()
repo.rename(workspace / "disconnected")
assert invoke("run") == b"42\n"
assert invoke("check", offline=True) == b""
record = certificate()
assert record == certificate() == invoke("verify", src, "--certificate", offline=True)
payload = json.loads(record)["payload"]
assert payload["lock_sha256"] == sha256(original_lock).hexdigest()
assert payload["sources"][0]["sha256"] == sha256(src.read_bytes()).hexdigest()
assert str(workspace).encode() not in record
cert = project / "verified.json"
cert.write_bytes(record)
assert b"verified certificate" in invoke("verify", "--check-certificate", cert, offline=True)
cert.write_bytes(record.replace(b'"schema":', b'"schemA":'))
invoke("verify", "--check-certificate", cert, error=b"mismatch")
cert.write_bytes(record)
copy = workspace / "another"
shutil.copytree(project, copy)
assert invoke("verify", "--certificate", cwd=copy, offline=True) == record
old = src.read_text()
src.write_text(old + "\n// edited")
invoke("verify", "--check-certificate", cert, error=b"mismatch")
src.write_text('fn main(){println(1/0)}')
invoke("verify", "--certificate", error=b"unproven")
src.write_text(old)

c = Client(compiler)
c.initialize()
assert not c.open(src.as_uri(), old)
target = c.request("textDocument/definition", textDocument={"uri": src.as_uri()},
                   position={"line": 2, "character": old.splitlines()[2].index("value")})
assert target["uri"] == (local / "lib.sd").as_uri()
assert not c.open(inner.as_uri(), inner.read_text() + " // unsaved")
assert "unsaved edits" in c.diagnostics((local / "lib.sd").as_uri())["diagnostics"][0]["message"]
assert not c.change(inner.as_uri(), 2, inner.read_text())["diagnostics"]
assert not c.diagnostics((local / "lib.sd").as_uri())["diagnostics"]
c.send("textDocument/didClose", dict(textDocument=dict(uri=inner.as_uri())))
c.diagnostics(inner.as_uri())
inner.write_text("pub fn part()->int{return 31}")
assert c.change(src.as_uri(), 2, old)["diagnostics"]
c.stop()
invoke("check", error=b"mismatch")
invoke("lock")
assert original_lock != lock.read_bytes() and record != certificate()
lock.write_bytes(lock.read_bytes() + b"\n")
invoke("verify", error=b"mismatch")
invoke("lock")

cached, = (project / "build/sdeep").glob("*/src/lib.sd")
cache_dir = cached.parent
cache_dir.rename(cache_dir.with_name("moved"))
cache_dir.symlink_to("moved")
invoke("check", error=b"invalid package directory")
invoke("fetch", error=b"invalid package cache directory")
cache_dir.unlink()
cache_dir.with_name("moved").rename(cache_dir)
saved = cached.read_text()
cached.write_text("// modified")
invoke("verify", error=b"mismatch")
invoke("lock", error=b"modified Git package")
cached.write_text(saved)
inner.write_text('import "../app/main.sd"\npub fn part()->int{return 1}')
invoke("lock")
invoke("verify", error=b"invalid import inside package")
inner.unlink()
inner.symlink_to(src)
invoke("lock", error=b"symlink")
for bad in (settings.replace(pin, "HEAD"), settings.replace(pin, pin[:10]),
            settings.replace("../repo", "ssh://host/a"), settings.replace("../repo", "https://user@host"),
            settings + "one={path='foo'}\n"):
    manifest.write_text(bad)
    invoke("lock", error=b"invalid or duplicate")

# Compare source hashes across the SHA-256 padding boundaries.
for size in [54, 55, 56, 63, 64, 65, 119, 120, 128, 257]:
    src.write_bytes(b"fn main(){}" + b" " * (size - 11))
    cert = json.loads(invoke("verify", src, "--certificate"))
    assert cert["payload"]["sources"][0]["sha256"] == sha256(src.read_bytes()).hexdigest()
print("packages and certificates OK")
