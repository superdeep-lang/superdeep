"""Supplement the reference sanitizers with instrumented Linux dev runtime objects."""
import os
from pathlib import Path
import platform
import subprocess as sp
import sys
import tempfile

from step32 import ROOT, SD


def run(tmp, kind):
    # Match bench/sanitize.py's Linux Rust instrumentation. Keep the
    # ordinary direct-emitter machine code and replace only the helper.
    obj = tmp / f"{kind}.o"
    sp.run(["rustc", "--edition=2021", "--crate-type=lib", "--emit=obj", "-Cpanic=abort",
            "-Crelocation-model=pic", "-O", f"-Zsanitizer={kind}", ROOT / "src/native/runtime.rs",
            "-o", obj], env=dict(os.environ, RUSTC_BOOTSTRAP="1"), check=True)
    marker = b"__asan_report" if kind == "address" else b"__tsan_read"
    if marker not in sp.check_output(["nm", "-u", obj]):
        raise RuntimeError(f"missing {kind} instrumentation")
    for unit in ("host", "bridge", "tls", "capture", "digest", "tasks", "resources", "reactor"):
        objname = tmp / f"{kind}-{unit}.o"
        src = ROOT / "src/native" / ("bridge.c" if unit == "tls" else f"{unit}.c")
        if unit == "reactor":
            src = ROOT / "src/reactor.c"
        sp.run(["clang", "-std=c11", "-Wall", "-Wextra", "-Werror", "-fPIC", "-O2",
                f"-fsanitize={kind}", *(["-DSD_TLS"] if unit == "tls" else []),
                "-c", src, "-o", objname], check=True)
    log = tmp / f"{kind}.log"
    env = dict(os.environ, PATH=f'{tmp}:{os.environ["PATH"]}', HELPER=str(obj),
               LINK_LOG=str(log), KIND=kind, ASAN_OPTIONS="halt_on_error=1:detect_leaks=1",
               TSAN_OPTIONS="halt_on_error=1")
    for mode in ("arguments", "expanded", "storage", "numbers", "adapters", "matrix", "failures", "edits", "chain"):
        folder = tmp / f"{kind}-{mode}"
        folder.mkdir()
        sp.run([sys.executable, "-B", ROOT / "tests/step34.py", SD, mode, folder], env=env, check=True)
        print(kind, mode, "passed", flush=True)
    sp.run([sys.executable, "-B", ROOT / "tests/step45.py", SD,
            "--fast", "--strict-native", "--no-cache"], cwd=ROOT, env=env, check=True)
    sp.run([sys.executable, "-B", ROOT / "tests/step54.py", SD], cwd=ROOT, env=env, check=True)
    sp.run([sys.executable, "-B", ROOT / "tests/step55.py", SD], cwd=ROOT, env=env, check=True)
    sp.run([sys.executable, "-B", ROOT / "tests/step56.py", SD], cwd=ROOT, env=env, check=True)
    sp.run([sys.executable, "-B", ROOT / "tests/step57.py", SD], cwd=ROOT, env=env, check=True)
    sp.run([sys.executable, "-B", ROOT / "tests/step60.py", SD], cwd=ROOT, env=env, check=True)
    sp.run([sys.executable, "-B", ROOT / "tests/step61.py", SD], cwd=ROOT, env=env, check=True)
    sp.run([sys.executable, "-B", ROOT / "tests/step65.py", SD], cwd=ROOT, env=env, check=True)
    print(kind, len(log.read_text().splitlines()), "instrumented helper links")


if __name__ == "__main__":
    if platform.system() != "Linux" or platform.machine() != "x86_64":
        sys.exit("This additional runtime audit requires Linux x86-64.")
    with tempfile.TemporaryDirectory() as stage:
        tmp = Path(stage)
        # Only in this audit, route the final link through compiler-rt.
        shim = tmp / "gcc"
        shim.write_text("""#!/usr/bin/env python3
import os, subprocess, sys
args = sys.argv[1:]
i = max(i for i, x in enumerate(args) if x.endswith(".o"))
if "sd_init" not in subprocess.check_output(["nm", args[i]], text=True):
    sys.exit("unexpected helper")
args[i] = os.environ["HELPER"]
for j, path in enumerate(args[:i]):
    if path.endswith(".o"):
        names = subprocess.check_output(["nm", path], text=True)
        for name, unit in (("sd_os_sync", "host"), ("sd_os_platform", "bridge"),
                           ("sd_os_crypto", "digest"), ("sd_os_run", "capture"),
                           ("sd_os_transport", "tls"), ("sd_launch", "tasks"), ("sd_dev_raw", "resources"),
                           ("sda_pool", "reactor")):
            if " T " + name + chr(10) in names:
                args[j] = args[i][:-2] + "-" + unit + ".o"
with open(os.environ["LINK_LOG"], "a") as log:
    print(args[i], file=log)
os.execvp("clang", ["clang", "-fsanitize=" + os.environ["KIND"], *args])
""")
        shim.chmod(0o700)
        for kind in ("address", "thread"):
            run(tmp, kind)
