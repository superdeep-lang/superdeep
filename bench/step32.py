"""Generate the module chain used by the incremental build regression."""
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SD = ROOT / "target/release/deep"


def module(i, blood, edit=0, broken=False):
    """All arithmetic is reachable. Chain of 50 namespaces, 32 kernels each."""
    root, leaf = i == 0, i == 49
    num = "i64" if blood else "int"
    ret = "" if blood else "return "
    lines = []
    if blood:
        lines.append("namespace sloop" + ("" if root else f".m{i}"))
    elif not leaf:
        lines.append(f'import "m{i+1}.sd"')
    lines.append("pub struct Row { n: " + num + " }")
    for j in range(32):
        guard = (" requires x >= 0" if blood else " requires(x >= 0)") if not j else ""
        lines.append(f"pub fn part{j}(x: {num}) -> {num}{guard} {{")
        lines.append("    let r = " + ("Row { n: x }" if blood else "Row(x)"))
        lines.append("    let v0 = r.n + " + str(i + j + 1 + (edit if leaf and not j else 0)))
        for k in range(1, 26):
            lines.append(f"    let v{k} = v{k-1} + {k}")
        lines.extend([f"    {ret}v25", "}"])
    arg = f"extra: {num}" if broken and leaf else ""
    lines.append(f"pub fn chain({arg}) -> {num} {{")
    ref = "" if root or not blood else "sloop."
    lines.append("    let a0 = " + ("part0(1)" if leaf else f"part0(1) + {ref}m{i+1}.chain()"))
    for j in range(1, 32):
        lines.append(f"    let a{j} = a{j-1} + part{j}(1)")
    lines.extend([f"    {ret}a31", "}"])
    test = "agent_loop" if root else f"segment_{i}"
    lines.append(f'test "{test}" {{' if blood else f"fn test_{test}() {{")
    expr = "part0(1)" if leaf else "chain()"
    lines.extend([f"    assert {expr} >= 327" if blood else f"    assert({expr} >= 327)", "}"])
    if root:
        lines.extend(["pub fn main() -> u8 {", "    let n = chain()", "    (n - 587200).to_u8()", "}"]
                     if blood else ["fn main() -> int {", "    let n = chain()", "    return n - 587200", "}"])
    return "\n".join(lines) + "\n"
