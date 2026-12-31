"""Instrument the generated LLVM functions as well as the native C caller."""
import argparse
import os
import platform
from pathlib import Path
import re
import shutil
import socket
import subprocess as sp
import sys
import tempfile
import zlib

ROOT = Path(__file__).resolve().parents[1]


def run(*argv, **opts):
    return sp.run(argv, check=True, **opts)


def sanitize(compiler, kind, work, ffi_only, python_asan=False):
    flags = ["-O1", f"-fsanitize={kind}", "-fno-omit-frame-pointer", "-pthread", "-lm"]
    if platform.machine() == "x86_64":
        # The compiler selects host-specific pshufb intrinsics, even at -O0.
        flags.append("-march=native")
    env = dict(os.environ, ASAN_OPTIONS="halt_on_error=1", TSAN_OPTIONS="halt_on_error=1")

    def instrument(source, dest, library=False):
        ir = dest.with_suffix(".ll")
        run(compiler, "ir", ROOT / source, *(["--lib"] if library else []), "-o", ir)
        data, count = re.subn(r"^(define [^\n]+?) *\{$", r"\1 sanitize_" + kind + " {",
                              ir.read_text(), flags=re.MULTILINE)
        if not count:
            raise RuntimeError("no LLVM functions found")
        ir.write_text(data)
        options = ["-fPIC", "-dynamiclib" if sys.platform == "darwin" else "-shared"] if library else []
        # Linux executables can link compiler-rt statically. Check the
        # instrumented object before the linker resolves those references.
        obj = dest.with_suffix(".o")
        run("clang", ir, "-c", *(f for f in flags if f != "-lm"),
            *(["-fPIC"] if library else []), "-o", obj)
        symbols = sp.check_output(["nm", "-u", obj])
        marker = b"__asan_report" if kind == "address" else b"__tsan_read"
        if marker not in symbols:
            raise RuntimeError("missing instrumented loads")
        extra = [ROOT / "src/reactor.c"] if "\n; reactor " in data else []
        if sys.platform == "darwin" and "\n; sdeep.framework Metal\n" in data:
            extra.extend(["-framework", "Metal"])
        if "\n; sdeep.link z\n" in data:
            extra.append("-lz")
        if "\n; subprocess " in data:
            extra.append(ROOT / "src/process.c")
        if "\n; platform " in data:
            extra.append(ROOT / "src/platform.c")
            if sys.platform == "linux":
                extra.append("-ldl")
        if "\n; tls " in data:
            extra.append(ROOT / "src/tls.c")
            if sys.platform == "linux":
                extra.append("-ldl")
        if "\n; crypto " in data:
            crypto = work / "crypto.o"
            if sys.platform == "darwin":
                # Apple's runtime requires Apple Clang's instrumentation ABI.
                # Give host Clang the uninstrumented Rust IR and mark the
                # attribute groups before running its sanitizer passes.
                ir = work / "crypto.ll"
                run("rustc", "--edition=2021", "--crate-type=lib", "--emit=llvm-ir",
                    "-Cpanic=abort", "-Crelocation-model=pic", "-O",
                    ROOT / "src/crypto_host.rs", "-o", ir)
                data, count = re.subn(r"^(attributes #\d+ = \{ )", r"\1sanitize_" + kind + " ",
                                      ir.read_text(), flags=re.MULTILINE)
                if not count:
                    raise RuntimeError("missing Rust IR attribute groups")
                ir.write_text(data)
                run("clang", "-x", "ir", "-c", "-O1", f"-fsanitize={kind}",
                    "-fno-omit-frame-pointer", ir, "-o", crypto)
            else:
                # Keep Linux on rustc's own LLVM regardless of host Clang version.
                run("rustc", "--edition=2021", "--crate-type=lib", "--emit=obj",
                    "-Cpanic=abort", "-Crelocation-model=pic", "-O", "-Zsanitizer=" + kind,
                    ROOT / "src/crypto_host.rs", "-o", crypto, env=dict(env, RUSTC_BOOTSTRAP="1"))
            if marker not in sp.check_output(["nm", "-u", crypto]):
                raise RuntimeError("missing crypto instrumentation")
            extra.append(crypto)
        run("clang", obj, *extra, *flags, *options, "-o", dest)

    def ffi(source, module, caller, label):
        suffix = ".dylib" if sys.platform == "darwin" else ".so"
        library = work / ("lib" + module + suffix)
        instrument(source, library, True)
        run(compiler, "bind", ROOT / source, "--c", "-o", work / (module + ".h"))
        fixture = ROOT / "tests/ffi" / caller
        binary = work / caller
        run("clang", "-std=c99", fixture.with_suffix(".c"), "-I", work, library, *flags, "-o", binary)
        run(binary, env=env)
        print(kind, "C ABI passed", label, flush=True)
        if not python_asan or kind != "address" or sys.platform != "darwin":
            return
        # Load the same runtime at interpreter startup, before ctypes loads the library.
        runtime = sp.check_output(
            ["clang", "-print-file-name=libclang_rt.asan_osx_dynamic.dylib"], text=True
        ).strip()
        if not Path(runtime).is_absolute() or not Path(runtime).is_file():
            raise RuntimeError("Clang could not locate its macOS ASan runtime")
        run(compiler, "bind", ROOT / source, "--python", "-o", work / (module + ".py"))
        python_env = dict(env, DYLD_INSERT_LIBRARIES=runtime, PYTHONPATH=str(work))
        python_env.pop("SDEEP_LIBRARY", None)
        run(sys.executable, "-B", fixture.with_suffix(".py"), env=python_env)
        print("address", label, "Python ABI passed", flush=True)

    # All four callers check fast/slow decimals, C-locale formatting,
    # regex matching and recovery after a failure with live allocations.
    ffi("tests/ffi/main.sd", "main", "caller", "scalar, regex and decimals")
    if ffi_only:
        return
    if sys.platform == "linux":
        # Test the same instrumented library inside real host processes.
        short = "asan" if kind == "address" else "tsan"
        runtime = sp.check_output(["clang", "-print-file-name=libclang_rt." + short + "-"
                                   + platform.machine() + ".so"], text=True).strip()
        if not Path(runtime).is_absolute() or not Path(runtime).is_file():
            raise RuntimeError(f"missing Clang shared {short} runtime")
        host = dict(env, LD_PRELOAD=runtime)
        host.pop("SDEEP_LIBRARY", None)
        source = ROOT / "tests/ffi/main.sd"
        run(compiler, "bind", source, "--python", "-o", work / "main.py")
        py = dict(host, PYTHONPATH=str(work))
        if kind == "address":
            # CPython retains interpreter allocations at shutdown. Match only
            # the immediate allocator caller (never a Python ancestor of a
            # native allocation). The C harness has no suppressions.
            supp = work / "python.supp"
            supp.write_text("leak:/python3.\nleak:libpython3.\n")
            py.update(ASAN_OPTIONS="halt_on_error=1:detect_leaks=1:malloc_context_size=2",
                      LSAN_OPTIONS=f"suppressions={supp}")
        run(sys.executable, "-B", ROOT / "tests/ffi/caller.py", env=py, timeout=45)
        print(kind, "Python ABI passed including traps", flush=True)
        if shutil.which("bun"):
            run(compiler, "bind", source, "--ts", "-o", work / "main.ts")
            shutil.copyfile(ROOT / "tests/ffi/caller.ts", work / "caller.ts")
            # Bundle before instrumentation to avoid racing the Bun transpiler.
            # Bun 1.5 installs a non-ASan-aligned alternate signal stack on its
            # main thread. Worker threads use the sanitizer's aligned stack.
            run("bun", "build", "caller.ts", "--target=bun", "--outfile=caller.js", cwd=work)
            args = ["caller.js"] if kind == "thread" else [
                "-e", 'const w=new Worker("./caller.js"); w.onerror=e=>{console.error(e);process.exit(2)};']
            out = sp.check_output(["bun", *args], cwd=work, env=host, timeout=45)
            if out.strip() != b"Bun OK":
                raise RuntimeError(f"incomplete Bun test: {out!r}")
            print(kind, "Bun ABI passed including traps", flush=True)
        include = Path(os.environ.get("NODE_INCLUDE_DIR", "/usr/include/node"))
        if shutil.which("node") and (include / "node_api.h").is_file():
            # Instrument both the generated bridge and the library from ffi().
            bridge = work / "main.node.c"
            run(compiler, "bind", ROOT / "tests/ffi/main.sd", "--node", "-o", bridge)
            run("clang", "-std=c99", "-I", include, "-shared", "-fPIC", bridge,
                "-L", work, "-lmain", "-Wl,-rpath,$ORIGIN", *flags, "-o", work / "main.node")
            shutil.copyfile(ROOT / "tests/ffi/caller.cjs", work / "caller.cjs")
            run("node", work / "caller.cjs", env=host, timeout=45)
            print(kind, "Node ABI passed including traps", flush=True)
        else:
            print("Node sanitizer skipped (requires node and node_api.h)", flush=True)
    ffi("bench/transactions.sd", "transactions", "caller_json", "JSON")
    corpus = work / "flate.bin"
    run(sys.executable, "-B", ROOT / "tests/ffi/flate_oracle.py", corpus)
    codec = "examples/flate/codec.sd"
    lib = work / ("libcodec.dylib" if sys.platform == "darwin" else "libcodec.so")
    instrument(codec, lib, True)
    run(compiler, "bind", ROOT / codec, "--c", "-o", work / "codec.h")
    replay = work / "replay"
    run("clang", "-std=c99", ROOT / "tests/ffi/flate_c.c", "-I", work, lib, *flags, "-o", replay)
    run(replay, corpus, env=env)
    print(kind, "flate differential passed", flush=True)
    os_exe = work / "os"
    instrument("tests/os.sd", os_exe)
    os_env = dict(env, SDEEP_TEST="hello")
    os_env.pop("SDEEP_MISSING_7", None)
    if sp.check_output([os_exe], env=os_env, cwd=work, timeout=10) != b"OS OK\n":
        raise RuntimeError("incorrect OS result")
    exited = sp.run([os_exe, "exit"], capture_output=True, env=env, timeout=10)
    if exited.returncode != 23 or exited.stdout != b"flushed" or exited.stderr:
        raise RuntimeError(f"exit or flush failed: {exited}")
    print(kind, "OS and exit passed", flush=True)
    net = work / "net"
    instrument("tests/net.sd", net)
    for host in ("127.0.0.1", "::1"):
        if host == "::1":
            try:
                with socket.socket(socket.AF_INET6) as probe:
                    probe.bind((host, 0))
            except OSError:
                print("IPv6 loopback unavailable", flush=True)
                continue
        if sp.check_output([net, host], env=env, timeout=10) != b"TCP OK\n":
            raise RuntimeError("incorrect TCP result")
        print(kind, host, "TCP passed", flush=True)
    server = work / "http_json"
    instrument("examples/http_json.sd", server)
    run(sys.executable, "-B", ROOT / "tests/http_json.py", server, env=env, timeout=30)
    print(kind, "HTTP passed", flush=True)
    tcp18, http18 = work / "tcp18", work / "http18"
    instrument("tests/async_tcp.sd", tcp18)
    instrument("examples/http_async.sd", http18)
    run(sys.executable, "-B", ROOT / "tests/async18.py", tcp18, http18, env=env, timeout=90)
    print(kind, "async TCP and HTTP passed", flush=True)
    fanout = work / "fanout"
    instrument("bench/step18/fanout.sd", fanout)
    ids = sp.check_output([fanout], env=env, timeout=30).splitlines()
    assert sorted(map(int, ids)) == list(range(10000))
    print(kind, "structured fanout passed", flush=True)
    db = work / "sdeepdb"
    instrument("tests/step19_db.sd", db)
    if sp.check_output([db, work / "test.wal"], env=env, timeout=30) != b"sdeepdb OK\n":
        raise RuntimeError("database replay mismatch")
    print(kind, "sdeepdb recovery and compaction passed", flush=True)
    sql = work / "ssqlite"
    instrument("tests/step23_sql.sd", sql)
    if sp.check_output([sql, work / "sql.wal"], env=env, timeout=90) != b"step23 SQL OK\n":
        raise RuntimeError("SQL transaction mismatch")
    print(kind, "ssqlite transactions, indexes and torn commits passed", flush=True)
    transport = work / "transport"
    instrument("tests/step23_crypto_tls_http.sd", transport)
    run(sys.executable, "-B", ROOT / "tests/step23.py", transport, env=env, timeout=120)
    print(kind, "crypto, TLS verification and HTTP router passed", flush=True)
    batch = work / "batch"
    stream = work / "mcp-events"
    instrument("tests/step41.sd", stream)
    run(sys.executable, "-B", ROOT / "tests/step41.py", "--binary", stream, env=env, timeout=120)
    print(kind, "MCP event-stream controls passed", flush=True)
    instrument("tests/step45.sd", batch)
    run(sys.executable, "-B", ROOT / "tests/step45.py", "--binary", batch, env=env, timeout=90)
    print(kind, "HTTPS batch and deadline passed", flush=True)
    step32 = work / "step32"
    instrument("tests/step32.sd", step32)
    if sp.check_output([step32], env=env, timeout=30) != b"step32 OK\n":
        raise RuntimeError("Step 32 sample mismatch")
    print(kind, "Step 32 verified indexing passed", flush=True)
    sample = work / "step34"
    instrument("tests/step34.sd", sample)
    if sp.check_output([sample], env=env, timeout=30) != b"step34 OK\n":
        raise RuntimeError("Step 34 reference mismatch")
    print(kind, "Step 34 reference passed", flush=True)
    platform31 = work / "platform31"
    instrument("tests/step31.sd", platform31)
    run(sys.executable, "-B", ROOT / "tests/step31.py", platform31, env=env, timeout=150)
    print(kind, "Step 31 threads, sockets, TLS, streaming, PTY, filesystem and compression passed", flush=True)
    stage = work / "step33"
    stage.mkdir()
    instrument("tests/step33.sd", stage / "gpu")
    instrument("bench/step33/https.sd", stage / "https")
    for name in ("tui", "sdu", "web_mcp", "infer", "raytracer"):
        instrument(f"examples/flagship/{name}.sd", stage / name)
    run(sys.executable, "-B", ROOT / "tests/step33.py", stage, env=env, timeout=210)
    print(kind, "Step 33 compute, flagships, PTY and shared TLS passed", flush=True)

    orders = work / "orders"
    orders.mkdir()
    fixtures = orders / "fixtures"
    instrument("tests/step26.sd", fixtures)
    if sp.check_output([fixtures], env=env, cwd=orders, timeout=90) != b"step26 fixtures OK\n":
        raise RuntimeError("Step 26 fixture mismatch")
    print(kind, "Step 26 contract, outbound stub, recovery and load math passed", flush=True)
    for name in ("server", "consumer", "reader", "overlap", "workload"):
        instrument(f"examples/orders/{name}.sd", orders / name)
    run(sys.executable, "-B", ROOT / "tests/step26.py", "--instrumented", orders,
        env=env, timeout=120)
    print(kind, "Step 26 HTTP, TLS, retry, overlap, storage and workload passed", flush=True)
    fmt = work / "sdfmt"
    instrument("selfhost/main.sd", fmt)
    files = sorted(path for root in ("apps", "bench", "examples", "selfhost", "std", "tests")
                   for path in (ROOT / root).rglob("*.sd"))
    expected = sp.check_output([compiler, "fmt", "--stdout", *files])
    if sp.check_output([fmt, *files], env=env, timeout=60) != expected:
        raise RuntimeError("self-hosted formatter mismatch")
    print(kind, "selfhost corpus passed", len(files), flush=True)
    # Exercise the native timing driver as well as the language fixture.
    # Alternating short matches and literals put the wide lookup on a
    # different stream from the performance receipt.
    codec = work / "native22"
    instrument("bench/step22.sd", codec)
    plain = b"".join(f"row={i:07d} value={i % 73:02d} ".encode() for i in range(55000))[:1 << 20]
    for name, bits in (("raw", -15), ("gzip", 31)):
        encoder = zlib.compressobj(6, wbits=bits)
        (work / name).write_bytes(encoder.compress(plain) + encoder.flush())
        elapsed, output = sp.check_output([codec, name], cwd=work, env=env, timeout=60).split(b"\n", 1)
        if int(elapsed) <= 0 or output != plain:
            raise RuntimeError("Step 22 native decoder mismatch")
        print(kind, "Step 22 native", name, "passed", flush=True)
    particles = work / "particles"
    instrument("bench/particles.sd", particles)
    n, steps = 150_003, 64
    checksum = sum(9*(i & 1023) + 44 + (steps+1)*((i & 7)+1) for i in range(n))
    for mode in ["column-serial", "column-parallel"]:
        result = sp.check_output([particles, str(n), str(steps), mode], env=env)
        if result != f"{checksum}\n".encode():
            raise RuntimeError(f"incorrect particle checksum for {mode}")
        print(kind, "particles", mode, "passed", flush=True)
    log = work / "log"
    log.write_bytes(b"miss\n" * 1800000 + b"needle\nlast needle")
    rows = work / "rows"
    rows.write_bytes(b"a;1.0\nb;-1.0\n" * 740000)
    transactions = work / "events"
    transactions.write_bytes((b'{"active":true,"amount":2,"note":"' + b'a'*1000 + b'"}\n') * 10000
                             + b'{"active":true,"amount":7}')
    log_data = log.read_bytes()
    score = sum(log_data.count(x) * (3*x+1) for x in range(97, 123))
    for source, args, expected in [
        ("bench/transactions.sd", [transactions], b"20007\n"),
        ("tests/json_parallel.sd", [], b"parallel JSON OK\n"),
        ("bench/step13/score.sd", [log], f"{score}\n".encode()),
        ("tests/step13.sd", [], b"99 99 24 10 17 2 sample-ok\n"),
        ("tests/step15.sd", [], b"3 -1\n4\n"),
        ("tests/step17.sd", [], b"limits OK\n"),
        ("tests/step18.sd", [], b"joined\nasync OK\n"),
        ("tests/step20_cli.sd", [], b"cli OK\n"),
        ("tests/step20_process.sd", [], b"process OK\n"),
        ("tests/step20_prop.sd", [], b"properties OK\n"),
        ("examples/pycli/tool.sd", ["-v", "--min=500", ROOT / "examples/pycli/jobs.json"],
         b"cksum 1914540468\nmac-test\t703\nlinux-build\t924\n"),
        ("tests/json.sd", [], b"JSON OK\n"),
        ("tests/traits.sd", [], b"42 42 3\n"),
        ("tests/contracts.sd", [], b"396 67 4 7\n"),
        ("tests/regex.sd", [], b"regex OK\n"),
        ("tests/step21.sd", [], b"step21 OK\n"),
        ("tests/step22.sd", [], b"step22 OK\n"),
        ("tests/step30.sd", [], b"step30 OK\n"),
        ("tests/step29.sd", [], b"step29 OK\n"),
        ("tests/step28.sd", [], b"step28 model OK\n"),
        ("tests/step35.sd", [], b"step35 OK\n"),
        ("tests/step36.sd", [], b"step36 OK\n"),
        ("tests/step43.sd", [], b"fairness and refinement OK\n"),
        ("tests/step91.sd", [], b"step91 clients OK\n"),
        ("tests/step92.sd", [], b"Step 92 native clients passed\n"),
        ("tests/step93.sd", [], b"Step 93 verifier passed\n"),
        ("tests/step27.sd", [], b"step27 pixels OK\n"),
        ("tests/ergonomics.sd", [], b"ergonomics OK\n"),
        ("tests/resize.sd", [], b"42 65537 99\n"),
        ("tests/parallel_columns.sd", [], b"10007\n"),
        ("apps/sgrep.sd", ["needle", log], b"needle\nlast needle\n"),
        ("apps/onebrc.sd", [rows], b"{a=1.0/1.0/1.0, b=-1.0/-1.0/-1.0}\n"),
    ]:
        dest = work / Path(source).stem
        instrument(source, dest)
        if sp.check_output([dest, *args], env=env) != expected:
            raise RuntimeError(f"incorrect output from {source}")
        print(kind, source, "passed", flush=True)
        if source == "apps/sgrep.sd":
            out = sp.check_output([dest, "-E", "^(last )?need[le]+$", log], env=env)
            if out != b"needle\nlast needle\n":
                raise RuntimeError("incorrect sgrep -E output")
            print(kind, "sgrep -E passed", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--compiler", type=Path, default=ROOT / "target/release/deep")
    parser.add_argument("--kind", choices=["address", "thread"])
    parser.add_argument("--ffi-only", action="store_true")
    parser.add_argument("--python-asan", action="store_true",
                        help="include Python ASan (already on for full Linux runs)")
    opts = parser.parse_args()
    if opts.python_asan and (sys.platform not in ("linux", "darwin") or opts.kind == "thread"
                             or (sys.platform == "linux" and opts.ffi_only)):
        parser.error("--python-asan needs an address run and the full suite on Linux")
    for sanitizer in [opts.kind] if opts.kind else ["address", "thread"]:
        with tempfile.TemporaryDirectory() as tmp:
            sanitize(opts.compiler.resolve(), sanitizer, Path(tmp), opts.ffi_only, opts.python_asan)
