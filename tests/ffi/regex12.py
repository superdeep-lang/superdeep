"""Adversarial byte-set, alternation and ordered-match checks."""
from array import array
import random
import re
import main

rng = random.Random(123971)
for _ in range(10000):
    text = rng.randbytes(rng.randrange(100))
    a, b = sorted(rng.sample(range(256), 2))
    c, d = sorted(rng.sample(range(256), 2))
    start = rng.randint(-1, len(text) + 1)
    want = next((i for i, x in enumerate(text) if 0 <= start <= i and
                 (a <= x <= b or c <= x <= d)), -1)
    assert main.ranges(text, start, a, b, c, d) == want

atoms = [b"WARN", b"ERROR", b"E", b"ERR", b"aa", b"ab", b"b?", b"[0-9]",
         rb"\d", rb"\s", b"[^a-c]", b"[ABDF]", b"[0-7a-z]", b"\xff", b"\0",
         b"(ab|b)", b"(W|E)+", b"a*", b"[a-b]?", b"^a", b"b$", b"", b"\n"]
for case in range(26000):
    branches = rng.choices(atoms, k=rng.randint(2, 10))
    pattern = (rng.choice([b"", b"^", b"a?", b"[0-9]*", b"^.*", b"(a|b)"]) +
               b"(" + b"|".join(branches) + b")" +
               rng.choice([b"", b"", b"$", b"+", b"*", rb"\w?", b"[0-9]+", b"|zzz"]))
    text = bytes(rng.choices(b"abABE0123Dff\n\x00\xff ", k=rng.randrange(48)))
    if case % 2 == 0:
        i = rng.randrange(len(text)+1)
        text = text[:i]+rng.choice([b"WARN", b"ERROR", b"aa", b"\n", b"zzz"])+text[i:]
    expected = [m.span() for m in re.finditer(pattern, text)]
    offsets = array("q", [0])*(4*len(text)+2)
    n = main.spans(pattern, text, offsets)
    actual = list(zip(offsets[:2*n:2], offsets[1:2*n:2]))
    assert actual == expected, (case, pattern, text, expected, actual)
print("prefilter oracle OK 26000 10000")
