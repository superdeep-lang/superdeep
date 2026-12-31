"""Check both backends against an independent TLS peer at batch boundaries."""
from pathlib import Path
import select
import socket
import ssl
import subprocess as sp
import sys
import tempfile
from step23 import certificates

SOURCE = """
import std.http
import std.tls
fn main() {
    let config = as_Ok(tls.client(arg(0)))
    let base = "https://127.0.0.1:" + arg(1) + "/"
    let n = parse_int(arg(2))
    var urls = Vec[str]()
    for i in 0..n { push(inout urls, base + to_str(i)) }
    let result = http.get_many_tls13(config, urls, 30000)
    if is_Ok(result) {
        let replies = as_Ok(move(result))
        assert(len(replies) == n)
        for i in 0..n {
            assert(replies[i].body == to_str(i))
        }
        println("ok", n)
    } else {
        println(as_Err(result))
    }
    as_Ok(tls.close_client(config))
}
"""


def test(root, program, count, large):
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(root/"chain.pem", root/"leaf.key")
    with socket.create_server(("127.0.0.1", 0)) as server:
        server.settimeout(15)
        cmd = [program, root/"root.pem", str(server.getsockname()[1]), str(count)]
        if count > 64:
            assert sp.check_output(cmd, timeout=10) == b"invalid HTTPS batch budget\n"
        else:
            with sp.Popen(cmd, stdout=sp.PIPE) as proc:
                try:
                    raw, _ = server.accept()
                    raw.settimeout(15)
                    raw.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                    with ctx.wrap_socket(raw, server_side=True) as conn:
                        assert conn.version() == "TLSv1.3"
                        for i in range(count):
                            wire = b""
                            while b"\r\n\r\n" not in wire:
                                part = conn.recv(4096)
                                assert part and len(wire) < 8192
                                wire += part
                            assert wire.startswith(b"GET /%d HTTP/1.1\r\n" % i)
                            assert wire.endswith(b"\r\n\r\n") and wire.count(b"GET ") == 1
                            policy = b"close" if i+1 == count else b"keep-alive"
                            assert b"Connection: "+policy+b"\r\n" in wire
                            body = b"x"*262144 if large else str(i).encode()
                            conn.sendall(b"HTTP/1.1 200 OK\r\nConnection: "+policy+
                                         b"\r\nContent-Length: %d\r\n\r\n" % len(body)+body)
                    out, _ = proc.communicate(timeout=10)
                    assert proc.returncode == 0, (proc.returncode, out)
                    assert out == (b"HTTPS batch response budget exceeded\n" if large
                                   else b"ok %d\n" % count), out
                finally:
                    if proc.poll() is None:
                        proc.kill()
        assert not select.select([server], [], [], 0)[0], "additional connection"
        print(program.name, count, "large" if large else "ordinary", "OK")


if __name__ == "__main__":
    if not __debug__:
        sys.exit("Assertions required")
    with tempfile.TemporaryDirectory() as stage:
        folder = Path(stage)
        certificates(folder)
        src = folder / "batch.sd"
        src.write_text(SOURCE)
        for name, flags in [("direct", ["--fast", "--strict-native"]), ("release", ["--release"])]:
            exe = folder/name
            sp.run([sys.argv[1], "build", src, *flags, "--no-cache", "-o", exe],
                   check=True, timeout=120)
            for n in (1, 64, 65):
                test(folder, exe, n, False)
            test(folder, exe, 64, True)
