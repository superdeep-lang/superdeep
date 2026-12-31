"""Supplement the Step 37 and Step 44 proof sets with the HTTPS batch."""
import argparse
import json
from pathlib import Path
import subprocess as sp

from check_step29 import ROOT, require


def check(compiler):
    source = "tests/step45.sd"
    counts = []
    for action in ("verify", "explain"):
        data = json.loads(sp.check_output([compiler, action, source, "--json"], cwd=ROOT))
        obligations = data["obligations"]
        counts.append(len(obligations))
        require(obligations and all(item["discharged"] for item in obligations), source)
        if action == "verify":
            require(data["ok"], source)
        else:
            require(data["bounds"]["checked"] == 0, source)
            print(source, counts[-1], "discharged", data["bounds"])
    require(counts[0] == counts[1], "verify / explain mismatch")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--compiler", type=Path, default=ROOT/"target/release/deep")
    check(parser.parse_args().compiler.resolve())
