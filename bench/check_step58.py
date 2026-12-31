"""Independent Linux link check for every application in the Step 52 cohort."""
import argparse
import csv
from hashlib import sha256
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess as sp
import tempfile


def check(compiler, root, dest):
    if (platform.system(), platform.machine()) != ("Linux", "x86_64") or not __debug__:
        raise SystemExit("Requires Linux x86-64 and enabled assertions")
    with (root/"bench/step52-backends.csv").open() as f:
        baseline = list(csv.DictReader(f))
    assert len(baseline) == len({r["source"] for r in baseline}) == 38
    assert sum(r["automatic backend"] == "llvm" for r in baseline) == 17
    current = json.loads(sp.check_output([compiler, "describe", "--json"]))
    records = []
    with tempfile.TemporaryDirectory() as folder:
        tools = Path(folder)
        # Force the system GNU linker and keep clang, opt, llc and lld off PATH.
        # This tests tool lookup, not isolation from absolute executable paths.
        for tool in ("gcc", "ld.bfd", "as"):
            target = Path(shutil.which(tool)).resolve(strict=True)
            (tools/("ld" if tool=="ld.bfd" else tool)).symlink_to(target)
        env = dict(os.environ, PATH=str(tools), TMPDIR=folder)
        for row in baseline:
            src = row["source"]
            exe = tools/"app"
            exe.unlink(missing_ok=True)
            result = sp.run([compiler, "build", src, "--fast", "--no-cache", "--strict-native",
                             "--json", "-o", exe], cwd=root, env=env, capture_output=True, timeout=150)
            assert result.returncode == 0, (src, result.stdout, result.stderr)
            reply = json.loads(result.stdout)
            assert reply["ok"] and reply["backend"] == "native" and reply["fallback"] is None
            assert reply["compiler_id"] == current["compiler_id"]
            binary = exe.read_bytes()
            assert binary[:6] == b"\x7fELF\x02\x01" and binary[18:20] == b"\x3e\x00"
            assert sha256(binary).hexdigest() == reply["sha256"]
            symbols = {x.split()[-1] for x in sp.check_output(
                ["nm", "--defined-only", exe], text=True).splitlines() if x.strip()}
            assert {"main", "sd_fn_main", "sd_init"} <= symbols, src
            records.append(dict(source=src, prior=row["automatic backend"], sha256=reply["sha256"],
                                size=len(binary), async_frames="sd_root" in symbols))
            print(src, "native", flush=True)
    with dest.open("x") as f:
        json.dump(dict(compiler=current, apps=records), f, indent=2)
        f.write("\n")
    print(len(records), "direct ELF applications, all with runtime and entry symbols")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    check(args.compiler.resolve(strict=True), Path.cwd(), args.output)
