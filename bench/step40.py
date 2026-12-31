"""Edit, build and execute actual applications. No comparative timing claims."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import ssl
import subprocess as sp
import sys
import tempfile
import time

import step31 as apps
from step31 import session

compiler = Path(sys.argv[1]).resolve()


def observe(path, old, new, args=(), payload=b""):
    start = time.perf_counter_ns()
    src.write_text(path.read_text().replace(old, new))
    report = json.loads(sp.check_output([compiler, "build", src, "--fast", "--json",
                                         "-o", exe], timeout=90))
    built = time.perf_counter_ns()
    body = sp.check_output([exe, *args], input=payload, cwd=work, timeout=10)
    print(json.dumps(dict(edit=str(path), backend=report["backend"], fallback=report["fallback"],
                          build_ns=built-start, total_ns=time.perf_counter_ns()-start,
                          sha256=hashlib.sha256(body).hexdigest())))
    return body


with tempfile.TemporaryDirectory() as d:
    work = Path(d)
    src, exe = work/"entry.sd", work/"app"
    for dependency in Path("apps/sdeepdb").glob("*.sd"):
        shutil.copy(dependency, work)
    for n in range(3):
        word = f"review{n}"
        assert observe(Path("examples/hello.sd"), "Hello", word, ["agent"]) == f"{word}, agent!\n".encode()
        assert word.encode() in observe(Path("examples/flagship/tui.sd"), "Superdeep", word, ["--snapshot"])
        db = Path("apps/sdeepdb/main.sd")
        assert not observe(db, '"put"', f'"{word}"', ["store", word, "title", word])
        assert sp.check_output([exe, "store", "get", "title"], cwd=work) == f"{word}\n".encode()
        body = observe(Path("examples/flagship/web_mcp.sd"), "1.0", word,
                       payload=b"".join(apps.wire(m) for m in apps.requests(32)))
        assert json.loads(body.splitlines()[0])["result"]["serverInfo"]["version"] == word

    apps.helpers["certificates"](work)
    source = Path("bench/step33/https.sd")
    ctx = ssl.create_default_context(cafile=str(work/"root.pem"))
    ctx.minimum_version = ctx.maximum_version = ssl.TLSVersion.TLSv1_3
    # Keep tracing separate from all timed comparisons.
    for workers in (1, 2):
        src.write_text(source.read_text().replace("else { 4 }", f"else {{ {workers} }}"))
        sp.run([compiler, "build", src, "--release", "-o", exe], check=True)
        with (work/"phases").open("wb") as log:
            server = sp.Popen([exe], cwd=work, stdout=sp.PIPE, stderr=log,
                              env=dict(os.environ, SDEEP_TLS_TRACE="1"))
            try:
                port = apps.helpers["port_of"](server)
                for i in range(16):
                    session(port, ctx, i)
            finally:
                apps.stop(server)
        phases, cpu, suspended = {}, {}, {}
        accept = [[], []]
        for line in (work/"phases").read_text().splitlines():
            if line.startswith("sdeep-tls "):
                row = dict(token.split("=") for token in line.split()[1:])
                if row["op"] == "18":
                    resumed = int(row["resumed"])
                    assert resumed in (0, 1)
                    accept[resumed].append(int(row["cpu_ns"]))
                phases.setdefault(row["op"], []).append(int(row["ns"]))
                if row["op"] in ("18", "19", "20"):
                    cpu.setdefault(row["op"], []).append(int(row["cpu_ns"]))
                    suspended.setdefault(row["op"], []).append(int(row["suspended_ns"]))
        assert all(len(phases[k]) >= minimum for k, minimum in [("18", 16), ("19", 192), ("20", 192)])
        assert len(phases["15"]) == 16 and len(cpu["18"]) == len(phases["18"])
        assert sum(cpu["18"]) > 0 and sum(suspended["18"]) > 0
        assert len(accept[0]) == 16
        assert sum(map(sum, accept)) == sum(cpu["18"])
        print(json.dumps(dict(workers=workers, accept_cpu_ns=accept, phase_ns=phases, cpu_ns=cpu, suspended_ns=suspended)))
