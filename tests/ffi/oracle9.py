"""Run against the generated bindings of oracle9.sd, built as main."""
from array import array
import math
import random
import re
import struct

import main


def check_regex():
    rng = random.Random(824713)
    patterns = [
        b"", b".", b"^", b"$", b"^$", b"^a|b$", b"a?b*", b"a|aa", b"aa|a",
        b"(|a)*", b"a*|b", b"(a*|b)*", b"(a?|b)+", b"(a*)*b", b"(|abc)def",
        b"(a|ab)c", b"()|.", b"(|a)+b", b"[]a-c]+", b"[^]-]+", b"[-a-z0-9_]",
        rb"\d+\s\w+", rb"\D\W\S", rb"\n\r\t", rb"[^\s\d]", rb"\\", b"\0+",
        rb"\.\*\+\?\|\(\)\[\]\^\$\\", rb"[\]\-\^\\]", b"(.|a)*$", b"^a.*b$",
        b"(^|a)+b", b"a?b?c?", b"a.b", b"\xff", b"abc", "été".encode(),
    ]
    atoms = [b"a", b"b", b"0", rb"\d", rb"\w", rb"\s", rb"\D", rb"\W", rb"\S",
             rb"\t", b".", b"[a-b0-9_]", b"[^ab]", b"[\x00-\xff]", b"[^0-7]",
             b"[^a-z]", rb"\.", rb"\+", rb"\\", b"(a|ab)", b"(|b)", b"(a?b)"]
    while len(patterns) < 520:
        parts = [rng.choice(atoms) + rng.choice([b"", b"", b"?", b"*", b"+"])
                 for _ in range(rng.randint(1, 4))]
        if rng.randrange(3) == 0:
            parts.insert(rng.randrange(len(parts)+1), b"|")
        pat = rng.choice([b"", b"", b"^"]) + b"".join(parts) + rng.choice([b"", b"$", b""])
        if pat not in patterns:
            patterns.append(pat)
    texts = [b"", b"\n", b"a", b"ab", b"aabbab", b"abc", b"aaa\n", b"ab\nab",
             b"12\tA_b", b"10  a", b"\0\0\xff", b"\n\r\t", b".*+?|()[]^$\\",
             "été 東京".encode(), b"123_+\xff", b"]-^\\", bytes(range(256))]
    total = 0
    for pattern in patterns:
        compiled = re.compile(pattern)
        for data in texts + [bytes(rng.choices(b"aaabb.123\n_ \t\xff", k=12)) for _ in range(5)]:
            want = [m.span() for m in compiled.finditer(data)]
            offsets = array("q", [0]) * (4*len(data)+2)
            count = main.spans(pattern, data, offsets)
            got = list(zip(offsets[:2*count:2], offsets[1:2*count:2]))
            assert want == got, (pattern, data, want, got)
            total += 1
    print("regex oracle OK", len(patterns), total)


def check_binary64():
    rng = random.Random(719123)
    total = 0

    def check(raw, expected):
        nonlocal total
        try:
            value = main.parse_number(raw)
        except RuntimeError as error:
            assert expected is None and str(error) == "invalid number", (raw, expected, error)
        else:
            assert expected is not None, (raw, value)
            assert struct.pack(">d", value) == struct.pack(">d", expected), (raw, value, expected)
        total += 1

    def decimal(text):
        expected = float(text)
        check(text.encode(), expected if math.isfinite(expected) else None)

    for s in ["0", "+0", "-0.0", "-.0", "+.5", "7.", "1.e2", "1e-308", "1e308", "1e309",
              "5e-324", "-2e-324", "2.2250738585072014e-308", "1.7976931348623157e308",
              "1.7976931348623159e308", "1.00000000000000011102230246251565404236316680908203125",
              "9007199254740991", "9007199254740992", "9007199254740993", "9007199254740995",
              "999999999999999.5", "9999999999999999.5", "99999999999999999.5",
              "\t -1.25", "0." + "0"*500 + "1e501", "-1e-99999999999999999"]:
        decimal(s)
    # The odd part of each product has exactly 54 bits. Both rounding
    # directions are exercised at 15, 16 and 17 significant decimal digits.
    for m, exp in [(500000000000001, 2), (2500000000000001, 1), (12500000000000001, 0)]:
        for odd in [m, m+2]:
            assert (odd*5**exp).bit_length() == 54
            for sign in ["", "-"]:
                decimal(f"{sign}{odd}e{exp}")
    # Cover each power, each significant-digit length and both sides of the
    # converter boundary. The decimal point moves independently of the power.
    for exp in range(-350, 351):
        decimal(f"1e{exp}")
        decimal(f"-1E{exp:+}")
    for digits in range(1, 19):
        for exp in range(-24, 25):
            for i in range(20):
                m = str(rng.randrange(10**(digits-1), 10**digits))
                dot = rng.randrange(digits+1)
                sign = rng.choice(["", "-", "+"])
                decimal(f"{sign}00{m[:dot]}.{m[dot:]}E{exp+digits-dot:+}")
    for _ in range(10000):
        decimal(f"{rng.randrange(-10**15, 10**15)}e{rng.randint(-22, 22)}")
    for _ in range(10000):
        x, = struct.unpack(">d", rng.randbytes(8))
        if math.isfinite(x):
            decimal(repr(x))
    for raw in [b"0x1.fep+17", b"-0X0P+0", b"  0x1234"]:
        check(raw, float.fromhex(raw.decode()))
    for raw in [b"", b" ", b"+", b"-", b".", b"+.", b"-.", b".e0", b"e1", b"+e2", b"8e", b"1e-",
                b"1e+", b"1e1x", b"1..2", b"--1", b"0x", b"1_0", b"nan", b"-NaN", b"+inf", b"Infinity",
                b"1 ", b"1\n", b"1,5", b"1\0", b"\x001", b"\xff", b"2"*100 + b"x"]:
        check(raw, None)
    print("binary64 oracle OK", total)


if __name__ == "__main__":
    check_regex()
    check_binary64()
