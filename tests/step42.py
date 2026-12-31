"""Offline private product and optional real-provider controls."""
import hashlib
import json
import os
from pathlib import Path
import pwd
import socket
import subprocess as sp
import sys
import tempfile
import time
from step23 import certificates

sd = Path(sys.argv[1]).resolve()


def output(*args, cwd=None):
    return sp.check_output(args, cwd=cwd, timeout=50, text=True)


def pin(file):
    path = Path(file).resolve()
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    print(path.name, digest)
    return digest


def deploy(root):
    app, lib, store = [root/x for x in ("app", "lib", "state")]
    for path in (app, lib, store):
        path.mkdir()
    (app/"superdeep.toml").write_text('[dependencies]\naccount={path="../lib"}\n')
    (app/"main.sd").write_text('import "pkg:account"\nfn main(){println(account.version(),account.orders())}')
    (store/"orders").write_text("42")
    current = store/"current"
    for n in (1, 2, 3):
        (lib/"lib.sd").write_text('pub fn orders()->str{return read_file("orders")}\n'
                                   f'pub fn version()->int{{return {n}}}')
        output(sd, "lock", cwd=app)
        out = store/f"v{n}"
        result = json.loads(output(sd, "build", "--json", "--fast", "-o", out, cwd=app))
        assert pin(out) == result["sha256"]
        if n == 3:
            # A failed health check leaves the currently deployed app untouched.
            (store/"orders").rename(store/"saved")
            assert sp.run([out], cwd=store, capture_output=True).returncode != 0
            (store/"saved").rename(store/"orders")
            assert output(current, cwd=store) == "2 42\n"
            out = store/"v1"
        assert output(out, cwd=store) == f"{1 if n == 3 else n} 42\n"
        (store/"next").symlink_to(out)
        os.replace(store/"next", current)
        print("active", output(current, cwd=store).strip())
    assert output(current, cwd=store) == "1 42\n"


def parameter_wire(root, exe):
    # Check the actual PostgreSQL v3 bytes independently of the client.
    def word(n):
        return n.to_bytes(4, "big")

    def message(tag, data):
        return tag + word(len(data)+4) + data

    def read(conn, n):
        out = b""
        while len(out) < n:
            part = conn.recv(n-len(out))
            assert part
            out += part
        return out

    ack = message(b"1", b"") + message(b"2", b"")
    done = message(b"C", b"SELECT 1\0") + message(b"Z", b"I")
    row = message(b"D", b"\0\1" + word(3) + b"a'b")
    requests = message(b"P", b"\0SELECT $1 || $2\0\0\0")
    requests += message(b"B", b"\0\0\0\0\0\2" + word(3) + b"a'b" + word(0) + b"\0\0")
    requests += message(b"E", bytes(5)) + message(b"S", b"")
    path = str(root/"pg.sock")
    with socket.socket(socket.AF_UNIX) as server:
        server.bind(path)
        server.listen()
        server.settimeout(8)
        for mode, reply in (("success", ack+row+done), ("missing", done),
                            ("order", message(b"2", b"")), ("duplicate", ack+ack),
                            ("truncated", ack+row[:-1]), ("limit", b"D"+word(9000000))):
            with sp.Popen([exe, "wire", path, mode], stdout=sp.PIPE) as proc:
                try:
                    with server.accept()[0] as conn:
                        conn.settimeout(5)
                        startup = word(196608)+b"user\0tester\0database\0local\0\0"
                        assert read(conn, len(startup)+4) == word(len(startup)+4)+startup
                        conn.sendall(message(b"R", word(0))+message(b"Z", b"I"))
                        assert read(conn, len(requests)) == requests
                        conn.sendall(reply)
                    assert proc.wait(timeout=5) == 0, mode
                finally:
                    if proc.poll() is None:
                        proc.kill()
    print("PostgreSQL binding wire and five error controls passed")


def providers(root, exe):
    pg = Path(os.environ["PG_BIN"])
    data = root/"data"
    for name in ("initdb", "postgres", "pg_ctl"):
        pin(pg/name)
    output(pg/"initdb", "-D", data, "--auth-local=peer", "--auth-host=reject", "--no-locale")
    def control(cmd):
        output(pg/"pg_ctl", "-w", "-D", data, "-l", root/"db.log", "-o",
               f"-k {root} -c listen_addresses='' -c statement_timeout=3000", cmd)
    control("start")
    try:
        print(output(exe, "postgres", root/".s.PGSQL.5432", pwd.getpwuid(os.getuid()).pw_name))
    finally:
        control("stop")

    certificates(root)
    js = """const fs=require('fs'),h=require('http2');
const s=h.createSecureServer({key:fs.readFileSync('leaf.key'),cert:fs.readFileSync('chain.pem')});
s.on('stream',(stream,hdr)=>{stream.respond({':status':200});stream.end('orders')});
s.listen(0,'127.0.0.1',()=>console.log(s.address().port));"""
    curl = "/usr/bin/curl"
    with sp.Popen(["node", "-e", js], cwd=root, stdout=sp.PIPE) as server:
        try:
            url = f"https://127.0.0.1:{int(server.stdout.readline())}/"
            args = [root/"root.pem", url, root]
            print(output(exe, "h2", curl, pin(curl), *args))
            assert sp.run([exe, "h2", curl, "0"*64, *args], capture_output=True).returncode == 1
        finally:
            server.terminate()

    gecko, browser = os.environ["GECKODRIVER"], os.environ["FIREFOX"]
    pin(gecko)
    pin(browser)
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    with sp.Popen([gecko, "--host", "127.0.0.1", "--port", str(port)],
                  env=dict(os.environ, HOME=str(root)), stdout=sp.DEVNULL) as driver:
        try:
            for _ in range(100):
                try:
                    socket.create_connection(("127.0.0.1", port), 1).close()
                    break
                except OSError:
                    time.sleep(.05)
            print(output(exe, "firefox", browser, str(port)))
        finally:
            driver.terminate()


with tempfile.TemporaryDirectory() as d:
    root = Path(d)
    exe = root/"product"
    output(sd, "build", "tests/step42.sd", "-o", exe)
    spans = list(map(json.loads, output(exe).splitlines()))
    assert len(spans) == 2 and all(s["trace"] == "42" and s["status"] == 200 for s in spans)
    authority = json.loads(output(sd, "explain", "tests/step42.sd", "--json"))["authority"]
    assert {"os_run_clean", "os_transport", "open_read"} <= set(authority["primitives"])
    deploy(root)
    parameter_wire(root, exe)
    if "--live" in sys.argv:
        providers(root, exe)
    print("product controls passed")
