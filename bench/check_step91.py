"""Exercise the clients and both generated projects in fresh directories."""

import argparse
import json
from pathlib import Path
import shutil
import subprocess as sp
import tempfile

from check_step29 import ROOT, require


def check(compiler):
    def run(*args):
        return sp.check_output([compiler, *args], cwd=ROOT)

    def audit(label, path):
        verified = json.loads(run("verify", path, "--json"))
        explained = json.loads(run("explain", path, "--json"))
        require(verified["ok"], label)
        for report in (verified, explained):
            obligations = report["obligations"]
            require(obligations and all(o["discharged"] for o in obligations), label)
        require(len(verified["obligations"]) == len(explained["obligations"]), label)
        require(explained["bounds"]["checked"] == 0, label)
        print(label, len(verified["obligations"]), "discharged", explained["bounds"])
        return verified["scope"]["project"]

    for module in ("toolkit", "mcpkit", "jobs", "agent", "agenthost", "a2a", "ollama"):
        run("fmt", f"std/{module}.sd", "--check")
    for source in (
        "tests/step91.sd",
        "tests/step92.sd",
        "tests/step93.sd",
        "examples/coding_agent/tools.sd",
        "examples/local_editor/tools.sd",
    ):
        run("fmt", source, "--check")
    audit("clients", "tests/step91.sd")
    audit("agent clients", "tests/step92.sd")
    audit("repair verifier", "tests/step93.sd")
    with tempfile.TemporaryDirectory() as d:
        for label in ("starter", "coding_agent", "local_editor"):
            project = Path(d) / label
            if label == "starter":
                run("init", project, "--agent")
            else:
                project.mkdir()
                shutil.copyfile(
                    ROOT / "examples" / label / "tools.sd", project / "tools.sd"
                )
                run("tools", project / "tools.sd")
            run("tools", project / "tools.sd", "--check")
            count = audit(label, project / "main.sd")
            if label == "starter":
                require(count >= 3, "expected the starter quota postconditions")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--compiler", type=Path, default=ROOT / "target/release/deep")
    check(parser.parse_args().compiler.resolve())
