"""Recheck the Step 29 proof surface and the original receipt digests."""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile

import release

ROOT = Path(__file__).resolve().parents[1]
ROOTS = [
    "std/flate.sd", "examples/flate/codec.sd", "apps/sdeepdb/main.sd",
    "examples/wasm_demo/sim.sd", "std/bytes.sd", "apps/ssqlite/main.sd",
    "tests/step26.sd", "std/ui.sd", "std/visual.sd", "std/webdriver.sd",
    "std/adapter.sd", "std/process.sd", "tests/step27.sd", "tests/step27_timeout.sd",
    "examples/browser/approve.sd", "examples/browser/server.sd", "examples/browser/verify.sd",
    "std/model.sd", "std/mutation.sd", "std/reliability.sd", "tests/step28.sd",
    "examples/verification/stock.sd", "examples/verification/weak.sd", "apps/qa/campaign.sd",
    "std/set.sd", "tests/step29.sd",
]


def require(condition, label):
    if not condition:
        raise SystemExit(f"Step 29 mismatch in {label}")


def output(*args):
    return subprocess.check_output(args, cwd=ROOT)


def check(compiler, extra=()):
    require(len(set(ROOTS)) == 26, "root manifest")
    release.package()
    require(output(compiler, "--version").strip() == f"deep {release.VERSION}".encode(), "version")
    release.receipts()
    build = ROOT / "build"
    build.mkdir(exist_ok=True)
    total = proven = 0
    with tempfile.TemporaryDirectory(dir=build) as temp:
        for name in [*ROOTS, *extra]:
            data = json.loads(output(compiler, "verify", name, "--json"))
            obligations = data["obligations"]
            require(data["ok"] and obligations and all(o["discharged"] for o in obligations), name)
            entry = ROOT / name
            # Explain requires an executable. The importing program adds no checks.
            if "fn main(" not in entry.read_text():
                module = "std." + entry.stem if name.startswith("std/") else f'"../../{name}"'
                entry = Path(temp) / "main.sd"
                source = (ROOT / name).read_text()
                # Verify the entire on-demand extension, including bodies
                # that an otherwise empty importing program would omit.
                if name.startswith("std/") and "\n// @on-demand\n" in source:
                    entry.write_text(f'import "../../{name}"\nfn main() {{}}\n')
                else:
                    entry.write_text(f"import {module}\nfn main() {{}}\n")
            info = json.loads(output(compiler, "explain", entry, "--json"))
            require(len(info["obligations"]) == len(obligations)
                    and all(o["discharged"] for o in info["obligations"]), name)
            require(info["bounds"]["checked"] == 0, name)
            total += len(obligations)
            proven += info["bounds"]["proven"]
            print(name, len(obligations), info["bounds"])
    print(f"{len(ROOTS) + len(extra)} roots, {total} obligations discharged, {proven} proven indices, "
          "zero compiler bounds guards, 23 original receipts")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--compiler", type=Path, default=ROOT / "target/release/deep")
    check(parser.parse_args().compiler.resolve())
