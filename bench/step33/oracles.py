"""Shared semantic oracles. No image libraries or model runtimes required."""
import json
import math
import struct
import zlib


def pixels(data):
    assert data[:8] == b"\x89PNG\r\n\x1a\n"
    pos = 8
    compressed = bytearray()
    tags = []
    while pos < len(data):
        size, tag = struct.unpack_from(">I4s", data, pos)
        block = data[pos+4:pos+8+size]
        assert zlib.crc32(block) == struct.unpack_from(">I", data, pos+8+size)[0]
        tags.append(tag)
        if tag == b"IHDR":
            assert struct.unpack(">IIBBBBB", block[4:]) == (384, 240, 8, 2, 0, 0, 0)
        if tag == b"IDAT":
            compressed.extend(block[4:])
        if tag == b"IEND":
            assert size == 0
        pos += size + 12
    assert pos == len(data) and tags == [b"IHDR", b"IDAT", b"IEND"]
    decoder = zlib.decompressobj()
    scanlines = decoder.decompress(compressed) + decoder.flush()
    assert decoder.eof and not decoder.unused_data
    assert len(scanlines) == 1153 * 240 and not any(scanlines[::1153])
    return b"".join(scanlines[i+1:i+1153] for i in range(0, len(scanlines), 1153))


def predictions(data):
    rows = []
    for line in data.splitlines():
        token, bits = map(int, line.split())
        prob, = struct.unpack("<f", struct.pack("<I", bits))
        assert 0 <= token < 256 and 0 < prob <= 1
        rows.append((token, prob))
    assert len(rows) == 24
    return rows


def equivalent(a, b):
    rows = list(zip(predictions(a), predictions(b)))
    for (i, x), (j, y) in rows:
        assert i == j and math.isclose(x, y, rel_tol=1e-5, abs_tol=1e-6), (i, x, j, y)
    return max(abs(x-y) for (_, x), (_, y) in rows)


def call(i, name, **kwargs):
    return dict(jsonrpc="2.0", id=i, method="tools/call", params=dict(name=name, arguments=kwargs))


def requests(count):
    items = [f'<article id="a{i}"><h2>title{i}</h2><p class="price">item{i}</p></article>'
             for i in range(count)]
    yield dict(jsonrpc="2.0", id=1, method="initialize", params={})
    yield call(2, "parse_html", html="<main>" + "".join(items) + "</main>")
    yield call(3, "dom_stats")
    for i, selector in enumerate(["article > .price", "main h2", "#a3", "main article > p", ".absent"]):
        yield call(4+i, "query_selector", selector=selector)
    yield call(9, "extract_text")


def wire(message):
    return json.dumps(message, separators=(",", ":")).encode() + b"\n"
