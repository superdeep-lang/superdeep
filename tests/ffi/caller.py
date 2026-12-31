from array import array
import ctypes
import main

assert main.decimal_probe(b"15e-1", False)
assert main.decimal_probe(b"1.50000000000000000", False)
try:
    main.decimal_probe("1.5", True)
except RuntimeError as exc:
    assert str(exc) == "1.5"
else:
    raise AssertionError("missing decimal probe trap")
assert not main.decimal_probe(b"1,5", False)
assert main.decimal_probe("1.5", False)

src = array('d', [-2, 3.5, 0])
dst = array('d', [0]) * 3
assert main.transform(src, dst, 2) == 3 and dst.tolist() == [-4, 7, 0]
assert main.transform(memoryview(src).toreadonly(), dst, 1) == 3 and dst == src
assert main.transform(array('d'), array('d'), 1) == 0
assert main.byte_sum(b'A\x00\xff') == 320 and main.byte_sum('é') == 364
assert main.byte_sum(b'') == 0 and main.echo(2**64 - 1) == 2**64 - 1
assert main.test_flag(True, 255) and not main.test_flag(False, 255)
assert main.small(65535, 3, -1) == 1 and main.half(5) == 2.5
assert main.increment(-2) == -1
buf = bytearray(3)
assert main.fill(buf) is None and buf == bytes(range(3))
typed = (ctypes.c_uint8 * 3)()
main.fill(typed)
assert list(typed) == list(buf)
data = bytearray(b"readonly")
try:
    main.copy_bytes(data, b"readonly")
except TypeError:
    data.append(33)  # The traceback still owns the native wrapper's frame.
else:
    raise AssertionError("accepted a read-only destination")
assert data == b"readonly!"
try:
    main.copy_bytes(data, data)
except ValueError:
    data.append(33)  # The failing argument had also acquired a writable pin.
else:
    raise AssertionError("accepted overlapping buffers")
try:
    main.transform(src, data, 1)
except TypeError:
    data.append(33)  # Invalid format, before a pin was created.
    src.append(5)
    src.pop()
else:
    raise AssertionError("accepted an invalid buffer format")
out = bytearray(len(data))
main.copy_bytes(data, out)
assert out == data
out.append(33)
for bad in [
    lambda: main.fill(b'read-only'),
    lambda: main.fill(memoryview(bytearray(8))[::2]),
    lambda: main.transform(src, src, 1),
    lambda: main.transform(memoryview(src)[:2], memoryview(src)[1:], 1),
    lambda: main.transform(src, array('q', [1,2,3]), 1),
    lambda: main.echo(-1),
    lambda: main.increment(2**63),
    lambda: main.test_flag(1, 1),
    lambda: main.half(1e100),
]:
    try:
        bad()
    except (TypeError, ValueError, OverflowError):
        continue
    raise AssertionError("invalid arguments passed validation")
floats = array("f", [1.5])
assert main.widths(array("q", [-2]), array("Q", [2**64 - 1]), array("i", [-3]),
                   array("I", [2**32 - 1]), array("H", [65535]), floats)
assert floats[0] == 3.0

for operation, message in [
    (lambda: main.probe(1), "index out of bounds"),
    (lambda: main.probe(2), "assertion failed"),
    (lambda: main.probe(3), "probe 3 failed"),
    (lambda: main.probe(4), "division by zero or integer overflow"),
    (main.stop, "process.exit inside a native library"),
    (lambda: main.trap_void("a\0b"), "a?b"),
    (lambda: main.trap_void(""), ""),
    (lambda: main.trap_void("x"*3000), "x"*1023),
    (lambda: main.workers(0), "worker 0"),
    (lambda: main.workers(99), "worker 99"),
]:
    try:
        operation()
    except RuntimeError as exc:
        assert str(exc) == message, exc
    else:
        raise AssertionError("expected a recoverable native error")
    assert main.probe(0) == 7
assert main.workers(-1) == 100
# The trap must release file mappings and opened descriptors too.
import os
import tempfile
from pathlib import Path
with tempfile.NamedTemporaryFile() as tmp:
    tmp.write(b"x" * 100000)
    tmp.flush()
    proc = Path("/proc/self")
    if proc.is_dir():
        before = len(os.listdir(proc / "fd"))
    for _ in range(20):
        try:
            main.file_trap(tmp.name)
        except RuntimeError as exc:
            assert str(exc) == "file 100000"
        else:
            raise AssertionError("expected file trap")
    if proc.is_dir():
        assert len(os.listdir(proc / "fd")) == before
        assert tmp.name not in (proc / "maps").read_text()
print("Python OK")
def contracts():
    import random
    rng = random.Random(16424)

    def compare(func, args, expected, trap):
        try:
            actual = func(*args)
        except RuntimeError as error:
            assert expected is None and trap in str(error), (args, error)
        else:
            assert actual == expected, (args, actual, expected)

    limit = 2**63
    for _ in range(10000):
        data = rng.randbytes(rng.randrange(40))
        a, b = (rng.randint(-3, len(data) + 2) for _ in range(2))
        compare(main.guarded, (data, a), data[a] if 0 <= a < len(data) else None, "requires")
        compare(main.width, (data, a, b), b-a if 0 <= a <= b <= len(data) else None, "slice")
        x = rng.choice([-limit, limit-1, rng.randrange(-limit, limit)])
        y = rng.choice([-1, 0, rng.randrange(-limit, limit)])
        compare(main.via_trait, (x,), x if x >= 0 else None, "requires")
        compare(main.next_checked, (x,), x+1 if x < limit-1 else None, "ensures")
        q = None if not y or (x == -limit and y == -1) else abs(x)//abs(y)*(-1 if x*y < 0 else 1)
        compare(main.quotient, (x, y), q, "division")
        mode = rng.randrange(10)
        compare(main.contract_trap, (mode,), 0 if not mode else None,
                "invariant" if mode >= 2 else "ensures")


contracts()
