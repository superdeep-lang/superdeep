"""Offline peers for both directions of the HTTP/TLS integration test."""
import contextlib
import http.client
import os
from pathlib import Path
import select
import socket
import ssl
import subprocess as sp
import sys
import tempfile


def certificates(work):
    def openssl(*args):
        sp.run(["openssl", *args], cwd=work, stderr=sp.PIPE, check=True)

    # Generate fresh, short-lived keys. No machine trust store modifications.
    for who in ("root", "leaf"):
        openssl("genpkey", "-algorithm", "EC", "-pkeyopt", "ec_paramgen_curve:P-256",
                "-out", who + ".key")
    (work / "ext").write_text("""[req]
distinguished_name=dn
[dn]
[ca]
basicConstraints=critical,CA:TRUE
keyUsage=critical,keyCertSign,cRLSign
subjectKeyIdentifier=hash
[server]
basicConstraints=critical,CA:FALSE
keyUsage=critical,digitalSignature
extendedKeyUsage=serverAuth
subjectAltName=DNS:localhost,IP:127.0.0.1,IP:::1
""")
    openssl("req", "-new", "-x509", "-key", "root.key", "-days", "2", "-subj",
            "/CN=Step23 CA", "-config", "ext", "-extensions", "ca", "-out", "root.pem")
    openssl("req", "-new", "-key", "leaf.key", "-subj", "/CN=localhost", "-out", "csr")
    openssl("x509", "-req", "-in", "csr", "-CA", "root.pem", "-CAkey", "root.key",
            "-set_serial", "123", "-days", "1", "-extfile", "ext", "-extensions", "server",
            "-out", "leaf.pem")
    (work / "chain.pem").write_bytes((work / "leaf.pem").read_bytes() + (work / "root.pem").read_bytes())


def port_of(proc):
    assert select.select([proc.stdout], [], [], 15)[0], "listener timed out"
    return int(proc.stdout.readline())


def exercise(binary, work, *, aws=False):
    def run(*args, **kwargs):
        return sp.check_output([binary, *args], timeout=20, **kwargs).decode().strip()

    ca = work / "root.pem"
    cert = work / "chain.pem"
    key = work / "leaf.key"
    assert run() == "step23 crypto HTTP OK"
    missing = dict(os.environ, SDEEP_OPENSSL_LIB=str(work / "missing"))
    unavailable = "AWS-LC unavailable or conflicting TLS settings" if aws else "OpenSSL 3 unavailable"
    assert run("reject", "localhost", "1", "localhost", "", env=missing) == unavailable
    bad_crypto = [str(work / "missing")]
    if sys.platform.startswith("linux"):
        bad_crypto.append("libc.so.6")
    for path in bad_crypto:
        env = dict(os.environ, SDEEP_OPENSSL_CRYPTO_LIB=path)
        assert run("reject", "localhost", "1", "localhost", "", env=env) == unavailable
    data = '{"id":23,"text":"echo"}'
    for host in ("127.0.0.1", "::1"):
        env = os.environ.copy()
        if sys.platform.startswith("linux") and not aws:
            env.update(SDEEP_OPENSSL_LIB="libssl.so.3", SDEEP_OPENSSL_CRYPTO_LIB="libcrypto.so.3")
        with sp.Popen([binary, "server", host, "4", cert, key, "fresh"], stdout=sp.PIPE) as srv:
            try:
                port = port_of(srv)
                authority = host if ":" not in host else f"[{host}]"
                run("scoped", host, str(port), ca, f"https://{authority}:{port}", env=env)
                assert srv.wait(timeout=10) == 0
            finally:
                if srv.poll() is None:
                    srv.kill()
        for secure in (False, True):
            args = [binary, "server", host, str(11 if secure else 10)]
            if secure:
                args.extend([cert, key])
            with sp.Popen(args, stdout=sp.PIPE) as srv:
                try:
                    port = port_of(srv)
                    authority = host if ":" not in host else f"[{host}]"
                    url = ("https" if secure else "http") + f"://{authority}:{port}"
                    if secure:
                        for name, trust in [("bad.invalid", ca), ("localhost", "")]:
                            assert "verification" in run("reject", host, str(port), name, trust)
                    else:
                        assert run("post", url + "/echo", data, env=missing) == data
                        assert run("get", url + "/users/me") == "self"
                    assert run("request", url + "/echo", data, ca, "2").splitlines() == [data] * 2
                    ctx = ssl.create_default_context(cafile=str(ca))
                    ctx.minimum_version = ssl.TLSVersion.TLSv1_3
                    for method, path, code, value in [
                            ("GET", "/users/99?x", 200, "99"), ("GET", "/users/me", 200, "self"),
                            ("PUT", "/users/a", 200, "a"), ("DELETE", "/users/7", 204, ""),
                            ("POST", "/echo", 200, data), ("GET", "/missing", 404, "not found")]:
                        with contextlib.ExitStack() as stack:
                            sock = stack.enter_context(socket.create_connection((host, port), 5))
                            if secure:
                                sock = stack.enter_context(ctx.wrap_socket(sock, server_hostname="localhost"))
                                assert sock.version() == "TLSv1.3"
                            head = f"{method} {path} HTTP/1.1\r\nHost: localhost\r\n"
                            sock.sendall((head + "Transfer-Encoding: chunked\r\n\r\n").encode())
                            sock.sendall(f"{len(data):x}\r\n{data}\r\n0\r\n\r\n".encode())
                            with http.client.HTTPResponse(sock) as response:
                                response.begin()
                                assert (response.status, response.read().decode()) == (code, value)
                    if secure:
                        with socket.create_connection((host, port), 5) as s:
                            with ctx.wrap_socket(s, server_hostname="localhost") as t:
                                t.sendall(b"GET /users/me HTTP/1.1\r\nHost: localhost\r\n\r\n")
                                while t.recv(4096):
                                    pass
                                t.unwrap().close()
                    assert srv.wait(timeout=10) == 0
                finally:
                    if srv.poll() is None:
                        srv.kill()
    # Independent peer verifies SNI and both permitted protocol versions.
    for version in (ssl.TLSVersion.TLSv1_2, ssl.TLSVersion.TLSv1_3):
        names = []
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ctx.minimum_version = ctx.maximum_version = version
        ctx.load_cert_chain(cert, key)
        ctx.set_servername_callback(lambda _, name, __: names.append(name))
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
            listener.listen()
            listener.settimeout(8)
            url = f"https://localhost:{listener.getsockname()[1]}/echo"
            with sp.Popen([binary, "request", url, data, ca, "2"], stdout=sp.PIPE) as p:
                for _ in range(2):
                    with listener.accept()[0] as s, ctx.wrap_socket(s, server_side=True) as conn:
                        wire = b""
                        while not wire.endswith(data.encode()):
                            part = conn.recv(4096)
                            assert part
                            wire += part
                        for piece in (b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n",
                                      b"\r\n2\r\nok\r\n", b"0\r\n\r\n"):
                            conn.sendall(piece)
                assert p.communicate(timeout=5)[0] == b"ok\nok\n" and p.returncode == 0
                assert names == ["localhost", "localhost"]


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        certificates(Path(tmp))
        exercise(sys.argv[1], Path(tmp))
    print("step23 loopback OK")
