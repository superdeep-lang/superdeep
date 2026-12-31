"""Seeded, offline checks of compiler, stdio protocol and generated native code."""
import ctypes as ct
import json
from pathlib import Path
import random
import re
import signal
import subprocess as sp
import sys
from lsp import Client

seed = 17025
compiler = Path(sys.argv[1]).resolve()
work = Path(sys.argv[2]).resolve()
lib = work / ("limits.dylib" if sys.platform == "darwin" else "limits.so")


def native_checks():
    sp.run([compiler, "build", "tests/step17.sd", "--lib", "--release", "-o", lib], check=True)
    api = ct.CDLL(str(lib))
    i, p = ct.c_int64, ct.c_void_p
    api.sdeep_last_error.restype = ct.c_char_p
    parse = api.sdeep_accepts_json
    parse.argtypes, parse.restype = [p, i, i, i], ct.c_bool
    match = api.sdeep_matches
    match.argtypes, match.restype = [p, i, p, i, i, i], i
    span = api.sdeep_span
    span.argtypes, span.restype = [p, i, p, i], i
    rng = random.Random(seed)
    for k in range(3200):
        text = json.dumps({"id": rng.randrange(1 << 40), "value": [k, True, None,
                          "🍎" + rng.randbytes(6).hex()]}, ensure_ascii=False).encode()
        if k % 2:
            pos = rng.randrange(len(text))
            text = text[:pos] + rng.randbytes(rng.randrange(5)) + text[pos+1:]
        try:
            json.loads(text.decode("utf-8"))
            expected = True
        except (ValueError, UnicodeError):
            expected = False
        result = parse(text, len(text), len(text), 100)
        assert result == expected and api.sdeep_last_error() is None, (k, text)
        assert not parse(text, len(text), len(text)-1, 100)

    for k in range(3200):
        pattern = b"".join(rng.choice([b"a", b"b", b"[bc]", b"(ca|b)", b"."])
                           + rng.choice([b"", b"?", b"*", b"+"]) for _ in range(rng.randrange(1, 6)))
        text = bytes(rng.choices(b"abcde", k=rng.randrange(21)))
        if k % 4 == 0:
            pattern += b"("
            expected = -1
        else:
            expected = int(re.search(pattern, text) is not None)
        result = match(pattern, len(pattern), text, len(text), len(pattern), 100000)
        assert result == expected and api.sdeep_last_error() is None, (k, pattern, text, result)
        assert match(pattern, len(pattern), text, len(text), len(pattern)-1, 100000) == -1

    storage = (i * 128)()
    base = ct.addressof(storage)
    for k in range(3200):
        a, b = rng.randrange(64), rng.randrange(64)
        n, m = rng.randrange(65), rng.randrange(65)
        dst = base + 8*b
        if k % 5 == 0:
            dst += 1
        if k % 7 == 0:
            m = rng.choice([-1, 1 << 62])
        if k % 11 == 0:
            dst = None
        invalid = m < 0 or m > 64 or (m and (not dst or dst % 8))
        overlap = n and m and max(a, b) < min(a+n, b+m)
        answer = span(base + 8*a, n, dst, m)
        error = api.sdeep_last_error()
        if invalid or overlap:
            assert error and answer == 0, (k, error)
        else:
            assert error is None and answer == n+m
        assert span(None, 0, None, 0) == 0 and api.sdeep_last_error() is None


def compiler_checks():
    rng = random.Random(seed + 1)
    src = work / "main.sd"
    src.write_text("")
    with sp.Popen([compiler, "verify", src, "--json", "--session"], stdin=sp.PIPE,
                  stdout=sp.PIPE, stderr=sp.PIPE) as process:
        for k in range(1500):
            length = rng.randrange(1, 32)
            at = rng.randrange(-1, length + 3)
            text = f'verified fn main(){{println("{"x"*length}"[{at}])}}'
            if k % 3 == 0:
                text = text[:rng.randrange(2, len(text))] + "@"
            src.write_text(text)
            process.stdin.write(b"\n")
            process.stdin.flush()
            result = json.loads(process.stdout.readline())
            assert result["ok"] == (k % 3 != 0 and 0 <= at < length), (text, result)
        process.stdin.close()
        assert process.wait(timeout=10) == 0 and process.stderr.read() == b""

    def reject(reason, *args):
        run = sp.run([compiler, *args], capture_output=True, timeout=10)
        assert run.returncode == 1 and reason in run.stderr, (reason, run.stderr[:256])

    src.write_text(" " * (4 * 1024 * 1024 + 1))
    reject(b"byte limit", "check", src)
    src.write_text("x " * 262145)
    reject(b"token limit", "check", src)
    for k in range(66):
        (work / f"dep{k}.sd").write_text(f"import dep{k+1}")
    reject(b"import or source size limit", "check", work / "dep0.sd")
    src.write_text("pub fn wide(" + ",".join(f"p{k}:bytes" for k in range(65)) + ") {}")
    reject(b"128 native argument slots", "check", src, "--lib")


def editor_checks():
    rng = random.Random(seed + 2)
    c = Client(compiler)
    c.initialize()
    uri = (work / "untitled.sd").as_uri()
    assert not c.open(uri, "fn main(){}")
    for k in range(1200):
        n = rng.randrange(1, 128)
        if k % 2:
            payload = b'{"id":0,"id":' + str(n).encode() + b'}'
            if k % 3:
                payload = b'{"method":"broken","params":' + b"[" * n
            c.frame(payload)
            assert c.read()["error"]["code"] == -32700
        else:
            source = f'fn main(){{println({n})}}'
            if k % 4 == 0:
                source = source[:rng.randrange(1, len(source))] + "!"
            result = c.change(uri, 2+k, source)
            assert bool(result["diagnostics"]) == (k % 4 == 0)
    c.stop()
    for header in [b"Content-Length: -1", b"Content-Length: 1\r\nContent-Length: 2",
                   b"Content-Length: 16777217", b"X: " + b"x"*8192]:
        p = sp.run([compiler, "lsp"], input=header + b"\r\n\r\n", capture_output=True, timeout=5)
        assert p.returncode == 1 and b"invalid LSP frame" in p.stderr


if __name__ == "__main__":
    signal.alarm(180)
    native_checks()
    compiler_checks()
    editor_checks()
    print("12300 seeded cases OK")
