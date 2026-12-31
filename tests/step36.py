"""Drive two real sockets, terminate the provider, then verify persisted state."""
import argparse
from contextlib import contextmanager
from hashlib import sha256
import json
from pathlib import Path
import select
import socket
import subprocess as sp
import tempfile
from time import monotonic_ns

ROOT = Path(__file__).resolve().parents[1]
APP = ROOT/"examples/orders"
SUITE = ROOT/"tests/step36.sd"


def digest(path):
    return sha256(path.read_bytes()).hexdigest()


@contextmanager
def server(work, cwd, mode):
    with sp.Popen([work/"reserve", mode], cwd=cwd, stdout=sp.PIPE) as child:
        try:
            assert select.select([child.stdout], [], [], 10)[0]
            port = int(child.stdout.readline())
            assert 0 < port < 65536
            yield child, port
        finally:
            if child.poll() is None:
                child.kill()
            child.wait(timeout=10)


def crash(work, folder, mode):
    with server(work, folder, mode) as (proc, port):
        addr = ("127.0.0.1", port)
        with socket.create_connection(addr, 5) as a, socket.create_connection(addr, 5) as b:
            for client, i in [(a, 7), (b, 8)]:
                body = json.dumps(dict(id=i, units=3), separators=(",", ":")).encode()
                client.sendall(b"POST /orders HTTP/1.1\r\nHost: localhost\r\nContent-Length: "
                               + str(len(body)).encode() + b"\r\n\r\n" + body)
            assert select.select([proc.stdout], [], [], 6)[0]
            assert proc.stdout.readline().strip() == ("barrier "+mode).encode()
            proc.kill()
            assert proc.wait(timeout=5) < 0
            assert not a.recv(1) and not b.recv(1)


def browser(args, work, folder, out):
    binary = work/"confirm"
    config = work/"ui.json"
    with server(work, folder, "ui") as (_, port):
        config.write_text(json.dumps(dict(browser=str(args.browser), isolated_ci=args.isolated_ci,
                                          origin=f"http://127.0.0.1:{port}")))
        command = [args.compiler, "qa", SUITE, "--json", "--pin", SUITE, digest(SUITE),
                   "--adapter", binary, digest(binary), "--adapter-capability", "webdriver",
                   "--webdriver", args.driver, digest(args.driver),
                   "--adapter-input", "ui.json", config, digest(config), "--adapter-case", "order",
                   "--artifacts", out/"shots", "--timeout-ms", "45000"]
        r = sp.run(command, cwd=ROOT, capture_output=True, timeout=110)
        (out/"browser.json").write_bytes(r.stdout)
        assert r.returncode == 0, (r.stderr[:700], r.stdout[-1400:])
        data = json.loads(r.stdout)
        assert data["ok"] and data["stats"]["adapter_passed"] == 1
        return dict(browser=digest(args.browser), driver=digest(args.driver),
                    adapter=digest(binary), report=digest(out/"browser.json"))


def check(args, work, out):
    runs = {}
    modes = ("debug", "fast", "release") if args.all_modes else ("debug",)
    for mode in modes:
        flags = [] if mode == "debug" else ["--"+mode]
        for name in ["reserve", "retry", "reader"]:
            sp.run([args.compiler, "build", APP/(name+".sd"), *flags, "-o", work/name],
                   cwd=ROOT, check=True, timeout=180)
        for variant in ["lost", "early", "torn", "stale"]:
            start = monotonic_ns()
            key = mode+"-"+variant
            folder = work/key
            folder.mkdir()
            crash(work, folder, "early" if variant == "early" else "crash")
            wal = folder/"case.wal"
            before = digest(wal)
            if variant == "torn":
                with wal.open("r+b") as f:
                    f.truncate(wal.stat().st_size - 1)
            with server(work, folder, "stale" if variant == "stale" else "restart") as (proc, port):
                state = "empty" if variant in ("early", "torn") else "committed"
                r = sp.run([work/"retry", f"http://127.0.0.1:{port}", state],
                           cwd=folder, capture_output=True, timeout=25)
                if variant == "stale":
                    assert r.returncode == 1 and b"expected status 409, got 201" in r.stderr, r
                else:
                    assert r.returncode == 0 and json.loads(r.stdout)["status"] == "proved", r
                    assert proc.wait(timeout=5) == 0
            read = sp.run([work/"reader"], capture_output=True, cwd=folder, timeout=10)
            if variant == "stale":
                assert read.returncode == 1 and b"orders" in read.stderr, read
            else:
                assert read.returncode == 0 and read.stdout == b"one durable reservation\n", read
            runs[key] = dict(ns=monotonic_ns()-start, before=before, after=digest(wal),
                             trace=r.stdout.decode().strip(), error=r.stderr.decode().strip(),
                             reader=read.stdout.decode().strip(), reader_error=read.stderr.decode().strip())
            print(key, "OK", flush=True)
    if args.driver:
        sp.run([args.compiler, "build", APP/"confirm.sd", "-o", work/"confirm"],
               cwd=ROOT, check=True, timeout=180)
        runs["ui"] = browser(args, work, work/(modes[-1]+"-lost"), out)
        print("Chromium receipt OK")
    report = dict(schema=1, compiler=digest(args.compiler), suite=digest(SUITE),
                  sources={p.name: digest(p) for p in sorted(APP.glob("*.sd"))}, runs=runs)
    (out/"recovery.json").write_text(json.dumps(report, indent=2)+"\n")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("requires Python assertions")
    p = argparse.ArgumentParser()
    p.add_argument("compiler", type=Path)
    p.add_argument("--browser", type=Path)
    p.add_argument("--driver", type=Path)
    p.add_argument("--isolated-ci", action="store_true")
    p.add_argument("--output", type=Path, required=True)
    p.add_argument("--all-modes", action="store_true")
    a = p.parse_args()
    if bool(a.driver) != bool(a.browser):
        p.error("supply both browser and driver")
    for key in ["compiler", "driver", "browser"]:
        if getattr(a, key):
            setattr(a, key, getattr(a, key).resolve(strict=True))
    a.output.mkdir(parents=True)
    with tempfile.TemporaryDirectory() as tmp:
        check(a, Path(tmp), a.output.resolve())
