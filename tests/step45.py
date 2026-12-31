"""Real local TLS peers for ordered single-origin HTTP batches."""
from pathlib import Path
import select
import socket
import ssl
import subprocess as sp
import sys
import tempfile
import time

from step23 import certificates


def exercise(work, binary, case):
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(work/"chain.pem", work/"leaf.key")
    if case == "downgrade":
        ctx.maximum_version = ssl.TLSVersion.TLSv1_2
    with socket.create_server(("127.0.0.1", 0)) as listener:
        listener.settimeout(6)
        port = listener.getsockname()[1]
        budget = 300 if case == "deadline" else 3000
        cmd = [binary, work/"root.pem", str(port), str(budget)]
        with sp.Popen(cmd, stdout=sp.PIPE) as p:
            try:
                raw, _ = listener.accept()
                raw.settimeout(5)
                with ctx.wrap_socket(raw, server_side=True) as conn:
                    if case == "downgrade":
                        assert not conn.recv(1)
                    else:
                        assert conn.version() == "TLSv1.3"
                        for n, word in enumerate((b"one", b"two")):
                            wire = b""
                            while b"\r\n\r\n" not in wire:
                                chunk = conn.recv(4096)
                                assert chunk and len(wire) < 8192
                                wire += chunk
                            assert wire.count(b"GET ") == 1
                            assert wire.startswith(b"GET /"+word+b" HTTP/1.1\r\n")
                            policy = b"close" if n or case == "close" else b"keep-alive"
                            assert b"Connection: "+(b"close" if n else b"keep-alive")+b"\r\n" in wire
                            if case == "deadline":
                                time.sleep(.5)
                                break
                            response = (b"HTTP/1.1 200 OK\r\nConnection: "+policy+
                                        b"\r\nContent-Length: 3\r\n\r\n"+word)
                            if case == "ambiguous":
                                response = response.replace(b"Length: 3", b"Length: 3\r\nContent-Length: 3")
                            if case == "extra":
                                response += b"surplus"
                            if case == "valid":
                                conn.sendall(response[:-1])
                                conn.sendall(response[-1:])
                            else:
                                conn.sendall(response)
                                assert not conn.recv(1)
                                break
                output, _ = p.communicate(timeout=5)
                assert p.returncode == 0 and output.strip()
                assert (output == b"complete\n") == (case == "valid"), (case, output)
                assert not select.select([listener], [], [], 0)[0], "unexpected reconnect"
                print(case, output.strip().decode())
            finally:
                if p.poll() is None:
                    p.kill()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        certificates(root)
        binary = root/"batch"
        if sys.argv[1] == "--binary":
            binary = Path(sys.argv[2]).resolve()
        else:
            sp.run([sys.argv[1], "build", "tests/step45.sd", *sys.argv[2:], "-o", binary],
                   timeout=90, check=True)
        for mode in ("valid", "close", "ambiguous", "extra", "deadline", "downgrade"):
            exercise(root, binary, mode)
