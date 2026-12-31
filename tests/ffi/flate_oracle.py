"""One deterministic differential corpus for Python and instrumented C callers."""
from collections import Counter
import random
import struct
import sys
import zlib


def encode(data, level=6, fixed=False):
    obj = zlib.compressobj(level, zlib.DEFLATED, -15, 8,
                           zlib.Z_FIXED if fixed else zlib.Z_DEFAULT_STRATEGY)
    return obj.compress(data) + obj.flush()


def member(body, plain, fields=False):
    head = b"\x1f\x8b\x08" + bytes([30 if fields else 0]) + b"\x00"*6
    if fields:
        head += b"\x04\0ABCDname\0comment\0"
        head += struct.pack("<H", zlib.crc32(head) & 65535)
    return head + body + struct.pack("<II", zlib.crc32(plain), len(plain))


def reference(data, gzip):
    if not data:
        return None
    out = bytearray()
    while data:
        obj = zlib.decompressobj(31 if gzip else -15)
        try:
            out += obj.decompress(data)
        except zlib.error:
            return None
        if not obj.eof or (not gzip and obj.unused_data):
            return None
        data = obj.unused_data
    return out


class Bits:
    """Emit RFC 1951 fields directly so zlib cannot choose a different match."""
    def __init__(self):
        self.data = bytearray()
        self.used = 0

    def put(self, value, width):
        for i in range(width):
            if not self.used:
                self.data.append(0)
            self.data[-1] |= ((value >> i) & 1) << self.used
            self.used = (self.used + 1) % 8

    def code(self, value, width):
        for i in reversed(range(width)):
            self.put(value >> i, 1)

    def fixed(self, symbol):
        if symbol < 144:
            self.code(48 + symbol, 8)
        elif symbol < 256:
            self.code(400 + symbol - 144, 9)
        elif symbol < 280:
            self.code(symbol - 256, 7)
        else:
            self.code(192 + symbol - 280, 8)


def fixed_match(history, distance, short=False, final=True):
    bits = Bits()
    bits.put(3 if final else 2, 3)
    for byte in history:
        bits.fixed(byte)
    for _ in range(1 if short else 5):
        bits.fixed(257 if short else 285)
        if distance <= 4:
            bits.code(distance - 1, 5)
        else:
            extra = (distance - 1).bit_length() - 2
            prefix = (distance - 1) >> extra
            bits.code(2 * extra + prefix, 5)
            bits.put(distance - 1, extra)
    bits.fixed(256)
    if not final:
        # A stored block begins in the same byte as the previous end code.
        bits.put(1, 3)
        bits.data.extend(b"\x03\x00\xfc\xffxyz")
    return bytes(bits.data)


def long_codes():
    # Complete dynamic trees with two 15-bit leaves in each alphabet.
    bits = Bits()
    bits.put(5, 3)
    bits.put(1, 5)    # 258 literal/length symbols
    bits.put(15, 5)   # 16 distance symbols
    bits.put(15, 4)   # all code-length symbols
    for width in [0, 0, 0] + [4] * 16:
        bits.put(width, 3)
    lengths = list(range(1, 15)) + [0] * 242 + [15, 15]
    for width in lengths + [15, 15] + list(range(1, 15)):
        bits.code(width, 4)
    bits.code(0, 1)          # literal 0
    bits.code(16382, 14)     # literal 13
    bits.code(32767, 15)     # length 3
    bits.code(32767, 15)     # distance 2
    bits.code(32766, 15)     # end of block
    return bytes(bits.data)


def edge_cases():
    for distance in (1, 2, 3, 4, 7, 8, 9, 15, 16, 17, 31, 32, 33, 64, 257, 258, 259, 32768):
        history = bytes(i % 139 for i in range(distance))
        # A ninth literal bit shifts subsequent reads through each alignment.
        for shift in range(8):
            prefix = bytes(range(144, 144 + shift)) + history
            body = fixed_match(prefix, distance, final=shift % 2 == 0)
            plain = prefix + (history * (1290 // distance + 1))[:1290]
            if shift % 2:
                plain += b"xyz"
            assert reference(body, False) == plain
            yield False, body
            yield True, member(body, plain, True)
            for n in (1, 2, 3, 4):
                yield False, body[:-n]
                yield True, member(body[:-n], plain)
            flipped = body[:-2] + bytes([body[-2] ^ 64, body[-1]])
            yield False, flipped
            yield True, member(flipped, plain)
        for prefix in (history, history[:-1]):
            body = fixed_match(prefix, distance, short=True)
            assert (reference(body, False) is None) == (len(prefix) < distance)
            yield False, body
    body = long_codes()
    plain = b"\x00\r\x00\r\x00"
    assert reference(body, False) == plain
    for n in range(len(body) + 1):
        yield False, body[:n]
        yield True, member(body[:n], plain)
    # A new member must never borrow history from a previous member.
    first = member(encode(b"A"), b"A")
    yield True, first + member(fixed_match(b"", 1, short=True), b"AAA")
    yield True, first * 1024
    # EOF padding is arbitrary, including when the final byte is all ones
    # above the last two end-code bits. A padding byte is trailing data.
    for pad in range(64):
        yield False, bytes((3, pad << 2))
        yield False, bytes((3, pad << 2, 0))


def cases():
    rng = random.Random(918031)
    for _ in range(10000):
        n = rng.randint(0, 550)
        data = rng.choice([rng.randbytes(n), rng.randbytes(rng.randint(1, 3))*n,
                           bytes(rng.choices(b'abcd123 ', k=n)),
                           b'{"id":56,"log":"server"}\n'*(n//3)])
        body = encode(data, rng.randint(0, 9), rng.randrange(3) == 0)
        for gzip in (False, True):
            encoded = member(body, data, rng.randrange(7) == 0) if gzip else body
            yield gzip, encoded
            flipped = bytearray(encoded)
            j = rng.randrange(len(flipped))
            flipped[j] ^= 1 << rng.randrange(8)
            yield gzip, bytes(flipped)
    for data in [b"", b"a"*4097, b"ab"*10000, b"abc"*20000, bytes(range(256))*8]:
        for body in [encode(data, fixed=True), encode(data), encode(data[:300], 0)]:
            original = zlib.decompress(body, -15)
            for gzip in (False, True):
                full = member(body, original, True) if gzip else body
                for n in range(len(full)+1):
                    yield gzip, full[:n]
                yield gzip, full+b"junk"
    for data in [rng.randbytes(2100000), b"Cloud engineering notes, 2026.\n"*80000,
                 b'{"date":"2026-09-01","value":1}\n'*70000]:
        body = encode(data)
        yield False, body
        yield True, member(body, data)
    a = member(encode(b"left"), b"left", True)
    b = member(encode(b"right"), b"right")
    yield True, a+b
    yield True, a+b[:-1]
    for raw in [b"\x07", b"\x03\x02\x00", b"\x05\x00\x92\x04",
                b"\x01\x00\x00\x00\x00", b"\xfd\xff\xff\xff", b"\x03"]:
        assert reference(raw, False) is None
        yield False, raw
    for _ in range(1000):
        yield False, rng.randbytes(rng.randrange(90))
    yield from edge_cases()


def check(target=None):
    if not target:
        import codec
    totals = Counter()
    for i, (gzip, raw) in enumerate(cases()):
        expected = reference(raw, gzip)
        n = -1 if expected is None else len(expected)
        totals[("gzip" if gzip else "raw") + ("_err" if n < 0 else "_ok")] += 1
        if target:
            target.write(struct.pack("<IiB", len(raw), n, gzip))
            target.write(raw)
            target.write(expected or b"")
        else:
            result = bytearray(max(0, n))
            actual = codec.decode(raw, gzip, result)
            assert n == actual and (n < 0 or result == expected), (i, gzip, raw[:48], actual, n)
            # A nonzero destination also exercises malformed input beyond the
            # first literal, where an empty buffer would fail immediately.
            dst = bytearray(b"\xa5") * (n + 3 if n >= 0 else 4096)
            direct = codec.decode_into(raw, gzip, dst)
            assert direct == n and (n < 0 or (dst[:n] == expected and dst[n:] == b"\xa5"*3)), i
            if n > 0 and (i % 41 == 0 or i >= 46651):
                short = bytearray(b"\x5a") * (n - 1)
                assert codec.decode(raw, gzip, short) == n and short == b"\x5a" * (n - 1)
                assert codec.decode_into(raw, gzip, short) == -1
    print("flate oracle OK", sum(totals.values()), dict(totals))


if __name__ == "__main__":
    if len(sys.argv) == 2:
        with open(sys.argv[1], "wb") as out:
            check(out)
    else:
        check()
