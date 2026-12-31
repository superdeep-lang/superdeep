"""Run the same offline peers against release, ASan and TSan executables."""
import fcntl
import gzip
import os
from pathlib import Path
import pty
import random
import select
import signal
import socket
import ssl
import struct
import subprocess as sp
import sys
import tempfile
import termios
import zlib

from step23 import certificates


def ready(stream):
    assert select.select([stream], [], [], 10)[0], "no reply before EOF"


def exercise(binary, work):
    def run(*args):
        return sp.check_output([binary, *args], timeout=30)

    ok = b"step31 OK\n"
    assert run() == ok
    assert run("files", work) == ok
    with sp.Popen([binary, "pipe"], stdin=sp.PIPE, stdout=sp.PIPE) as child:
        for msg in [b'{"jsonrpc":"2.0","method":"initialize","id":1}\n',
                    b'{"id":2,"params":"' + b'x' * 32769 + b'"}\n']:
            child.stdin.write(msg)
            child.stdin.flush()
            ready(child.stdout)
            assert child.stdout.readline() == msg
        assert child.communicate(b"one\ntwo\nlast", timeout=10)[0] == b"one\ntwo\nlast"
        assert child.returncode == 0

    master, slave = pty.openpty()
    try:
        original = termios.tcgetattr(slave)
        with sp.Popen([binary, "tty"], stdin=slave, stdout=sp.PIPE) as child:
            ready(child.stdout)
            assert child.stdout.read(5) == b"ready"
            assert not termios.tcgetattr(slave)[3] & (termios.ECHO | termios.ICANON)
            fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 31, 103, 0, 0))
            os.kill(child.pid, signal.SIGWINCH)
            os.kill(child.pid, signal.SIGINT)
            os.write(master, b"x")
            assert child.communicate(timeout=10)[0] == ok and child.returncode == 0
        restored = termios.tcgetattr(slave)
        for settings in (original, restored):
            settings[3] &= ~getattr(termios, "PENDIN", 0)  # XNU sets this on return to ICANON.
        assert restored == original
    finally:
        os.close(master)
        os.close(slave)

    certificates(work)
    ca, cert, key = [work / name for name in ("root.pem", "chain.pem", "leaf.key")]
    for ip in ("127.0.0.1", "::1"):
        assert run("tls", ip, ca, cert, key) == ok
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(cert, key)
    for name in ("wrong.invalid", "stall"):
        with socket.create_server(("127.0.0.1", 0)) as server:
            server.settimeout(10)
            with sp.Popen([binary, "reject", str(server.getsockname()[1]), name, ca],
                          stdout=sp.PIPE) as child:
                with server.accept()[0] as peer:
                    peer.settimeout(10)
                    if name != "stall":
                        try:
                            context.wrap_socket(peer, server_side=True).close()
                        except ssl.SSLError:
                            pass
                        else:
                            raise AssertionError("hostname mismatch accepted")
                    assert child.communicate(timeout=10)[0] == ok and child.returncode == 0

    rng = random.Random(310031)
    path = work / "raw"
    samples = [b"", b"a", b"ab", bytes(range(256)), b"x"*65536,
               bytes(range(256))*513, rng.randbytes(65537)]
    for i in range(36):
        unit = rng.randbytes(rng.randrange(1, 1536))
        samples.append(unit * rng.randrange(1, 25) + rng.randbytes(i*33))
    for data in samples:
        path.write_bytes(data)
        raw = run("codec", path, "raw")
        wrapped = run("codec", path, "gzip")
        assert zlib.decompress(raw, -15) == data
        assert zlib.decompress(wrapped, 31) == data == gzip.decompress(wrapped)
        assert wrapped[10:-8] == raw
    print(f"{2*len(samples)} differential streams passed")


def editor(compiler, work):
    from lsp import Client
    source = """import std.thread
import std.sync
fn main() {
    let a = sync.atomic(7)
    let h = thread.spawn(move || -> int { return sync.load(a) })
    assert(join(move h) == 7)
}
"""
    path = work / "main.sd"
    path.write_text(source)
    client = Client(compiler)
    client.initialize()
    try:
        errors = client.open(path.as_uri(), source)
        assert not [d for d in errors if d["severity"] == 1], errors
        for line, name, module in [(3, "atomic", "sync"), (4, "spawn", "thread"),
                                   (4, "load", "sync"), (5, "join", "thread")]:
            args = dict(textDocument={"uri": path.as_uri()},
                        position=dict(line=line, character=source.splitlines()[line].index(name)))
            hover = client.request("textDocument/hover", **args)
            assert hover and name in hover["contents"]["value"], (name, hover)
            location = client.request("textDocument/definition", **args)
            assert location and location["uri"].endswith(f"/std/{module}.sd"), (name, location)
        bad = client.change(path.as_uri(), 2, source.replace("move ||", "||"))
        assert any("move closure" in d["message"] for d in bad["diagnostics"]), bad
    finally:
        client.stop()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        exercise(Path(sys.argv[1]).resolve(), Path(directory))
        if len(sys.argv) == 3:
            editor(sys.argv[2], Path(directory))
