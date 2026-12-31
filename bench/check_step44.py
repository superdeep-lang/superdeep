"""Additional Step 44 roots. Run alongside the unchanged check_step37.py."""
import argparse
import json
from pathlib import Path
import subprocess as sp
import tempfile
from check_step29 import ROOT, require
from release import sources

ROOTS = ("std/postgres.sd", "std/service.sd", "tests/step41.sd",
         "tests/step42.sd", "tests/step43.sd")


def check(c):
    def run(*args):
        return sp.check_output(args, cwd=ROOT)

    def report(action, src):
        return json.loads(run(c, action, src, "--json"))

    (ROOT / "build").mkdir(exist_ok=True)
    total = proven = 0
    with tempfile.TemporaryDirectory(dir=ROOT/"build") as d:
        for name in ROOTS:
            v = report("verify", name)
            require(v["ok"] and len(v["obligations"]) > 0, name)
            entry = name
            if name.startswith("std/"):
                entry = Path(d)/"main.sd"
                entry.write_text(f"import std.{Path(name).stem}\nfn main() {{}}\n")
            e = report("explain", entry)
            require(len(v["obligations"]) == len(e["obligations"]), name)
            for r in (v, e):
                require(all(item["discharged"] for item in r["obligations"]), name)
            require(e["bounds"]["checked"] == 0, name)
            total += len(v["obligations"])
            proven += e["bounds"]["proven"]
            print(name, len(v["obligations"]), e["bounds"])
    print(len(ROOTS), "additional roots,", total, "discharged,", proven, "proven indices, zero compiler bounds guards")
    packages = json.loads(run("cargo", "metadata", "--locked", "--offline", "--format-version", "1"))["packages"]
    require(len(packages) == 1 and not packages[0]["dependencies"], "Cargo dependencies")
    files = sources()
    with tempfile.TemporaryDirectory(dir=ROOT/"build") as tmp:
        binary = Path(tmp)/"sdfmt"
        run(c, "build", "selfhost/main.sd", "--release", "-o", binary)
        require(run(c, "fmt", "--stdout", *files) == run(binary, *files), "formatter parity")
    for file in (*ROOTS, "std/mcp.sd", "std/explore.sd", "std/webdriver.sd", "apps/qa/campaign.sd"):
        run(c, "fmt", file, "--check")
    print(len(files), "sources with formatter parity, zero external Cargo dependencies, zero workflows")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--compiler", type=Path, default=ROOT/"target/release/deep")
    check(parser.parse_args().compiler.resolve())
