"""Exercise direct clients in the existing product and browser campaigns."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess as sp
import sys
import tempfile

DIRECT = {"orders": ("consumer", "reader", "workload", "retry", "confirm"),
          "browser": ("approve", "verify")}


def check(sd, out, browser, driver, services=False):
    out.mkdir(parents=True)
    # Keep the complete reference orchestration, including async services.
    # The launcher requires strict selection on exactly the listed client apps.
    paths = {f"examples/{folder}/{name}.sd" for folder, names in DIRECT.items()
             for name in names}
    if services:
        paths.update(("examples/orders/overlap.sd", "examples/orders/server.sd",
                      "examples/orders/reserve.sd", "examples/browser/server.sd"))
    with tempfile.TemporaryDirectory() as temp:
        work = Path(temp)
        log, launcher = work/"clients", work/"compiler"
        launcher.write_text(f"""#!{sys.executable}
import os, sys
from pathlib import Path
args = sys.argv[1:]
if len(args) > 1 and args[0] == "build":
    src = "/".join(Path(args[1]).parts[-3:])
    if src in {sorted(paths)!r}:
        args += ["--fast", "--strict-native", "--no-cache"]
        with open({str(log)!r}, "a") as f:
            print(src, file=f)
os.execv({str(sd)!r}, [{str(sd)!r}, *args])
""")
        launcher.chmod(0o700)
        for n in (26, 27, 36):
            args = [sys.executable, "-B", f"tests/step{n}.py", launcher]
            if n in (27, 36):
                args.extend(["--browser", browser, "--driver", driver, "--isolated-ci",
                             "--output", out/f"run{n}"])
                if n == 27:
                    args.append("--live")
            sp.run(args, check=True, timeout=420)
        assert set(log.read_text().splitlines()) == paths
        report = dict(compiler=hashlib.sha256(sd.read_bytes()).hexdigest(),
                      launcher=hashlib.sha256(launcher.read_bytes()).hexdigest(),
                      strict_native=sorted(paths), other_builds="unchanged")
        (out/"selection.json").write_text(json.dumps(report, indent=2)+"\n")
        print(len(paths), "strict native applications exercised by the complete product campaigns")


if __name__ == "__main__":
    if not __debug__:
        sys.exit("Assertions required")
    parser = argparse.ArgumentParser()
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--browser", required=True, type=Path)
    parser.add_argument("--driver", required=True, type=Path)
    parser.add_argument("--services", action="store_true")
    opts = parser.parse_args()
    check(opts.compiler.resolve(strict=True), opts.output.resolve(),
          opts.browser.resolve(strict=True), opts.driver.resolve(strict=True), opts.services)
