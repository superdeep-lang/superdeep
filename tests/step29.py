"""Exercise the real editor protocol on Step 29 declarations and calls."""
from pathlib import Path
import sys

from lsp import Client

source = """@derive(Eq, Debug, Json)
struct Node[T] { data: T, children: Vec[Node[T]] }
trait Widget {
    fn size(self) -> int { return 1 }
}
struct Panel { w: int }
impl Widget for Panel {}
fn read_size(w: dyn Widget) -> int { return w.size() }
fn apply(f: fn(int) -> int) -> int { return f(1) }
fn add(x: int) -> int { return x + 2 }
struct Operation { work: fn(int) -> int }
fn main() {
    let tree = Node[int](5, Vec[Node[int]]())
    let parsed = as_Ok(Node[int].from_json(tree.to_json()))
    assert(tree == parsed)
    let panel = Box[dyn Widget].new(Panel(7))
    assert(read_size(panel) == panel.size())
    let op = Operation(|x: int| -> int { return x + 1 })
    assert(op.work(2) == apply(add))
    let identity: fn(int) -> int = |x| x
    assert(identity(3) == 3)
}
"""
path = Path(sys.argv[2]).resolve() / "main.sd"
path.write_text(source)
uri = path.as_uri()
client = Client(sys.argv[1])
client.initialize()
try:
    errors = client.open(uri, source)
    assert not [d for d in errors if d["severity"] == 1], errors
    for line, name, target in [
        (7, "Widget", 2), (7, "size()", 3), (8, "f(1)", 8),
        (12, "Node", 1), (13, "from_json", 0), (13, "to_json", 0),
        (15, "Panel", 5), (16, "size()", 3), (18, "work", 10),
        (18, "apply", 8), (18, "add", 9), (20, "identity", 19),
    ]:
        args = dict(textDocument={"uri": uri},
                    position=dict(line=line, character=source.splitlines()[line].rindex(name)))
        info = client.request("textDocument/hover", **args)
        assert info and name.split("(")[0] in info["contents"]["value"], (name, info)
        result = client.request("textDocument/definition", **args)
        assert result and result["range"]["start"]["line"] == target, (name, result)
    for version, (before, after, message) in enumerate([
        ("Vec[Node[T]] }", "Node[T] }", "recursive"),
        ("panel.size()", "panel.missing()", "missing"),
        ("|x| x", "|x| true", "expected int"),
        ("dyn Widget].new", "dyn Other].new", "unknown trait"),
    ], 2):
        bad = client.change(uri, version, source.replace(before, after))
        assert any(message in d["message"] for d in bad["diagnostics"]), bad
finally:
    client.stop()
