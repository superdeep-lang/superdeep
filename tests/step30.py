"""Editor protocol coverage for C declarations, linking and vector types."""
from pathlib import Path
import sys

from lsp import Client

source = '''import std.simd
@link("m")
extern "C" fn hypot(x: float, y: float) -> float;
fn test(x: f32x8) -> f32x8 { return simd.sqrt(x) }
fn main() {
    let n = hypot(3.0, 4.0)
    let a = test(f32x8.splat(f32(n)))
}
'''
path = Path(sys.argv[2]).resolve() / "main.sd"
path.write_text(source)
uri = path.as_uri()
client = Client(sys.argv[1])
client.initialize()
try:
    errors = client.open(uri, source)
    assert not [d for d in errors if d["severity"] == 1], errors
    for line, name in [(5, "hypot"), (6, "f32x8"), (1, "link"), (3, "sqrt")]:
        args = dict(textDocument={"uri": uri},
                    position=dict(line=line, character=source.splitlines()[line].index(name)))
        info = client.request("textDocument/hover", **args)
        assert info and name in info["contents"]["value"], (name, info)
        result = client.request("textDocument/definition", **args)
        assert result, name
        if name == "hypot":
            assert result["range"]["start"]["line"] == 2, result
            assert '@link("m")' in info["contents"]["value"] and 'extern "C"' in info["contents"]["value"]
        else:
            assert result["uri"].endswith("/std/native.sd" if name == "link" else "/std/simd.sd"), result
    for version, (before, after, message) in enumerate([
        ('"m"', '"-o"', "link name"),
        ('"C"', '"Rust"', 'C'),
        ('sqrt(x)', 'sqrt(none)', 'none'),
        ('f32x8.splat', 'f32x4.splat', 'f32x8'),
    ], 2):
        bad = client.change(uri, version, source.replace(before, after))
        assert any(message in d["message"] for d in bad["diagnostics"]), bad
finally:
    client.stop()
