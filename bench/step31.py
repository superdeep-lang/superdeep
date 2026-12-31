"""Shared local service fixtures for the native executable tests."""
from http.client import HTTPResponse
import json
import os
from pathlib import Path
import runpy
import socket
import ssl
import sys

ROOT = Path(__file__).resolve().parents[1]
helpers = runpy.run_path(str(ROOT / "tests/step23.py"))
sys.path.insert(0, str(ROOT / "bench/step33"))
from oracles import requests, wire


def require(ok, what):
    if not ok:
        raise RuntimeError(what)


def stop(proc):
    if proc.poll() is None:
        proc.terminate()
    proc.wait(timeout=10)
    proc.stdout.close()


def exchange(port, ctx, i):
    value = {"id": i, "text": "Superdeep loopback"}
    body = json.dumps(value, separators=(",", ":")).encode()
    wire = (b"POST /echo HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n"
            b"Content-Type: application/json\r\nContent-Length: %d\r\n\r\n" % len(body) + body)
    with socket.create_connection(("127.0.0.1", port), 8) as raw:
        # Avoid the delayed-ACK interaction between the final client TLS flight
        # and the first POST. Use the same socket policy for every server.
        raw.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        with ctx.wrap_socket(raw, server_hostname="localhost") as peer:
            assert peer.version() == "TLSv1.3" and not peer.session_reused
            peer.sendall(wire)
            with HTTPResponse(peer) as resp:
                resp.begin()
                assert resp.status == 200 and json.loads(resp.read()) == value


def session(port, context, lane):
    # Include the authenticated connection in each sequence of 12 messages.
    with socket.create_connection(("127.0.0.1", port), 8) as raw:
        raw.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        with context.wrap_socket(raw, server_hostname="localhost") as peer:
            require(peer.version() == "TLSv1.3" and not peer.session_reused, "fresh handshake required")
            for i in range(12):
                payload = {"id": lane*12+i, "text": "Superdeep loopback"}
                body = json.dumps(payload, separators=(",", ":")).encode()
                policy = b"keep-alive" if i < 11 else b"close"
                wire = (b"POST /echo HTTP/1.1\r\nHost: localhost\r\nConnection: %s\r\n"
                        b"Content-Type: application/json\r\nContent-Length: %d\r\n\r\n" % (policy, len(body)))
                peer.sendall(wire + body)
                with HTTPResponse(peer) as reply:
                    reply.begin()
                    require(reply.status == 200 and json.loads(reply.read()) == payload, "reply mismatch")
                    if i < 11:
                        require(not reply.will_close, "premature close")


def tls_profile(ctx, port):
    # Observe an actual authenticated exchange on this client. Remove
    # the message callback before timing. TLS 1.3 ServerHello, RFC 8446.
    keys = []
    def observe(conn, direction, version, content_type, typ, body):
        if direction == "read" and content_type == 22 and typ == 2:
            p = 39 + body[38]
            suite = body[p:p+2].hex()
            p += 5
            while p < len(body):
                kind = int.from_bytes(body[p:p+2], "big")
                size = int.from_bytes(body[p+2:p+4], "big")
                if kind == 51 and size > 2:
                    keys.append((body[p+4:p+6].hex(), suite))
                p += 4 + size

    ctx._msg_callback = observe
    try:
        exchange(port, ctx, 1)
    finally:
        ctx._msg_callback = None
    group, suite = keys[-1]
    return dict(group={"001d": "X25519", "11ec": "X25519MLKEM768"}.get(group, group),
                cipher={"1301": "AES128-GCM", "1302": "AES256-GCM", "1303": "CHACHA20"}.get(suite, suite))


def context(work):
    ctx = ssl.create_default_context(cafile=str(work/"root.pem"))
    ctx.minimum_version = ctx.maximum_version = ssl.TLSVersion.TLSv1_3
    ctx.set_alpn_protocols(["http/1.1"])
    return ctx


def resumption(ctx, port):
    # Never include resumed traffic in a timed batch or save ticket material.
    session = None
    body = b'{"id":1,"text":"resume"}'
    wire = (b"POST /echo HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n"
            b"Content-Type: application/json\r\nContent-Length: %d\r\n\r\n" % len(body) + body)
    for resume in (False, True):
        with socket.create_connection(("127.0.0.1", port), 8) as raw:
            raw.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            with ctx.wrap_socket(raw, server_hostname="localhost", session=session) as peer:
                require(peer.version() == "TLSv1.3" and peer.session_reused == resume, "resumption")
                peer.sendall(wire)
                with HTTPResponse(peer) as response:
                    response.begin()
                    require(response.status == 200 and json.loads(response.read()) == json.loads(body),
                            "resumption echo")
                if not resume:
                    session = peer.session
                    require(session.has_ticket, "missing ticket")
    return True


def probe(ctx, port):
    negotiated = tls_profile(ctx, port)
    count = 0

    def observe(conn, direction, version, content, kind, body):
        nonlocal count
        if direction == "read" and content == 22 and kind == 4:
            count += 1  # NewSessionTicket. Never record the contents.

    ctx._msg_callback = observe
    try:
        exchange(port, ctx, 1)
    finally:
        ctx._msg_callback = None
    return dict(**negotiated, tickets=count)
