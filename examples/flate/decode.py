"""Build codec.sd with --lib and generate its --python bindings beside this file."""
import sys
import codec


def decode(data, gzip=True, capacity=65536):
    dst = bytearray(capacity)
    n = codec.decode(data, gzip, dst)
    if n < 0:
        raise ValueError("invalid or oversized compressed stream")
    if n > len(dst):
        dst = bytearray(n)
        if codec.decode(data, gzip, dst) != n:
            raise ValueError("inconsistent stream")
    del dst[n:]
    return dst


if __name__ == "__main__":
    sys.stdout.buffer.write(decode(sys.stdin.buffer.read(), "--raw" not in sys.argv))
