"""Verify record boundaries independently of TCP writes on Linux."""
import json
import os
from pathlib import Path
import socket
import ssl
import subprocess as sp
import sys
import tempfile
import time

from step23 import certificates, port_of


def post(i, text):
    body = json.dumps(dict(id=i, text=text)).encode()
    return (b"POST /echo HTTP/1.1\r\nHost: localhost\r\nConnection: %s\r\n"
            b"Content-Type: application/json\r\nContent-Length: %d\r\n\r\n" %
            (b"close" if i == 3 else b"keep-alive", len(body))) + body


def exchange(sock, ctx, stall):
    incoming, outgoing = ssl.MemoryBIO(), ssl.MemoryBIO()
    peer = ctx.wrap_bio(incoming, outgoing, server_hostname="localhost")

    def drive(action):
        while True:
            try:
                return action()
            except ssl.SSLWantReadError:
                if outgoing.pending:
                    sock.sendall(outgoing.read())
                block = sock.recv(32768)
                assert block, "early TCP EOF"
                incoming.write(block)

    drive(peer.do_handshake)
    assert not peer.session_reused
    # Keep the client's last flight together with the first application data.
    messages = ["one", "two", "x"*33000, "last"]
    for i, text in enumerate(messages):
        data = post(i, text)
        for part in (data[:7], data[7:]):
            assert peer.write(part) == len(part)
    wire = outgoing.read()
    start = time.monotonic()
    if stall:
        # Leave the final record incomplete. The first three requests must
        # still complete, then the read deadline must close the stream.
        sock.sendall(wire[:-1])
    else:
        for offset in (1, 3, 19, 67):
            sock.sendall(wire[:offset])
            wire = wire[offset:]
            time.sleep(0.002)
        sock.sendall(wire)
    pending = bytearray()
    for i, expected in enumerate(messages[:3] if stall else messages):
        while b"\r\n\r\n" not in pending:
            pending.extend(drive(lambda: peer.read(8192)) or fail())
        head, _, pending = pending.partition(b"\r\n\r\n")
        status, *fields = bytes(head).lower().split(b"\r\n")
        assert status == b"http/1.1 200 ok"
        size, = [int(h.split(b":")[1]) for h in fields if h.startswith(b"content-length:")]
        while len(pending) < size:
            pending.extend(drive(lambda: peer.read(8192)) or fail())
        assert json.loads(pending[:size]) == dict(id=i, text=expected)
        del pending[:size]
    assert not pending
    if stall:
        assert not sock.recv(1), "incomplete record should time out without a reply"
        assert time.monotonic() - start >= 4.5, "closed before the read deadline"
    else:
        assert drive(lambda: peer.read(1)) == b""  # authenticated close_notify


def fail():
    raise AssertionError("truncated HTTP response")


def run(exe, work, adapter):
    env = os.environ.copy()
    if adapter:
        env["SDEEP_AWS_LC_LIB"] = str(adapter)
    with sp.Popen([exe, "2", "3"], cwd=work, env=env, stdout=sp.PIPE) as child:
        try:
            port = port_of(child)
            for version, stall in ((ssl.TLSVersion.TLSv1_2, False),
                                   (ssl.TLSVersion.TLSv1_3, False),
                                   (ssl.TLSVersion.TLSv1_3, True)):
                ctx = ssl.create_default_context(cafile=str(work/"root.pem"))
                ctx.minimum_version = ctx.maximum_version = version
                with socket.create_connection(("127.0.0.1", port), 12) as sock:
                    sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                    exchange(sock, ctx, stall)
            assert child.wait(timeout=10) == 0
        finally:
            if child.poll() is None:
                child.kill()


if __name__ == "__main__":
    if not __debug__ or sys.platform != "linux" or len(sys.argv) != 3:
        sys.exit("usage on Linux with assertions: step67.py COMPILER ADAPTER")
    assert not any(k in os.environ for k in ("OPENSSL_CONF", "SDEEP_OPENSSL_LIB",
                   "SDEEP_OPENSSL_CRYPTO_LIB", "SDEEP_TLS_TRACE", "SDEEP_AWS_LC_LIB"))
    compiler, adapter = (Path(p).resolve(strict=True) for p in sys.argv[1:])
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        certificates(work)
        for flags in (["--fast", "--strict-native"], ["--release"]):
            exe = work/"server"
            sp.run([compiler, "build", "bench/step33/https.sd", "--no-cache", *flags,
                    "-o", exe], check=True, timeout=120)
            for provider in (None, adapter):
                run(exe, work, provider)
                print(flags, provider or "OpenSSL", "fragmentation, pipeline and timeout passed")
