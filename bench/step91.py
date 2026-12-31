"""Time local generated-tool exchanges with a deterministic controller.

This measures host-observed overhead with a warmed filesystem. It does
not measure model inference, task quality or other agent implementations.
"""

import argparse
import hashlib
import json
from pathlib import Path
import platform
import select
import statistics
import subprocess as sp
import tempfile
from time import perf_counter_ns as clock

from check_step29 import ROOT, require


def read(peer):
    if not select.select([peer.stdout], [], [], 10)[0]:
        peer.kill()
        raise TimeoutError("tool response deadline")
    return json.loads(peer.stdout.readline())


def line(peer, data):
    peer.stdin.write(json.dumps(data, separators=(",", ":")) + "\n")
    peer.stdin.flush()
    return read(peer)


def measure(tool, sessions):
    def peer(*args):
        return sp.Popen(
            [tool, *args], stdin=sp.PIPE, stdout=sp.PIPE, text=True, cwd=tool.parent
        )

    def finish(child):
        child.stdin.close()
        require(child.wait(timeout=5) == 0, "tool exit")
        require(not child.stdout.read(), "unexpected trailing output")

    times = {"mcp_round_trip": [], "agent_round_trip": [], "agent_session": []}
    with peer("mcp") as mcp:
        for i in range(16 * (sessions + 1)):
            n = i % 151 - 20
            meta = {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {},
            }
            wire = dict(
                jsonrpc="2.0",
                id=i,
                method="tools/call",
                params=dict(name="quota", arguments={"requested": n}, _meta=meta),
            )
            start = clock()
            reply = line(mcp, wire)
            elapsed = clock() - start
            require(
                reply["id"] == i
                and reply["result"]["structuredContent"]
                == {"value": min(100, max(0, n))},
                "MCP result",
            )
            if i >= 16:
                times["mcp_round_trip"].append(elapsed)
        finish(mcp)
    for i in range(sessions + 1):
        start = clock()
        with peer("agent", "--allow", "quota", "check requested quotas") as agent:
            hello = read(agent)
            require(
                hello["turns"] == [] and hello["tools"][0]["name"] == "quota", "session"
            )
            for j in range(16):
                n = (i * 16 + j) % 151 - 20
                action = dict(id=str(j), tool="quota", arguments={"requested": n})
                before = clock()
                reply = line(agent, action)
                elapsed = clock() - before
                require(
                    reply["id"] == str(j)
                    and reply["result"]["output"] == {"value": min(100, max(0, n))},
                    "agent result",
                )
                if i:
                    times["agent_round_trip"].append(elapsed)
            result = line(agent, {"final": "checked"})
            require(result == {"final": "checked", "turns": 17}, "agent final")
            finish(agent)
        if i:
            times["agent_session"].append(clock() - start)
    return times


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--compiler", type=Path, default=ROOT / "target/release/deep")
    parser.add_argument("--sessions", type=int, default=32)
    args = parser.parse_args()
    require(2 <= args.sessions <= 1024, "expected 2 to 1024 sessions")
    compiler = args.compiler.resolve()
    (ROOT / "build").mkdir(exist_ok=True)
    out = Path(tempfile.mkdtemp(prefix="agent91-local.", dir=ROOT / "build"))
    print(out, flush=True)
    identity = json.loads(sp.check_output([compiler, "describe", "--json"]))
    sp.run([compiler, "init", out, "--agent"], check=True)
    binary = out / "tool"
    build = json.loads(
        sp.check_output(
            [compiler, "build", out / "main.sd", "--release", "--json", "-o", binary]
        )
    )
    require(
        build["ok"]
        and build["sha256"] == hashlib.sha256(binary.read_bytes()).hexdigest(),
        "build",
    )
    samples = measure(binary, args.sessions)
    report = dict(
        platform=platform.platform(),
        machine=platform.machine(),
        identity=identity,
        build=build,
        samples_ns=samples,
        warmup="16 MCP calls and one 16-tool session",
        summary={},
    )
    for label, values in samples.items():
        summary = dict(
            n=len(values),
            median_ms=statistics.median(values) / 1e6,
            p95_ms=sorted(values)[(len(values) * 95 - 1) // 100] / 1e6,
        )
        print(label, summary)
        report["summary"][label] = summary
    with (out / "local.json").open("x") as file:
        json.dump(report, file, indent=2)
        file.write("\n")
