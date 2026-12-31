#!/usr/bin/env python3
"""Run one Linux Superdeep program with a trusted, explicitly pinned AWS-LC adapter."""
import argparse
import hashlib
import os
from pathlib import Path
import sys


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("adapter", type=Path, help="absolute path to a trusted read-only deployment")
    p.add_argument("sha256", help="approved digest of this adapter build")
    p.add_argument("program", type=Path, help="path to the Superdeep executable")
    p.add_argument("args", nargs=argparse.REMAINDER)
    a = p.parse_args()
    if sys.platform != "linux":
        p.error("AWS-LC selection requires Linux")
    for k in ("SDEEP_AWS_LC_LIB", "SDEEP_OPENSSL_LIB", "SDEEP_OPENSSL_CRYPTO_LIB", "OPENSSL_CONF"):
        if k in os.environ:
            p.error(f"conflicting TLS setting {k}")
    if not a.adapter.is_absolute() or not a.adapter.is_file():
        p.error("expected an absolute adapter file path")
    adapter = a.adapter.resolve(strict=True)
    with adapter.open("rb") as f:
        digest = hashlib.sha256()
        for chunk in iter(lambda: f.read(65536), b""):
            digest.update(chunk)
    if digest.hexdigest() != a.sha256:
        p.error("adapter digest mismatch")
    if not a.program.is_file() or not os.access(a.program, os.X_OK):
        p.error("expected an executable program path")
    program = str(a.program.absolute())
    os.execve(program, [program, *a.args], dict(os.environ, SDEEP_AWS_LC_LIB=str(adapter)))


if __name__ == "__main__":
    main()
