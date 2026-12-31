"""End-to-end tests of the generated async executables and real editor server."""
from pathlib import Path
import signal
import socket
import struct
import subprocess as sp
import sys
from lsp import Client

REQUEST = (b'POST / HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\n'
           b'Content-Length: 18\r\n\r\n{"value":12345678}')
RESPONSE = (b'HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n'
            b'Content-Length: 19\r\n\r\n{"double":24691356}')


def http(binary, ip, *workers):
    with sp.Popen([binary, "68", ip, "1800", *workers], stdout=sp.PIPE) as p:
        clients = []
        try:
            port = int(p.stdout.readline())
            for _ in range(68):
                clients.append(socket.create_connection((ip, port), timeout=5))
            slow, bad, rst, idle = clients[:4]
            slow.sendall(REQUEST[:9])
            rst.sendall(REQUEST)
            rst.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
            rst.close()
            bad.sendall(REQUEST.replace(b"12", b"ab"))
            for c in clients[4:]:
                c.sendall(REQUEST * 8)
            for c in reversed(clients[4:]):
                with c.makefile("rb") as stream:
                    assert stream.read(len(RESPONSE)*8) == RESPONSE * 8
                    c.sendall(REQUEST)
                    assert stream.read(len(RESPONSE)) == RESPONSE
                c.close()
            slow.sendall(REQUEST[9:])
            with slow.makefile("rb") as stream:
                assert stream.read(len(RESPONSE)) == RESPONSE
            slow.close()
            assert bad.recv(1) == b""
            assert idle.recv(1) == b""
            assert p.wait(timeout=5) == 0
        finally:
            for c in clients:
                c.close()
            if p.poll() is None:
                p.kill()


def network(tcp, server):
    for ip in ["127.0.0.1", "::1"]:
        assert sp.check_output([tcp, ip], timeout=20) == b"async TCP OK\n"
        http(server, ip)
        http(server, ip, "4")


def editor(compiler, work):
    src = work / "session.sd"
    uri = src.as_uri()
    text = ("async fn at(s:str,i:int)->int{if i>=0 and i<len(s){return s[i]} return 0}\n"
            "async fn main(){println(await at(\"a\",0))}\n")
    src.write_text(text)
    sp.run([compiler, "fmt", src], check=True)
    sp.run([compiler, "fmt", src, "--check"], check=True)
    text = src.read_text()
    c = Client(compiler)
    c.initialize()
    assert not c.open(uri, text)
    doc = {"uri": uri}
    pos = {"line": 1, "character": text.splitlines()[1].index("at(")}
    symbols = c.request("textDocument/documentSymbol", textDocument=doc)
    assert [s["name"] for s in symbols] == ["at", "main"]
    target = c.request("textDocument/definition", textDocument=doc, position=pos)
    assert target["uri"] == uri and target["range"]["start"]["line"] == 0
    hover = c.request("textDocument/hover", textDocument=doc, position=pos)
    assert "async fn at" in str(hover), hover
    assert not c.request("textDocument/formatting", textDocument=doc, options={})
    assert c.change(uri, 2, text.replace("await ", ""))["diagnostics"]
    unguarded = text.replace("if i >= 0 and i < len(s) { return s[i] } return 0", "return s[i]")
    assert unguarded != text and c.change(uri, 3, unguarded)["diagnostics"]
    assert not c.change(uri, 4, text)["diagnostics"]
    c.stop()


if __name__ == "__main__":
    signal.alarm(90)
    if len(sys.argv) == 3:
        network(*sys.argv[1:])
    else:
        assert sys.argv[1] == "--compiler"
        compiler, work = sys.argv[2], Path(sys.argv[3]).resolve()
        editor(compiler, work)
        for mode in [[], ["--release"]]:
            for name, source in [("tcp", "tests/async_tcp.sd"), ("server", "examples/http_async.sd")]:
                sp.run([compiler, "build", source, *mode, "-o", work / name], check=True)
            network(work / "tcp", work / "server")
    print("async network OK")
