"""Generate the portable SDQ1 demo model without external libraries."""
import argparse
from pathlib import Path
from random import Random
from struct import pack


def model(width=256):
    rng = Random(330026)
    return b"SDQ1" + pack("<I", width) + b"".join(
        pack("<f", (1 + i % 3) / 2048) + rng.randbytes(width)
        for i in range(width))


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("file", nargs="?", type=Path, default=Path("weights.sdq"))
    parser.parse_args().file.write_bytes(model())
