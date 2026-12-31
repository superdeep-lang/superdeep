"""Check the public CRC range wrapper and chain semantics at every alignment."""
import ctypes as ct
import random
import sys
import zlib

lib = ct.CDLL(sys.argv[1])
portable = "--portable" in sys.argv
if portable:
    lib.crc.restype = ct.c_uint32
    lib.crc.argtypes = [ct.c_uint32, ct.c_void_p, ct.c_int64]
else:
    crc = lib.sdeep_checksum
    crc.restype = ct.c_int64
    crc.argtypes = [ct.c_int64, ct.c_void_p, ct.c_int64, ct.c_int64, ct.c_int64]
    lib.sdeep_last_error.restype = ct.c_char_p
rng = random.Random(16032)
data = rng.randbytes(1 << 17)
buf = ct.create_string_buffer(data)
base = ct.addressof(buf)
for i in range(12288):
    seed = rng.randrange(-(1 << 63), 1 << 63)
    offset = rng.randrange(64)
    first = (i - base - offset) % 64
    size = i // 64 if i < 8192 else rng.randrange(len(data) - 128)
    end = first + size
    payload = data[offset+first:offset+end]
    # Some calls end at the last byte of the input, others have a suffix.
    limit = end if i % 2 else len(data) - offset
    if portable:
        actual = lib.crc(seed, base + offset + first, size)
    else:
        actual = crc(seed, base + offset, limit, first, end)
        assert not lib.sdeep_last_error()
    assert actual == zlib.crc32(payload, seed), (i, size, first, actual)
if not portable:
    for a, b in [(-1, 0), (0, 5), (3, 2), (1, -1)]:
        crc(0, base, 4, a, b)
        assert lib.sdeep_last_error()
    assert crc(0, base, 4, 4, 4) == 0 and not lib.sdeep_last_error()
print("12288 CRC ranges OK")
