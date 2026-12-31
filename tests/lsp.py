"""Drive the real stdio server. No editor plugins or external packages."""
import json
from pathlib import Path
import signal
import subprocess
import sys


class Client:
    def __init__(self, compiler):
        self.process = subprocess.Popen([compiler, "lsp"], stdin=subprocess.PIPE,
                                        stdout=subprocess.PIPE)
        self.sequence = 0

    def send(self, method, params, request_id=None):
        body = dict(jsonrpc="2.0", method=method, params=params)
        if request_id is not None:
            body["id"] = request_id
        self.frame(json.dumps(body).encode())

    def frame(self, payload):
        pipe = self.process.stdin
        pipe.write(f"Content-Length: {len(payload)}\r\n\r\n".encode() + payload)
        pipe.flush()

    def read(self):
        pipe = self.process.stdout
        header = pipe.readline()
        assert header.startswith(b"Content-Length: "), header
        size = int(header.split(b":")[1])
        assert pipe.readline() == b"\r\n"
        result = json.loads(pipe.read(size))
        assert result["jsonrpc"] == "2.0"
        return result

    def request(self, method, **params):
        self.sequence += 1
        self.send(method, params, self.sequence)
        result = self.read()
        assert result["id"] == self.sequence and "result" in result, result
        return result["result"]

    def initialize(self):
        caps = self.request("initialize", capabilities={})["capabilities"]
        assert caps["textDocumentSync"]["change"] == 1 and caps["positionEncoding"] == "utf-16"
        for name in ("hover", "definition", "documentFormatting", "documentSymbol"):
            assert caps[name+"Provider"]
        self.send("initialized", {})

    def diagnostics(self, uri):
        msg = self.read()
        assert msg["method"] == "textDocument/publishDiagnostics", msg
        assert msg["params"]["uri"] == uri, msg
        return msg["params"]

    def open(self, uri, text):
        self.send("textDocument/didOpen", dict(textDocument=dict(
            uri=uri, text=text, languageId="superdeep", version=1)))
        return self.diagnostics(uri)["diagnostics"]

    def change(self, uri, version, text):
        self.send("textDocument/didChange", dict(textDocument=dict(uri=uri, version=version),
                                                 contentChanges=[dict(text=text)]))
        result = self.diagnostics(uri)
        assert result["version"] == version
        return result

    def stop(self):
        assert self.request("shutdown") is None
        self.send("exit", {})
        self.process.stdin.close()
        assert self.process.wait(timeout=10) == 0


def symlink_uris(c, folder):
    real = folder / "physical"
    real.mkdir()
    link = folder / "linked # 💡"
    link.symlink_to(real, target_is_directory=True)
    root = link / "main.sd"
    other = link / "helper.sd"
    source = "import helper\nfn local() {}\nfn main() { local() helper.run() }"
    root.write_text(source)
    other.write_text("pub fn run() {}")
    # Keep the client's authority and escaping, even for an unopened import.
    prefix = link.as_uri().replace("file:///", "file://localhost/").replace("%F0", "%f0")
    uri, imported = prefix + "/main.sd", prefix + "/helper.sd"
    assert not c.open(uri, source)

    def definition(name):
        pos = dict(line=2, character=source.splitlines()[2].index(name))
        return c.request("textDocument/definition", textDocument=dict(uri=uri), position=pos)

    assert definition("local")["uri"] == uri
    assert definition("run")["uri"] == imported
    # The overlay opened via the real path must override the same dependency.
    physical = other.resolve().as_uri()
    assert not c.open(physical, "\npub fn run() {}")
    target = definition("run")
    assert target["uri"] == physical and target["range"]["start"]["line"] == 1, target
    other.write_text("pub fn run() { let x: int = true }")
    c.send("textDocument/didClose", dict(textDocument=dict(uri=physical)))
    assert not c.diagnostics(physical)["diagnostics"]
    assert c.diagnostics(imported)["diagnostics"][0]["code"] == "compiler"
    c.send("textDocument/didClose", dict(textDocument=dict(uri=uri)))
    assert not c.diagnostics(uri)["diagnostics"]
    assert not c.diagnostics(imported)["diagnostics"]


def test(compiler, folder):
    signal.alarm(80)
    c = Client(compiler)
    c.frame(b'{"bad":}')
    assert c.read()["error"]["code"] == -32700
    c.send("unknown", {}, "before")
    assert c.read()["error"]["code"] == -32002
    c.initialize()
    c.send("unknown", {}, "a\"b")
    msg = c.read()
    assert msg["id"] == 'a"b' and msg["error"]["code"] == -32601
    folder = folder / "space # 💡"
    folder.mkdir()
    other = folder / "tools.sd"
    other.write_text('''pub struct Row { value: int }
pub enum Color { Red, Blue }
pub trait Reader { fn get(self) -> int }
impl Reader for Row {
    pub fn get(self) -> int { return self.value }
}
pub pure checked total fn ident(x: int) -> int
requires(x >= 0) ensures(result == x) { return x }
''')
    root = folder / "unsaved.sd"
    uri = root.as_uri()
    doc = dict(uri=uri)
    source = '''import tools
struct Local { id: int }
enum Item { A, B }
trait Has { fn get(self) -> int }
impl Has for Local { fn get(self) -> int { return self.id } }
fn generic[R: tools.Reader](x:R)->int {return x.get()}
no_panic fn at(s:bytes,i:int)->int requires(i>=0 and i<len(s)){return s[i]}
fn main(){
    let r = tools.Row(7)
    let n = Local(4)
    let a = tools.Color.Red
    let b = Item.A
    println("💡", tools.ident(3), r.get(), n.get(), at("ok",0))
}
'''
    errors = c.open(uri, source)
    assert not errors, errors
    symbols = c.request("textDocument/documentSymbol", textDocument=doc)
    assert {"main", "at", "Local", "Has", "Item", "get"} <= {s["name"] for s in symbols}
    assert all("selectionRange" in s and "kind" in s for s in symbols)

    def lookup(method, fragment, name):
        start = source.index(fragment) + fragment.index(name)
        line = source[:start].count("\n")
        character = len(source[:start].rsplit("\n", 1)[-1].encode("utf-16-le")) // 2
        return c.request("textDocument/"+method, textDocument=doc,
                         position=dict(line=line, character=character))

    for fragment, name, target, line in [
        ("tools.Row(7)", "Row", other, 0), ("tools.Color.Red", "Color", other, 1),
        ("tools.Reader", "Reader", other, 2), ("tools.ident(3)", "ident", other, 6),
        ("r.get()", "get", other, 4), ("n.get()", "get", root, 4),
        ("Local(4)", "Local", root, 1), ("Item.A", "Item", root, 2),
        ("impl Has", "Has", root, 3), ('at("ok"', "at", root, 6),
    ]:
        result = lookup("definition", fragment, name)
        assert result and result["uri"] == target.as_uri(), (fragment, result)
        assert result["range"]["start"]["line"] == line, (fragment, result)
    hover = lookup("hover", "tools.ident(3)", "ident")["contents"]["value"]
    for word in ["pure", "checked", "total", "x: int", "-> int", "requires", "ensures", "verified"]:
        assert word in hover, hover
    status = lookup("hover", 'at("ok"', "at")["contents"]["value"]
    assert "no_panic" in status and "Verification: verified" in status, status
    formatted = c.request("textDocument/formatting", textDocument=doc,
                          options={"tabSize": 4, "insertSpaces": True})
    assert len(formatted) == 1 and "fn main() {" in formatted[0]["newText"]
    assert not root.exists()
    bad = source.replace("i<len(s)", "i<=len(s)")
    out = c.change(uri, 2, bad)["diagnostics"]
    assert out and out[0]["code"] == "bounds" and out[0]["severity"] == 1, out
    assert "Counterexample: {" in out[0]["message"] and "len(s)" in out[0]["message"]
    assert "Suggestion:" in out[0]["message"] and out[0]["range"]["start"]["line"] == 6
    assert not c.change(uri, 3, source)["diagnostics"]
    c.send("textDocument/didSave", dict(textDocument=doc, text=bad))
    assert c.diagnostics(uri)["diagnostics"]
    c.send("textDocument/didSave", dict(textDocument=doc, text=source))
    assert not c.diagnostics(uri)["diagnostics"]
    # Open an overlay for an imported file. Its disk copy stays unchanged.
    original = other.read_text()
    assert not c.open(other.as_uri(), original.replace("ident", "replacement"))
    assert "ident" in c.diagnostics(uri)["diagnostics"][0]["message"]
    assert not c.change(other.as_uri(), 2, original)["diagnostics"]
    assert not c.diagnostics(uri)["diagnostics"]
    assert other.read_text() == original
    c.send("textDocument/didClose", dict(textDocument=dict(uri=other.as_uri())))
    assert not c.diagnostics(other.as_uri())["diagnostics"]
    broken = ['fn main(){', 'fn main(){let x:int = true}', 'verified fn f(a:',
              'fn main(){var v=Vec[int]() let x=move(v) println(len(v))}',
              'import missing', 'struct', 'fn main(){let s="💡', 'enum E{A(',
              'fn f(x:int) requires(forall i in 0..x =>', 'fn f(){let x=(' * 4]
    for i, text in enumerate(broken, 4):
        result = c.change(uri, i, text)["diagnostics"]
        assert result and result[0]["code"] == "compiler", (text, result)
    assert c.request("textDocument/formatting", textDocument=doc, options={}) == []
    for i, size in enumerate(range(0, len(source), 11), 20):
        c.change(uri, i, source[:size])
    assert not c.change(uri, 200, source)["diagnostics"]
    # Keep all SDIR positions stable while changing either side of a call.
    # Cached facts must never hide an invalid subscript or precondition.
    grouped = ("verified fn read(a:[int],i:int)->int{return a[i]} "
               "verified fn independent()->int{return 1/1} "
               "verified fn main(){let a=[7] println(read(a,0))}")
    assert not c.change(uri, 201, grouped)["diagnostics"]
    all_proved = c.change(uri, 202, grouped)["sdeepReusedFunctions"]
    assert all_proved >= 3
    unsafe = c.change(uri, 203, grouped.replace("read(a,0)", "read(a,1)"))
    assert unsafe["sdeepReusedFunctions"] == all_proved - 2, unsafe
    assert unsafe["diagnostics"][0]["code"] == "bounds", unsafe
    guarded = ("verified fn guard(i:int) requires(i>=0) {} "
               "verified fn main(){guard(0)}")
    assert not c.change(uri, 204, guarded)["diagnostics"]
    assert c.change(uri, 205, guarded)["sdeepReusedFunctions"] >= 2
    invalid = c.change(uri, 206, guarded.replace("i>=0", "i>=1"))
    assert invalid["diagnostics"][0]["code"] == "requires", invalid
    assert not c.change(uri, 207, guarded)["diagnostics"]
    c.send("textDocument/didClose", dict(textDocument=doc))
    assert c.diagnostics(uri)["diagnostics"] == []
    symlink_uris(c, folder)
    c.stop()
    print("LSP OK")


if __name__ == "__main__":
    test(sys.argv[1], Path(sys.argv[2]))
