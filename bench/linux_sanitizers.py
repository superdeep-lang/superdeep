"""Run the Linux contributor checks with the documented Node distribution."""
import argparse
import hashlib
import os
from pathlib import Path
import platform
import shutil
import subprocess as sp
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
NODE = "node-v22.24.0-linux-x64"
# SHA-256 of the executable and Node-API inputs in the official Linux x64 tarball.
FILES = {
    "bin/node": "72e21d4997cdf1d1b4046a02d2d8556a5efae6d1d734d077674bc6b1e83a117e",
    "include/node/node_version.h": "f8f0d95a3b4669b28e3d74c5862d848a9491f9ca301b3df14ee8423922ec13e5",
    "include/node/node_api.h": "2d4560831e525b47b060ec8a0864ab73993df9e20215ce9f0fe7b24cd31af32a",
    "include/node/node_api_types.h": "088766b3cf1f0cd9b292c361ad30f7a04e7cc6db35a20ca52c572c1adf9635e7",
    "include/node/js_native_api.h": "624b39a85f0fe332f7cc1eb537e98f0e119be8503c742265fef6bdd53893adc8",
    "include/node/js_native_api_types.h": "c63d227f42878411e2a291ce81e0adf83ce57b81c0ea806740108b979b741156",
}


def node_environment(root, work):
    # Shadow only Node. A different Bun or Clang in the prefix must not take over.
    for name, expected in FILES.items():
        with (root / name).open("rb") as stream:
            if hashlib.file_digest(stream, "sha256").hexdigest() != expected:
                raise ValueError(f"expected {name} from the official {NODE}.tar.xz")
    (work / "node").symlink_to(root / "bin/node")
    env = dict(os.environ, PATH=str(work) + os.pathsep + os.environ["PATH"],
               NODE_INCLUDE_DIR=str(root / "include/node"))
    version = sp.check_output(["node", "-p", 'process.version+" "+process.versions.modules'],
                              env=env, timeout=45).strip()
    if version != b"v22.24.0 127":
        raise ValueError(f"unexpected Node version or ABI {version!r}")
    print(NODE, "ABI 127", root, flush=True)
    return env


def passed(status, output, markers):
    errors = ("ERROR: AddressSanitizer", "ERROR: LeakSanitizer", "WARNING: ThreadSanitizer",
              "FATAL: ThreadSanitizer", "Node sanitizer skipped")
    lines = output.splitlines()
    return (status == 0 and all(lines.count(m) == 1 for m in markers)
            and not any(error in output for error in errors))


def probe(kind, name, label, args, marker, host):
    # A runtime can print its success marker and still fail at shutdown.
    try:
        child = sp.run([name, *args], env=host, stdout=sp.PIPE, stderr=sp.STDOUT,
                       text=True, timeout=45)
    except sp.TimeoutExpired as error:
        print(kind, name, label, "timed out", flush=True)
        if error.stdout:
            print(error.stdout.decode(errors="replace"), flush=True)
        return False
    print(kind, name, label, "exit", child.returncode, flush=True)
    print(child.stdout, end="", flush=True)
    return passed(child.returncode, child.stdout, [marker])


def check(kind, compiler, env, controls=()):
    short = "asan" if kind == "address" else "tsan"
    runtime = sp.check_output(["clang", f"-print-file-name=libclang_rt.{short}-x86_64.so"],
                              env=env, text=True).strip()
    if not Path(runtime).is_absolute() or not Path(runtime).is_file():
        raise ValueError(f"missing shared Clang {short} runtime")
    print(kind, runtime, flush=True)
    host = dict(env, LD_PRELOAD=runtime, ASAN_OPTIONS="halt_on_error=1",
                TSAN_OPTIONS="halt_on_error=1")
    ok = True
    for name in ("node", "bun"):
        ok &= probe(kind, name, "startup", ["-e", 'console.log("startup OK")'], "startup OK", host)
        for path, marker in controls:
            ok &= probe(kind, name, path, [path], marker, host)

    # Preserve the stock suite, including its timeouts, callers and exit status.
    args = [sys.executable, "-B", ROOT / "bench/sanitize.py", "--compiler", compiler,
            "--kind", kind]
    if kind == "address":
        args.append("--python-asan")
    output = []
    with sp.Popen(args, env=env, stdout=sp.PIPE, stderr=sp.STDOUT, text=True) as suite:
        for line in suite.stdout:
            print(line, end="", flush=True)
            output.append(line)
    print(kind, "suite exit", suite.returncode, flush=True)
    markers = [f"{kind} {name} ABI passed including traps" for name in ("Python", "Bun", "Node")]
    markers.extend(["Node OK", f"{kind} apps/onebrc.sd passed"])
    return passed(suite.returncode, "".join(output), markers) and ok


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("node_root", type=Path, help=f"directory extracted from {NODE}.tar.xz")
    parser.add_argument("--compiler", type=Path, default=ROOT / "target/release/deep")
    parser.add_argument("--kind", choices=("address", "thread"))
    parser.add_argument("--host-check", nargs=2, action="append", default=[],
                        metavar=("SCRIPT", "MARKER"), help="extra standalone JS check on both hosts")
    args = parser.parse_args()
    if sys.platform != "linux" or platform.machine() != "x86_64":
        parser.error("requires x86-64 Linux")
    if not __debug__ or not args.compiler.is_file() or not shutil.which("bun"):
        parser.error("requires Python assertions, a built compiler and Bun on PATH")
    controls = [(Path(path).resolve(), marker) for path, marker in args.host_check]
    for path, marker in controls:
        if not path.is_file() or not marker.strip():
            parser.error("--host-check needs a script and a nonempty output marker")
    for name, value in os.environ.items():
        if value and (name in ("LD_PRELOAD", "LSAN_OPTIONS", "NODE_OPTIONS", "BUN_OPTIONS")
                      or name.startswith(("BUN_JSC_", "JSC_"))):
            parser.error(f"unset {name} for the host checks")
    print("Bun", sp.check_output(["bun", "--revision"], text=True, timeout=45).strip(), flush=True)
    with tempfile.TemporaryDirectory() as tmp:
        env = node_environment(args.node_root.resolve(), Path(tmp).resolve())
        kinds = [args.kind] if args.kind else ["address", "thread"]
        results = {kind: check(kind, args.compiler.resolve(), env, controls) for kind in kinds}
    for kind, ok in results.items():
        print(kind, "startup, suite and", len(controls), "extra checks per host",
              "PASS" if ok else "FAIL")
    return int(not all(results.values()))


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, sp.SubprocessError) as error:
        sys.exit(str(error))
