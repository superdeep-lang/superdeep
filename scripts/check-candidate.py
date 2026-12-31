"""Run portable release gates at one clean Git revision. Preserve failed logs."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import platform
import re
import subprocess as sp
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "bench"))
import release

SD = ROOT/"target/release/deep"
PARTS = ("build", "debug", "release", "proofs", "sanitize")
ALPHA_ROOT = "c4a7d48cf3c1c873820f90e1eee7fd81d18e0d6e"


def git(*args):
    return sp.check_output(["git", "--no-replace-objects", *args], cwd=ROOT, text=True).strip()


def clean(head):
    if not re.fullmatch(r"[0-9a-f]{40}", head):
        raise SystemExit("Supply the independently reviewed full candidate SHA")
    if git("rev-parse", "HEAD") != head or git("status", "--porcelain", "--untracked-files=normal"):
        raise SystemExit("Expected a clean checkout of "+head)

    # Review commits must retain the original import as their only root.
    if git("rev-parse", "--is-shallow-repository") != "false":
        raise SystemExit("The alpha history check requires a full clone")
    if git("rev-list", "--max-parents=0", head) != ALPHA_ROOT or git("rev-list", "--merges", head):
        raise SystemExit("Expected a linear history from the reviewed alpha import")
    tags = git("tag", "--list").splitlines()
    if tags and (tags != [release.TAG] or git("cat-file", "-t", "refs/tags/"+release.TAG) != "tag"
                 or git("rev-parse", "refs/tags/"+release.TAG+"^{}") != head):
        raise SystemExit("Unexpected tag or release target")
    if git("ls-files", ".github"):
        raise SystemExit("Unexpected workflow or repository configuration")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("revision", help="expected full commit ID")
    parser.add_argument("out", type=Path, help="new output directory under build/ or outside the checkout")
    parser.add_argument("--part", choices=PARTS)
    a = parser.parse_args()
    clean(a.revision)
    release.package()
    release.sources()
    release.receipts()
    if not __debug__ or os.environ.get("PYTHONOPTIMIZE"):
        parser.error("enable Python assertions")
    if any(k in os.environ for k in ("SDEEP_TLS_TRACE", "SDEEP_AWS_LC_LIB", "SDEEP_OPENSSL_LIB",
                                     "SDEEP_OPENSSL_CRYPTO_LIB", "OPENSSL_CONF")):
        parser.error("use the default TLS environment")
    out = a.out.resolve()
    out.mkdir(mode=0o700, parents=True, exist_ok=False)
    os.environ.setdefault("RUST_TEST_THREADS", "2")
    report = dict(revision=a.revision, platform=platform.platform(), machine=platform.machine(),
                  part=a.part or "portable", passed=False, checks={})

    def write():
        (out/"report.json").write_text(json.dumps(report, indent=2)+"\n")

    def run(name, *args):
        log = out/(name+".log")
        print("Running", name, flush=True)
        with log.open("xb") as f:
            result = sp.run(args, cwd=ROOT, stdout=f, stderr=sp.STDOUT)
        raw = log.read_bytes()
        report["checks"][name] = dict(code=result.returncode, sha256=sha256(raw).hexdigest())
        write()
        if result.returncode:
            raise SystemExit(f"{name} failed. See {log}")
        return raw.decode(errors="replace")

    write()
    parts = (a.part,) if a.part else PARTS
    if "build" in parts:
        run("rustc", "rustc", "-Vv")
        run("clang", "clang", "--version")
        run("fmt", "cargo", "fmt", "--check")
        run("runtimefmt", "rustfmt", "--edition", "2021", "--check", "src/native/runtime.rs")
        run("check", "cargo", "check", "--offline", "--locked")
        run("build", "cargo", "build", "--release", "--locked", "--offline")
        run("regressions", sys.executable, "-B", "tests/release.py")
        run("install", "sh", "tests/install39.sh")
    for name in ("deep", "superdeep"):
        exe = SD.with_name(name)
        if run(name, exe, "--version").strip() != "deep " + release.VERSION:
            raise SystemExit(f"{name} version mismatch")
        info = json.loads(run(name+"-describe", exe, "describe", "--json"))
        if info["version"] != release.VERSION:
            raise SystemExit(f"{name} report version mismatch")
        if info["revision"] != a.revision or info["compiler_id"] != report.setdefault("compiler_id", info["compiler_id"]):
            raise SystemExit(f"{name} revision or compiler identity mismatch")
    for name in ("debug", "release"):
        if name in parts:
            args = ["--release"] if name == "release" else []
            result = run(name, "cargo", "test", "--offline", "--locked", *args)
            count = sum(map(int, re.findall(r"test result: ok\. (\d+) passed; 0 failed", result)))
            report[name+"_tests"] = count
            if count < 193:
                raise SystemExit(f"Review the {name} test inventory ({count})")
    if "proofs" in parts:
        for n in (37, 44, 52, 91):
            run(f"proofs{n}", sys.executable, "-B", f"bench/check_step{n}.py")
    if "sanitize" in parts:
        run("sanitize", sys.executable, "-B", "bench/sanitize.py", "--python-asan")
    clean(a.revision)
    report["passed"] = True
    write()
    print("Passed", report["part"], a.revision, out)


if __name__ == "__main__":
    main()
