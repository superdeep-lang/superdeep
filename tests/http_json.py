"""Exercise the same bounded service in normal and instrumented builds."""
import http.client
import select
import socket
import subprocess
import sys

good = b'{"value":21}'
cases = [
    (good, None, b'{"double":42}'),
    (b'{"value":0,"text":"' + b"x"*12000 + b'"}', None, b'{"double":0}'),
    (b'{"value":4611686018427387903}', None, b'{"double":9223372036854775806}'),
    (b'{"value":4611686018427387904}', None, None),
    (b'{"value":-1}', None, None),
    (b'{"value":1.5}', None, None),
    (b'{"value":true}', None, None),
    (b'{', None, None),
    (b'{}', None, None),
    (good, b"Content-Length: 12\r\ncontent-length: 12", None),
    (good, b"Transfer-Encoding: chunked", None),
    (good, b"Content-Length: +12", None),
    (good, b"Content-Length: 65537", None),
    (good, b"Content-Length: 200", None),
]
with subprocess.Popen([sys.argv[1], str(len(cases))], stdout=subprocess.PIPE) as server:
    try:
        assert select.select([server.stdout], [], [], 10)[0], "listener startup timed out"
        port = int(server.stdout.readline())
        for payload, header, expected in cases:
            with socket.create_connection(("127.0.0.1", port), timeout=5) as sock:
                header = header or b"content-LENGTH: " + str(len(payload)).encode()
                sock.sendall(b"POST / HTTP/1.1\r\nHost: localhost\r\n" + header + b"\r\n\r\n" + payload)
                sock.shutdown(socket.SHUT_WR)
                response = http.client.HTTPResponse(sock)
                response.begin()
                assert response.status == (200 if expected else 400), (payload, response.status)
                assert response.getheader("Content-Type") == "application/json"
                assert int(response.getheader("X-Elapsed-Ns")) >= 0
                assert response.read() == (expected or b'{"error":"bad request"}')
                response.close()
        assert server.wait(10) == 0
    finally:
        if server.poll() is None:
            server.kill()
print("HTTP OK")
