"""Linux integration checks for the explicitly selected AWS-LC adapter."""
import os
from pathlib import Path
import socket
import ssl
import subprocess as sp
import sys
import tempfile

from step23 import certificates, exercise, port_of


def run(exe, work, adapter):
    base = dict(os.environ)
    args = [exe, "reject", "127.0.0.1", "1", "localhost", ""]
    for bad in ("", adapter.name, str(work/"absent"), str(exe), str(work/"incomplete.so")):
        err = sp.check_output(args, env=dict(base, SDEEP_AWS_LC_LIB=bad), timeout=10)
        assert b"AWS-LC unavailable" in err, err
    env = dict(base, SDEEP_AWS_LC_LIB=str(adapter))
    err = sp.check_output(args, env=dict(env, OPENSSL_CONF=""), timeout=10)
    assert b"conflicting TLS settings" in err
    result = sp.run(args, env=dict(env, SDEEP_TLS_TRACE="1"), capture_output=True,
                    check=True, timeout=10)
    assert result.stderr.splitlines().count(b"sdeep-tls provider=aws-lc") == 1
    assert b"TCP listen or connect failed" in result.stdout
    os.environ["SDEEP_AWS_LC_LIB"] = str(adapter)
    try:
        exercise(exe, work, aws=True)
        for ticket in (True, False):
            cmd = [exe, "server", "127.0.0.1", "1", work/"chain.pem", work/"leaf.key"]
            if not ticket:
                cmd.append("fresh")
            with sp.Popen(cmd, stdout=sp.PIPE) as server:
                try:
                    ctx = ssl.create_default_context(cafile=str(work/"root.pem"))
                    ctx.minimum_version = ssl.TLSVersion.TLSv1_3
                    with socket.create_connection(("127.0.0.1", port_of(server)), 5) as s:
                        with ctx.wrap_socket(s, server_hostname="localhost") as tls:
                            tls.sendall(b"GET /users/me HTTP/1.1\r\nHost: localhost\r\n\r\n")
                            data = bytearray()
                            while chunk := tls.recv(4096):
                                data.extend(chunk)
                            assert data.endswith(b"self") and not tls.session_reused
                            assert tls.session.has_ticket == ticket, tls.session.has_ticket
                    assert server.wait(timeout=10) == 0
                finally:
                    if server.poll() is None:
                        server.kill()
    finally:
        del os.environ["SDEEP_AWS_LC_LIB"]


if __name__ == "__main__":
    assert sys.platform == "linux" and __debug__ and len(sys.argv) == 3
    assert not any(k in os.environ for k in ("OPENSSL_CONF", "SDEEP_OPENSSL_LIB",
                   "SDEEP_OPENSSL_CRYPTO_LIB", "SDEEP_TLS_TRACE", "SDEEP_AWS_LC_LIB"))
    compiler, adapter = [Path(p).resolve(strict=True) for p in sys.argv[1:]]
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        certificates(root)
        sp.run(["gcc", "-Isrc", "-x", "c", "-fPIC", "-shared", "-", "-o", root/"incomplete.so"],
               input=b'#include "tls_api.h"\nstatic SdeepTLS empty;\n'
                     b'const SdeepTLS *sdeep_aws_lc_v1(size_t n) { return &empty; }\n', check=True)
        # The descriptor audit uses os_entries, which requires the LLVM backend.
        exe = root/"optimized"
        sp.run([compiler, "build", "tests/step23_crypto_tls_http.sd", "--release", "--no-cache",
                "-o", exe], check=True)
        run(exe, root, adapter)
        print("AWS-LC selection, peer verification, SNI, TLS 1.2/1.3 and tickets passed")
    for script in ("tests/step52_https.py", "tests/step55.py"):
        sp.run([sys.executable, "-B", script, compiler], timeout=240, check=True,
               env=dict(os.environ, SDEEP_AWS_LC_LIB=str(adapter)))
