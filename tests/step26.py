"""Black-box orchestration only. Provider, clients, contracts and reader are .sd."""
import json
from pathlib import Path
import select
import shutil
import socket
import sqlite3
import subprocess as sp
import sys
from tempfile import TemporaryDirectory

from step23 import certificates, port_of

if not __debug__:
    raise SystemExit("Run the regression harness with Python assertions enabled")

ROOT = Path(__file__).resolve().parents[1]
COMPILER = Path(sys.argv[1]).resolve() if __name__ == "__main__" else None


def run(*args, cwd, error=None):
    r = sp.run(args, cwd=cwd, capture_output=True, text=True, timeout=120)
    if error is None:
        assert r.returncode == 0, (args, r.returncode, r.stderr[:1200], r.stdout[-1200:])
    else:
        assert r.returncode == 1 and error in r.stderr, (args, r)
    return r.stdout


def native(work):
    # Include instantiated standard modules. A successful exit alone allows
    # optional checks to stay unresolved.
    for action in ("verify", "explain"):
        report = json.loads(run(COMPILER, action, "tests/step26.sd", "--json", cwd=work))
        checks = report["obligations"]
        assert {"std.contract", "std.load", "std.service", "std.dbtest"} <= {o["file"] for o in checks}
        missing = [o for o in checks if not o["discharged"]]
        assert not missing, missing[:3]
        if action == "explain":
            assert report["bounds"]["checked"] == 0

    def qa(*args, failure=None):
        cmd = [COMPILER, "qa", "tests/step26.sd", "--isolated", "--json", *args]
        r = sp.run(cmd, cwd=work, capture_output=True, text=True, timeout=180)
        assert r.returncode == (1 if failure else 0), (cmd, r.stderr[:1200], r.stdout[-1800:])
        report = json.loads(r.stdout)
        assert not report["blockers"] and report["ok"] == (failure is None)
        stats = report["stats"]
        if failure is None:
            assert stats["passed"] == stats["executed"] == stats["discovered"] == 8
            assert stats["examples"] == 4
        else:
            assert stats["selected"] == stats["failed"] == 1
            bad, = [t for t in report["tests"] if t["result"]["status"] == "failed"]
            assert failure in bad["result"]["message"], bad
            assert "step26.sd:" in bad["result"]["location"], bad
            print(args[-1], bad["result"]["message"])

    qa("--require-event", "lost-reply", "--require-event", "retry-accepted",
       "--require-event", "reservation-reopened", "--require-event", "migration-reopened", "--require-event", "torn-recovery",
       "--require-row", "test_handler/existing", "--require-row", "test_handler/conflict")
    qa("--release", "--reverse")
    for test, fault, expected in [
        ("handler", "rename", "POST /orders missing required $.units"),
        ("handler", "null", "$.units expected integer, got null"),
        ("handler", "status", "conflict POST /orders expected status 409, got 200"),
        ("outbound", "extra", "unexpected outbound POST /charge"),
        ("outbound", "again", "unexpected outbound POST /reserve"),
        ("outbound", "missing", "missing outbound call"),
        ("outbound", "header", "outbound header mismatch Idempotency-Key"),
        ("outbound", "body", "outbound body mismatch"),
        ("recovery", "torn", "last complete transaction at cut"),
        ("migration", "fake-restart", "restart requires an existing file store"),
        ("reply_loss", "duplicate", "durable reservations expected 1, actual 2"),
        ("workload_math", "short", "invalid or incomplete workload"),
        ("workload_math", "errors", "workload error budget exceeded"),
        ("workload_math", "latency", "workload p95 exceeded"),
    ]:
        qa("--exact", "test_" + test, "--provider", fault, failure=expected)


def differential(work):
    # Never share a provider-specific file. Compare the common SQL subset
    # after both rollback and commit, then read the same rows after restart.
    source = work / "query.sd"
    source.write_text('import std.sql\nfn main(){var db=sql.open(arg(0)) '
                      'print(as_Ok(sql.execute(inout db,arg(1))))}\n')
    program = work / "query"
    run(COMPILER, "build", source, "-o", program, cwd=work)
    statements = [
        "CREATE TABLE items(id INT PRIMARY KEY, qty INT)",
        "INSERT INTO items VALUES(1,10),(2,20),(3,30)",
        "BEGIN", "UPDATE items SET qty=0 WHERE id=2", "ROLLBACK",
        "BEGIN", "UPDATE items SET qty=qty+5 WHERE id=3", "DELETE FROM items WHERE id=1",
        "CREATE INDEX by_qty ON items(qty)", "COMMIT"]
    probes = ["SELECT id, qty FROM items ORDER BY id", "SELECT COUNT(*) FROM items",
              "SELECT id FROM items WHERE qty=20", "SELECT SUM(qty) FROM items"]
    for memory in (True, False):
        name = ":memory:" if memory else "items.wal"
        oracle = ":memory:" if memory else work / "items.sqlite"
        for phase in [statements + probes] if memory else [statements + probes, probes]:
            db = sqlite3.connect(oracle, isolation_level=None)
            try:
                expected = "".join("\t".join(map(str, row)) + "\n"
                                   for sql in phase for row in db.execute(sql))
            finally:
                db.close()
            actual = run(program, name, ";".join(phase), cwd=work)
            assert actual == expected == "2\t20\n3\t35\n2\n2\n55\n", (expected, actual)
    print("SQLite common subset passed in memory, on disk and after reopening")


def interrupted_clients(p, port):
    def observe(text):
        assert select.select([p.stdout], [], [], 6)[0] and p.stdout.readline().strip() == text
    partial = b"POST /orders HTTP/1.1\r\nHost: localhost\r\nContent-Length: 18\r\n\r\n{"
    with socket.create_connection(("127.0.0.1", port), timeout=5) as client:
        client.sendall(partial)
        client.shutdown(socket.SHUT_WR)
        assert client.recv(1) == b""
    observe(b"cancelled")
    with socket.create_connection(("127.0.0.1", port), timeout=5) as client:
        client.sendall(partial)
        assert client.recv(1) == b""
    observe(b"expired")


def crash_after_commit(work, folder):
    with sp.Popen([work / "server", "crash"], cwd=folder, stdout=sp.PIPE, stderr=sp.PIPE) as p:
        try:
            with socket.create_connection(("127.0.0.1", port_of(p)), timeout=5) as client:
                body = b'{"id":7,"units":3}'
                client.sendall(b"POST /orders HTTP/1.1\r\nHost: localhost\r\nContent-Length: "
                               + str(len(body)).encode() + b"\r\n\r\n" + body)
                assert select.select([p.stdout], [], [], 6)[0]
                assert p.stdout.readline() == b"committed before reply\n"
                p.kill()
                assert p.wait(timeout=5) < 0
                assert client.recv(1) == b""
        finally:
            if p.poll() is None:
                p.kill()
            p.wait(timeout=10)
    assert run(work / "reader", cwd=folder) == "one durable reservation\n"


def scenario(work, mode):
    folder = work / ("case-" + mode)
    folder.mkdir()
    if mode == "restart":
        crash_after_commit(work, folder)
    server = [work / "server", mode]
    secure = mode == "tls"
    if secure:
        server.extend([work / "chain.pem", work / "leaf.key"])
    faults = {"rename": "empty POST /orders missing required $.units",
              "null": "empty POST /orders $.units expected integer, got null",
              "status": "conflict POST /orders expected status 409, got 200"}
    lost = mode in ("lost", "duplicate")
    with sp.Popen(server, cwd=folder, stdout=sp.PIPE, stderr=sp.PIPE) as p:
        try:
            port = port_of(p)
            origin = ("https" if secure else "http") + f"://127.0.0.1:{port}"
            if mode == "cancel":
                interrupted_clients(p, port)
            if mode in ("overlap", "stale"):
                assert run(work / "overlap", origin, cwd=folder) == "one 201 and one 200\n"
            elif mode == "load":
                r = json.loads(run(work / "workload", origin, cwd=folder))
                assert (r["warmup"], r["samples"], r["concurrency"], r["errors"], r["error_ppm"]) == (3, 32, 1, 0, 0)
                assert 0 < r["p50_ns"] <= r["p95_ns"] <= r["p99_ns"] <= r["max_ns"] <= r["duration_ns"]
                print(json.dumps(r, sort_keys=True))
            else:
                out = run(work / "consumer", origin, work / "root.pem" if secure else "",
                          "lost" if lost else mode, cwd=folder, error=faults.get(mode))
                if mode in faults:
                    print(mode, "consumer caught", faults[mode])
                    return
                assert out == "consumer passed\n"
            out, err = p.communicate(timeout=10)
            assert p.returncode == 0 and not err, (mode, p.returncode, out, err)
            if lost:
                assert out == b"dropped after commit\n"
            if mode in ("overlap", "stale"):
                assert out == b"both observed empty\n"
        finally:
            if p.poll() is None:
                p.kill()
            p.wait(timeout=10)
    # A different address space opens the WAL only after the writer exits.
    duplicate = mode in ("duplicate", "commit-rejected", "stale")
    error = "durable reservations expected 1\n, actual 2" if duplicate else None
    out = run(work / "reader", cwd=folder, error=error)
    if not duplicate:
        assert out == "one durable reservation\n"
    print(mode, "HTTP passed, reader caught two reservations" if duplicate else "passed with one durable reservation")


def campaign(work):
    # Exercise only the installed compiler and unprivileged application sources.
    shutil.copytree(ROOT / "examples/orders", work / "examples/orders")
    (work / "tests").mkdir()
    shutil.copyfile(ROOT / "tests/step26.sd", work / "tests/step26.sd")
    (work / "row.sd").write_text("never load this local file for std.sql")
    native(work)
    differential(work)
    certificates(work)
    for name in ("server", "reader", "consumer", "overlap", "workload"):
        run(COMPILER, "build", f"examples/orders/{name}.sd", "-o", work / name, cwd=work)
    for mode in ("original", "lost", "rename", "duplicate", "commit-rejected", "null",
                 "status", "overlap", "stale", "cancel", "restart", "tls", "load"):
        scenario(work, mode)


if __name__ == "__main__":
    if sys.argv[1] == "--instrumented":
        directory = Path(sys.argv[2]).resolve()
        certificates(directory)
        for variant in ("lost", "overlap", "tls", "load"):
            scenario(directory, variant)
        print("Step 26 instrumented services passed")
        sys.exit(0)
    with TemporaryDirectory() as tmp:
        campaign(Path(tmp))
    print("Step 26 QA-13 through QA-20 passed with controls")
