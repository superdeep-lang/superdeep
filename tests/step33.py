"""Exercise release and instrumented binaries against independent peers."""
from concurrent.futures import ThreadPoolExecutor
import fcntl
import json
import os
from pathlib import Path
import pty
import select
import signal
import socket
import ssl
import struct
import subprocess as sp
import sys
import tempfile
import termios
import time

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "bench/step33"), str(ROOT / "bench")]
from oracles import call, equivalent, pixels, predictions, requests, wire
from weights import model
from step31 import exchange, helpers


def web(binary):
    with sp.Popen([binary], stdin=sp.PIPE, stdout=sp.PIPE) as child:
        def ask(message):
            child.stdin.write(wire(message))
            child.stdin.flush()
            assert select.select([child.stdout], [], [], 15)[0]
            response = json.loads(child.stdout.readline())
            assert response["jsonrpc"] == "2.0" and response["id"] == message["id"]
            if "error" in response:
                return response["error"]["code"]
            result = response["result"]
            return result["content"][0]["text"] if "content" in result else result

        start, *messages = requests(8)
        assert ask(start)["capabilities"] == {"tools": {}}
        child.stdin.write(b'{"jsonrpc":"2.0","method":"notifications/initialized"}\n')
        listing = ask(dict(start, method="tools/list"))
        assert [t["name"] for t in listing["tools"]] == ["parse_html", "query_selector", "extract_text", "dom_stats"]
        items = "\n".join(f"item{i}" for i in range(8))
        values = ["parsed 25", "elements=25 text=16", items, items.replace("item", "title"),
                  "title3item3", items, "", "".join(f"title{i}item{i}" for i in range(8))]
        assert [ask(m) for m in messages] == values
        assert ask(call(12, "parse_html", html="<p></div>")) == -32602
        assert ask(call(13, "dom_stats")) == values[1]  # transaction on failed parse
        assert ask(call(14, "parse_html", html="<p class='info red'>A<!-- ignored --><br>B</p>")) == "parsed 2"
        assert ask(call(15, "query_selector", selector=".red")) == "AB"
        assert ask(call(16, "query_selector", selector="p >")) == -32602
        nested = 'before<div id="α"><div>A<b class="x y">β</b></div>C<br/>D</div>after'
        assert ask(call(17, "parse_html", html=nested)) == "parsed 4"
        for i, (selector, text) in enumerate([
            ("div", "AβCD\nAβ"), ("div .y", "β"), ("div div > b", "β"),
            ("#α > b", ""), ("#α b", "β"), ("#α > div", "Aβ"),
        ]):
            assert ask(call(18+i, "query_selector", selector=selector)) == text
        assert ask(call(24, "parse_html", html="<a>"*97 + "</a>"*97)) == -32602
        assert ask(call(25, "extract_text")) == "beforeAβCDafter"
        assert ask(call(26, "parse_html", html="")) == "parsed 0"
        assert ask(call(27, "extract_text")) == ""
        assert ask(dict(start, method="other")) == -32601
        assert child.communicate(b"{\n", timeout=10)[0].startswith(b'{"jsonrpc":"2.0","id":null,"error":{"code":-32700')
        assert child.returncode == 0


def terminal(binary):
    def resize(rows, cols):
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))

    def read_until(value):
        data = b""
        end = time.monotonic() + 10
        while value not in data:
            assert select.select([child.stdout], [], [], max(0, end-time.monotonic()))[0], data
            block = os.read(child.stdout.fileno(), 8192)
            assert block
            data += block
        return data

    master, slave = pty.openpty()
    try:
        resize(24, 80)
        initial = termios.tcgetattr(slave)
        with sp.Popen([binary], stdin=slave, stdout=sp.PIPE) as child:
            read_until(b"q quit")
            assert not termios.tcgetattr(slave)[3] & (termios.ECHO | termios.ICANON)
            os.write(master, b"j")
            assert b"Superdeep" not in read_until(b"\x1b[3;1H>")
            resize(30, 100)
            os.kill(child.pid, signal.SIGWINCH)
            read_until(b"100x30")
            os.write(master, b"\x1b[A")
            read_until(b"\x1b[2;1H>")
            os.write(master, b"q")
            assert child.communicate(timeout=10)[0].endswith(b"\x1b[?1049l")
            assert child.returncode == 0
        final = termios.tcgetattr(slave)
        for state in (initial, final):
            state[3] &= ~getattr(termios, "PENDIN", 0)
        assert initial == final
    finally:
        os.close(master)
        os.close(slave)


def server(binary, work):
    helpers["certificates"](work)
    client = ssl.create_default_context(cafile=str(work / "root.pem"))
    client.minimum_version = ssl.TLSVersion.TLSv1_3
    with sp.Popen([binary, "4", "24"], cwd=work, stdout=sp.PIPE) as child:
        try:
            port = helpers["port_of"](child)
            with ThreadPoolExecutor(8) as pool:
                list(pool.map(lambda i: exchange(port, client, i), range(24)))
            assert child.wait(timeout=15) == 0
        finally:
            if child.poll() is None:
                child.kill()
    persistent(binary, work, client)


def persistent(binary, work, client):
    def post(i, policy=b"keep-alive"):
        body = json.dumps({"id": i, "text": "bounded reuse"}).encode()
        return (b"POST /echo HTTP/1.1\r\nHost: localhost\r\nConnection: " + policy +
                b"\r\nContent-Type: application/json\r\nContent-Length: %d\r\n\r\n" % len(body) + body)

    cases = [(post(1) + post(2, b"close"), [1, 2]),
             (post(3, b"keep-alive, close") + post(4), [3]),
             (post(5, b"keep-alive\r\nConnection: close") + post(6), [5]),
             (b"".join(post(i) for i in range(65)), list(range(64)))]
    with sp.Popen([binary, "2", str(len(cases)), "--fresh"], cwd=work, stdout=sp.PIPE) as srv:
        try:
            port = helpers["port_of"](srv)
            for data, ids in cases:
                with socket.create_connection(("127.0.0.1", port), 10) as sock:
                    with client.wrap_socket(sock, server_hostname="localhost") as peer:
                        peer.sendall(data[:11])
                        peer.sendall(data[11:])
                        with peer.makefile("rb") as buf:
                            for pos, expected in enumerate(ids):
                                assert buf.readline() == b"HTTP/1.1 200 OK\r\n"
                                headers = {}
                                while (line := buf.readline()) != b"\r\n":
                                    key, value = line.split(b":", 1)
                                    headers[key.lower()] = value.strip()
                                final = pos + 1 == len(ids)
                                assert headers[b"connection"] == (b"close" if final else b"keep-alive")
                                body = buf.read(int(headers[b"content-length"]))
                                assert json.loads(body) == {"id": expected, "text": "bounded reuse"}
                            assert not buf.read(1)
                        assert peer.version() == "TLSv1.3" and not peer.session.has_ticket
            assert srv.wait(timeout=15) == 0
        finally:
            if srv.poll() is None:
                srv.kill()


def exercise(folder, work):
    def run(name, *args):
        return sp.check_output([folder / name, *args], cwd=work, timeout=60)

    assert run("gpu", "cpu").splitlines() == [b"cpu", b"Superdeep CPU SIMD", b"false"]
    backend, label, flag = run("gpu", "auto").splitlines()
    assert label and (backend, flag) in [(b"cpu", b"false"), (b"metal", b"true"), (b"vulkan", b"true")]
    if sys.platform == "darwin" and backend == b"metal":
        assert run("gpu", "metal", ROOT / "bench/step33/custom.metal").splitlines()[-1] == b"true"
    print("auto", backend, label, flag, flush=True)
    run("raytracer", "simd.png")
    expected = pixels((work / "simd.png").read_bytes())
    assert len(set(expected)) > 180
    run("raytracer", "compute.png", "--gpu", "cpu")
    assert pixels((work / "compute.png").read_bytes()) == expected
    (work / "weights.sdq").write_bytes(model())
    text = run("infer")
    assert [i for i, p in predictions(text)][:4] == [167, 77, 218, 236]
    equivalent(text, run("infer", "weights.sdq", "--gpu", "cpu"))
    web(folder / "web_mcp")
    terminal(folder / "tui")
    outputs = [run("tui", "--snapshot") for _ in range(2)]
    assert outputs[0] == outputs[1] and outputs[0].count(b"Superdeep") == 1
    tree = work / "tree"
    for i in range(24):
        path = tree / str(i) / "sub"
        path.mkdir(parents=True)
        (path / "file").write_bytes(b"x"*i)
    (tree / "loop").symlink_to(tree)
    (tree / "file").write_bytes(b"abc")
    assert json.loads(run("sdu", tree, "--json")) == {"files": 25, "bytes": 279}
    assert b"25\t279\t" in run("sdu", tree)
    server(folder / "https", work)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(sys.argv[1]).resolve(), Path(tmp))
    print("Step 33 compute, PNG, SDQ1, live MCP, PTY, parallel walk and concurrent TLS passed")
