"""Linux TLS client read-ahead with an independent MemoryBIO server."""
import os
from pathlib import Path
import socket
import ssl
import subprocess as sp
import sys
import tempfile
import time

from step23 import certificates

SOURCE = """
import std.tls

async fn main() {
    let config = as_Ok(tls.client(arg(0)))
    let port = parse_int(arg(1))
    let complete = arg(3) == "complete"
    if arg(2) == "sync" {
        let c = as_Ok(tls.connect_with(config, "127.0.0.1", port, "localhost", 5000))
        assert(as_Ok(tls.write(c, "request", 5000)) == 7)
        for i in 0..32 { assert(as_Ok(tls.read(c, 128, 5000)) == to_str(i)) }
        if complete {
            assert(as_Ok(tls.read(c, 1, 5000)) == "")
        } else {
            assert(is_Err(tls.read(c, 1, 500)))
        }
        as_Ok(tls.close(c))
    } else {
        let c = as_Ok(await tls.async_connect_with(config, "127.0.0.1", port, "localhost", 5000))
        assert(as_Ok(await tls.async_write(c, "request", 5000)) == 7)
        for i in 0..32 { assert(as_Ok(await tls.async_read(c, 128, 5000)) == to_str(i)) }
        if complete {
            assert(as_Ok(await tls.async_read(c, 1, 5000)) == "")
        } else {
            assert(is_Err(await tls.async_read(c, 1, 500)))
        }
        as_Ok(tls.close(c))
    }
    as_Ok(tls.close_client(config))
    println("ok")
}
"""


def serve(sock, ctx, mode):
    incoming, outgoing = ssl.MemoryBIO(), ssl.MemoryBIO()
    peer = ctx.wrap_bio(incoming, outgoing, server_side=True)

    def drive(action):
        while True:
            try:
                return action()
            except ssl.SSLWantReadError:
                if outgoing.pending:
                    sock.sendall(outgoing.read())
                data = sock.recv(16384)
                assert data, "client closed early"
                incoming.write(data)

    drive(peer.do_handshake)
    assert not peer.session_reused
    # Leave post-handshake tickets queued with the application records.
    # TLS 1.2 needs the final server flight before the request.
    if peer.version() == "TLSv1.2":
        sock.sendall(outgoing.read())
    assert drive(lambda: peer.read(128)) == b"request"
    for i in range(32):
        data = str(i).encode()
        assert peer.write(data) == len(data)
    if mode == "complete":
        try:
            peer.unwrap()
        except ssl.SSLWantReadError:
            pass
        sock.sendall(outgoing.read())
    elif mode == "stall":
        assert peer.write(b"x") == 1
        data = outgoing.read()
        sock.sendall(data[:3])
        time.sleep(.005)
        start = time.monotonic()
        sock.sendall(data[3:-1])
        while sock.recv(4096):
            pass
        assert time.monotonic() - start >= .4, "incomplete record did not wait"
    else:
        sock.sendall(outgoing.read())
        sock.shutdown(socket.SHUT_WR)


def run(exe, work, env):
    for version in (ssl.TLSVersion.TLSv1_2, ssl.TLSVersion.TLSv1_3):
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ctx.minimum_version = ctx.maximum_version = version
        ctx.load_cert_chain(work/"chain.pem", work/"leaf.key")
        for api in ("sync", "async"):
            for mode in ("complete", "truncated", "stall"):
                with socket.create_server(("127.0.0.1", 0)) as listener:
                    listener.settimeout(10)
                    args = [exe, work/"root.pem", str(listener.getsockname()[1]), api, mode]
                    with sp.Popen(args, env=env, stdout=sp.PIPE) as child:
                        try:
                            raw, _ = listener.accept()
                            with raw:
                                raw.settimeout(10)
                                serve(raw, ctx, mode)
                                assert child.communicate(timeout=10)[0] == b"ok\n"
                                assert child.returncode == 0
                        finally:
                            if child.poll() is None:
                                child.kill()


if __name__ == "__main__":
    if not __debug__ or sys.platform != "linux" or len(sys.argv) != 3:
        sys.exit("requires Linux, assertions, compiler and adapter")
    assert not any(k in os.environ for k in ("OPENSSL_CONF", "SDEEP_OPENSSL_LIB",
                   "SDEEP_OPENSSL_CRYPTO_LIB", "SDEEP_TLS_TRACE", "SDEEP_AWS_LC_LIB"))
    compiler, adapter = (Path(p).resolve(strict=True) for p in sys.argv[1:])
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        certificates(work)
        source = work/"client.sd"
        source.write_text(SOURCE)
        for flags in (["--fast", "--strict-native"], ["--release"]):
            exe = work/"client"
            sp.run([compiler, "build", source, "--no-cache", *flags, "-o", exe],
                   check=True, timeout=120)
            for provider in (None, adapter):
                env = os.environ.copy()
                if provider:
                    env["SDEEP_AWS_LC_LIB"] = str(provider)
                run(exe, work, env)
                print(flags, provider or "OpenSSL", "TLS 1.2/1.3 client record checks passed")
