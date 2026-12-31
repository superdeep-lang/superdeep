"""Exercise the release Web MCP example against an independent tree oracle."""
import json
from pathlib import Path
from random import Random
import subprocess
import sys
import xml.etree.ElementTree as ET

sys.path.insert(0, str(Path(__file__).resolve().parents[1]/"bench/step33"))
from oracles import call, requests, wire


def select(root, parts):
    # Start at each candidate and search toward the root. The implementation
    # under test propagates state in the opposite direction.
    parent = {child: elem for elem in root.iter() for child in elem}

    def matches(node, i):
        direct, token = parts[i]
        if token.startswith("#"):
            ok = node.get("id") == token[1:]
        elif token.startswith("."):
            ok = token[1:] in node.get("class", "").split()
        else:
            ok = node.tag == token
        if not ok or i == 0:
            return ok
        up = parent.get(node)
        while up is not None:
            if matches(up, i-1):
                return True
            if direct:
                break
            up = parent.get(up)
        return False

    return "\n".join("".join(node.itertext()) for node in root.iter()
                     if matches(node, len(parts)-1))


def exercise(binary):
    rng = Random(380096)
    tags = ["div", "p", "span", "b"]
    pool = tags + [".a", ".b", ".α", "#n0", "#n1", "#absent"]

    def tree(depth):
        node = ET.Element(rng.choice(tags), id=f"n{rng.randrange(3)}",
                          attrib={"class": rng.choice(["a", "b", "a b", "α  a"])})
        node.text = f"β{rng.randrange(100)}"
        if depth:
            for _ in range(rng.randrange(1 if depth == 5 else 0, 4)):
                child = tree(depth-1)
                child.tail = f"/{depth}"
                node.append(child)
        return node

    messages = [next(requests(8))]
    expected = []
    for _ in range(64):
        root = tree(5)
        html = ET.tostring(root, encoding="unicode")
        messages.append(call(len(messages)+1, "parse_html", html=html))
        expected.append(f"parsed {sum(1 for _ in root.iter())}")
        for _ in range(32):
            parts = [(i > 0 and rng.choice([True, False]), rng.choice(pool))
                     for i in range(rng.randrange(1, 6))]
            text = "".join((" > " if child else " ") + name for child, name in parts).strip()
            messages.append(call(len(messages)+1, "query_selector", selector=text))
            expected.append(select(root, parts))
    raw = subprocess.check_output([binary], input=b"".join(map(wire, messages)), timeout=45)
    rows = [json.loads(line) for line in raw.splitlines()]
    assert [row["id"] for row in rows] == list(range(1, len(messages)+1))
    for request, row, want in zip(messages[1:], rows[1:], expected, strict=True):
        assert row["result"]["content"][0]["text"] == want, (request, row, want)
    print("64 trees and 2048 Web MCP selector queries agreed with the tree oracle")


if __name__ == "__main__":
    if not __debug__:
        sys.exit("Assertions required")
    exercise(Path(sys.argv[1]).resolve())
