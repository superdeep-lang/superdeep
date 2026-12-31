"""Black-box test of an installed compiler and generated executable."""

import hashlib
import json
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile
import urllib.request

SD = Path(sys.argv[1]).resolve()
K = "io.modelcontextprotocol/"
VERSION = "2026-07-28"
ROOT = Path(__file__).resolve().parents[1]
CAPS = {
    "extensions": {K + k: {} for k in ["tasks", "skills", "events"]},
    "elicitation": {"form": {}},
}


def run(*cmd, stdin="", code=0, cwd=None, env=None):
    result = sp.run(
        cmd,
        cwd=cwd or work,
        input=stdin,
        timeout=120,
        env=env,
        capture_output=True,
        text=True,
    )
    assert result.returncode == code, (
        cmd,
        result.returncode,
        result.stdout[:600],
        result.stderr[:600],
    )
    return result.stdout


def request(method, params=None, task=False, caps=None, peer="mcp"):
    p = dict(params or {})
    if peer == "mcp":
        meta = {
            K + "protocolVersion": VERSION,
            K + "clientCapabilities": CAPS if caps is None else caps,
        }
        if task:
            meta["superdeep.dev/task"] = True
        p["_meta"] = meta
    return {"jsonrpc": "2.0", "id": "peer-1", "method": method, "params": p}


def wire(method, params=None, *, error=None, peer="mcp", **kw):
    # Each call launches a distinct process. All task tests cross restarts.
    msg = request(method, params, peer=peer, **kw)
    reply = json.loads(run(tool, peer, stdin=json.dumps(msg) + "\n"))
    assert reply["id"] == msg["id"] and reply["jsonrpc"] == "2.0", reply
    if error is not None:
        assert reply["error"]["code"] == error, reply
    else:
        assert "result" in reply, reply
        return reply["result"]


def call(n):
    return {"name": "quota", "arguments": {"requested": n}}


def a2a(method, params, **kw):
    return wire(method, params, peer="a2a", **kw)


def public_tools():
    assert "quota" in run(tool, "--help")
    assert "quota" in run(tool, "--completions", "zsh")
    assert "requested" in run(tool, "quota", "--reqeusted", "2", code=2)
    catalog = json.loads(run(tool, "schema"))
    assert catalog == wire("tools/list")["tools"]
    assert catalog[0]["description"].startswith("Clamp")
    assert catalog[0]["inputSchema"]["required"] == ["requested"]
    assert catalog[0]["outputSchema"]["properties"]["value"]["type"] == "integer"
    for n in [-(2**63), -1, 0, 50, 100, 101, 2**63 - 1]:
        args = call(n)
        expected = {"value": min(100, max(0, n))}
        assert (
            json.loads(run(tool, "quota", "--requested", str(n), "--json")) == expected
        )
        response = wire("tools/call", args)
        assert (
            response["structuredContent"]
            == json.loads(response["content"][0]["text"])
            == expected
        )
    for bad in [
        '{"requested":2,"requested":3}',
        '{"requested":2,"extra":4}',
        '{"requested":false}',
        '{"requested":9223372036854775808}',
        "[]",
        "{}",
    ]:
        assert not json.loads(run(tool, "quota", "--input", bad, code=2))["ok"]
    assert json.loads(run(tool, "greet", "--name", "Ada Ω", "--excited", "true")) == {
        "value": "Hello, Ada Ω!"
    }
    assert json.loads(run(tool, "reverse", "--item", '{"name":"A","done":false}')) == {
        "value": {"name": "A", "done": True}
    }
    assert wire(
        "tools/call",
        {"name": "reverse", "arguments": {"item": {"name": "", "done": True}}},
    )["isError"]
    wire("tools/call", call("99"), error=-32602)
    wire("tools/call", {"name": "private_helper"}, error=-32602)
    assert "private_helper" not in str(catalog)
    hello = [
        {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {"protocolVersion": "2025-11-25"},
        },
        {"jsonrpc": "2.0", "method": "notifications/initialized"},
        {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": call(3)},
    ]
    lines = run(
        tool, "mcp", stdin="".join(json.dumps(s) + "\n" for s in hello)
    ).splitlines()
    assert len(lines) == 2 and json.loads(lines[1])["result"]["structuredContent"] == {
        "value": 3
    }
    print("CLI, schemas, typed records, contracts, modern and legacy MCP passed")


def extensions():
    assert VERSION in wire("server/discover")["supportedVersions"]
    assert wire("prompts/list")["prompts"][0]["name"] == "inspect"
    assert wire("prompts/get", {"name": "inspect", "arguments": {"name": "quota"}})[
        "messages"
    ]
    params = {
        "ref": {"type": "ref/prompt", "name": "inspect"},
        "argument": {"name": "name", "value": "qu"},
    }
    assert wire("completion/complete", params)["completion"]["values"] == ["quota"]
    skill = wire("skills/list")["skills"][0]
    assert skill == wire("skills/get", {"uri": skill["uri"]})["skill"]
    raw = wire("resources/read", {"uri": skill["uri"]})["contents"][0]["text"].encode()
    assert (
        skill["resources"][0]["digest"] == "sha256:" + hashlib.sha256(raw).hexdigest()
    )
    uri = wire("tools/list")["tools"][0]["_meta"]["ui"]["resourceUri"]
    assert any(r["uri"] == uri for r in wire("resources/list")["resources"])
    view = wire("resources/read", {"uri": uri})["contents"][0]
    assert (
        view["mimeType"] == "text/html;profile=mcp-app"
        and "ui/initialize" in view["text"]
    )
    ask = {"name": "quota", "arguments": {}}
    wire("tools/call", ask, caps={}, error=-32602)
    elicited = wire("tools/call", ask)
    assert elicited["resultType"] == "input_required"
    assert elicited["inputRequests"]["fields"]["method"] == "elicitation/create"
    inputs = {"fields": {"action": "accept", "content": {"requested": 17}}}
    answer = dict(ask, requestState=elicited["requestState"], inputResponses=inputs)
    assert wire("tools/call", answer)["structuredContent"] == {"value": 17}
    wire("tools/call", dict(answer, requestState="wrong"), error=-32602)
    wire("tools/call", call(1), caps={}, task=True, error=-32602)
    t = wire("tools/call", ask, task=True)
    assert t["resultType"] == "task"
    ref = {"taskId": t["taskId"]}
    assert wire("tasks/get", ref)["status"] == "input_required"
    wire("tasks/update", dict(ref, inputResponses=inputs))
    done = wire("tasks/get", ref)
    assert done["status"] == "completed" and done["result"]["structuredContent"] == {
        "value": 17
    }
    assert wire("tasks/get", ref) == done
    wire("tasks/cancel", ref, error=-32602)
    cancelled = wire("tools/call", call(99), task=True)
    ref = {"taskId": cancelled["taskId"]}
    wire("tasks/cancel", ref)
    assert wire("tasks/get", ref)["status"] == "cancelled"
    assert wire("events/list")["events"][0]["delivery"] == ["poll"]
    now = wire("events/poll", dict(name="task.changed", cursor=None))
    assert now["events"] == [] and now["cursor"] and not now["truncated"]
    page = wire("events/poll", dict(name="task.changed", maxEvents=2))
    assert page["hasMore"] and len(page["events"]) == 2
    tail = wire("events/poll", dict(name="task.changed", cursor=page["cursor"]))
    rows = page["events"] + tail["events"]
    assert [e["data"]["status"] for e in rows] == [
        "input_required",
        "working",
        "completed",
        "working",
        "cancelled",
    ]
    assert not wire("events/poll", dict(name="task.changed", cursor=tail["cursor"]))[
        "events"
    ]
    print(
        "Apps resource, skills, prompts, completion, forms, tasks, cancellation and event cursors passed"
    )


def message(mid, data, **kw):
    return {
        "message": dict(messageId=mid, role="ROLE_USER", parts=[{"data": data}], **kw)
    }


def delegation():
    task = a2a("SendMessage", message("m1", call(142)))["task"]
    assert task["status"]["state"] == "TASK_STATE_COMPLETED"
    assert task["artifacts"][0]["parts"][0]["data"] == {"value": 100}
    assert a2a("SendMessage", message("m1", call(142)))["task"] == task
    a2a("SendMessage", message("m1", call(99)), error=-32004)
    assert a2a("GetTask", {"id": task["id"]}) == task
    a2a("CancelTask", {"id": task["id"]}, error=-32002)
    a2a("GetTask", {"id": "../bad"}, error=-32001)
    missing = {"name": "quota", "arguments": {}}
    pending = a2a("SendMessage", message("wait", missing))["task"]
    assert pending["status"]["state"] == "TASK_STATE_INPUT_REQUIRED"
    next_msg = message(
        "resume", call(11), taskId=pending["id"], contextId=pending["contextId"]
    )
    assert (
        a2a("SendMessage", next_msg)["task"]["status"]["state"]
        == "TASK_STATE_COMPLETED"
    )
    cancel = a2a("SendMessage", message("cancel", missing))["task"]
    assert (
        a2a("CancelTask", {"id": cancel["id"]})["status"]["state"]
        == "TASK_STATE_CANCELED"
    )
    page = a2a("ListTasks", {"pageSize": 2})
    assert page["totalSize"] == 3 and page["nextPageToken"]
    assert len(a2a("ListTasks", {"pageToken": page["nextPageToken"]})["tasks"]) == 1
    assert a2a("ListTasks", {"contextId": task["contextId"], "includeArtifacts": True})[
        "tasks"
    ] == [task]
    # Protobuf Struct uses double for integer-valued inputs.
    for value in (0.125, -0.001, "1.0", 9223372036854775808):
        a2a("SendMessage", message("invalid", call(value)), error=-32602)
    decimal = a2a("SendMessage", message("decimal", call(-3.0)))["task"]
    assert decimal["artifacts"][0]["parts"][0]["data"] == {"value": 0}
    hello = {"name": "greet", "arguments": {"name": "1.00", "excited": True}}
    literal = a2a("SendMessage", message("literal", hello))["task"]
    assert literal["artifacts"][0]["parts"][0]["data"] == {"value": "Hello, 1.00!"}
    print(
        "A2A persistence, duplicate delivery, conflict, continuation, cancellation and listing passed"
    )


def subscriptions():
    t = wire("tools/call", call(44), task=True)
    tid = t["taskId"]
    start = request("subscriptions/listen", {"notifications": {"taskIds": [tid]}})
    complete = dict(request("tasks/get", {"taskId": tid}), id="poll")
    cancel = {
        "jsonrpc": "2.0",
        "method": "notifications/cancelled",
        "params": {"requestId": "peer-1"},
    }
    progress = dict(request("tools/call", call(8)), id="eight")
    progress["params"]["_meta"]["progressToken"] = "p"
    results = [
        json.loads(s)
        for s in run(
            tool,
            "mcp",
            stdin="".join(
                json.dumps(v) + "\n" for v in [start, complete, cancel, progress]
            ),
        ).splitlines()
    ]
    ack, changed, finished, closed, update, done = results
    assert ack["method"] == "notifications/subscriptions/acknowledged"
    assert ack["params"]["notifications"]["taskIds"] == [tid]
    assert (
        changed["method"] == "notifications/tasks"
        and changed["params"]["status"] == "completed"
    )
    assert finished["id"] == "poll" and finished["result"]["status"] == "completed"
    assert (
        closed["id"] == "peer-1"
        and closed["result"]["_meta"][K + "subscriptionId"] == "peer-1"
    )
    assert (
        update["method"] == "notifications/progress"
        and update["params"]["progressToken"] == "p"
    )
    assert done["result"]["structuredContent"]["value"] == 8
    print("MCP task status subscription, explicit close and progress token passed")


def recovery():
    write = {"name": "interrupted", "arguments": {}}
    started = wire("tools/call", write, task=True)
    args = {"taskId": started["taskId"]}
    run(tool, "mcp", stdin=json.dumps(request("tasks/get", args)) + "\n", code=43)
    result = wire("tasks/get", args)
    assert result["status"] == "failed" and "unknown" in result["error"]["message"]
    assert (work / "effect").read_text() == "X"
    p = message("once", write)
    run(
        tool,
        "a2a",
        stdin=json.dumps(request("SendMessage", p, peer="a2a")) + "\n",
        code=43,
    )
    for _ in range(2):
        uncertain = a2a("SendMessage", p)["task"]
        assert uncertain["metadata"]["outcome"] == "unknown"
    assert (work / "effect").read_text() == "XX"
    print(
        "Crash after write left one effect per operation through MCP and A2A recovery"
    )


def loop():
    event = {"tool": "quota", "arguments": {"requested": 101}, "id": "first"}

    def turn(events, code=0):
        text = run(
            tool,
            "agent",
            "--allow",
            "quota",
            "Check quota",
            code=code,
            stdin="".join(json.dumps(e) + "\n" for e in events),
        )
        return [json.loads(s) for s in text.splitlines()]

    result = turn([event, {"final": "OK"}])
    assert result[1]["result"]["output"] == {"value": 100} and result[2]["turns"] == 2
    assert "denied" in turn([dict(event, tool="greet")], 1)[-1]["error"]
    assert "duplicate" in turn([event, event], 1)[-1]["error"]
    assert "incomplete" in turn([], 1)[-1]["error"]
    assert "cancelled" in turn([{"cancel": True}], 1)[-1]["error"]
    assert "ambiguous" in turn([dict(event, cancel=True)], 1)[-1]["error"]
    assert "ambiguous" in turn([{"cancel": True, "final": "ok"}], 1)[-1]["error"]
    print(
        "Agent session, policy, duplicate actions, cancelled and incomplete turns passed"
    )


def http():
    app = sp.Popen([tool, "serve"], cwd=work, stdout=sp.PIPE, text=True)
    try:
        base = app.stdout.readline().strip()
        assert base.startswith("http://127.0.0.1:")

        def get(path, data=None, headers=None):
            req = urllib.request.Request(
                base + path,
                data=None if data is None else json.dumps(data).encode(),
                headers=headers or {},
            )
            with urllib.request.urlopen(req, timeout=8) as res:
                return res.read()

        card = json.loads(get("/.well-known/agent-card.json"))
        assert card["supportedInterfaces"][0]["url"] == base + "/a2a"
        assert [s["id"] for s in card["skills"]] == [
            "quota",
            "greet",
            "interrupted",
            "reverse",
            "pause",
        ]
        assert b"ui/initialize" in get("/")
        m = request("tools/call", call(71))
        headers = {
            "Content-Type": "application/json",
            "MCP-Protocol-Version": VERSION,
            "Mcp-Method": "tools/call",
            "Mcp-Name": "quota",
            "Accept": "application/json, text/event-stream",
        }
        assert json.loads(get("/mcp", m, headers))["result"]["structuredContent"] == {
            "value": 71
        }
        headers["Origin"] = "http://other.invalid"
        try:
            get("/mcp", m, headers)
            raise AssertionError("unexpected cross-origin call")
        except urllib.error.HTTPError as error:
            assert error.code == 403
        a = request("SendMessage", message("http", call(65)), peer="a2a")
        result = json.loads(
            get("/a2a", a, {"Content-Type": "application/json", "A2A-Version": "1.0"})
        )
        assert result["result"]["task"]["artifacts"][0]["parts"][0]["data"] == {
            "value": 65
        }
        headers = {"Content-Type": "application/json", "A2A-Version": "1.0"}
        assert card["supportedInterfaces"][1]["protocolBinding"] == "HTTP+JSON"
        tid = result["result"]["task"]["id"]
        assert (
            json.loads(get("/a2a/tasks/" + tid, headers=headers))
            == result["result"]["task"]
        )
        waiting = json.loads(
            get(
                "/a2a/message:send",
                message("wait-http", {"name": "quota", "arguments": {}}),
                headers,
            )
        )["task"]
        assert waiting["status"]["state"] == "TASK_STATE_INPUT_REQUIRED"
        page = json.loads(
            get(
                "/a2a/tasks?status=TASK_STATE_INPUT_REQUIRED&pageSize=1",
                headers=headers,
            )
        )
        assert page["tasks"][0]["id"] == waiting["id"]
        path = "/a2a/tasks/" + waiting["id"]
        sub = urllib.request.Request(base + path + ":subscribe", headers=headers)
        with urllib.request.urlopen(sub, timeout=8) as stream:
            assert stream.headers.get_content_type() == "text/event-stream"
            assert (
                json.loads(stream.readline().removeprefix(b"data: "))["task"] == waiting
            )
            try:
                get(path + ":cancel", {"id": tid}, headers)
                raise AssertionError("accepted mismatched cancellation")
            except urllib.error.HTTPError as error:
                assert error.code == 400
            stopped = json.loads(get(path + ":cancel", {"id": waiting["id"]}, headers))
            assert stopped["status"]["state"] == "TASK_STATE_CANCELED"
            event = json.loads(stream.read().strip().removeprefix(b"data: "))
            assert event["statusUpdate"]["status"] == stopped["status"]
        for rpc in (True, False):
            msg = message("live-" + str(rpc), call(71.0))
            body = request("SendStreamingMessage", msg, peer="a2a") if rpc else msg
            route = "/a2a" if rpc else "/a2a/message:stream"

            def receive():
                rows = get(route, body, headers).decode().strip().split("\n\n")
                frames = [json.loads(row.removeprefix("data: ")) for row in rows]
                if rpc:
                    assert all(f["id"] == body["id"] for f in frames)
                    return [f["result"] for f in frames]
                return frames

            first, update, last = receive()
            assert first["task"]["status"]["state"] == "TASK_STATE_WORKING"
            assert update["artifactUpdate"]["artifact"]["parts"][0]["data"] == {
                "value": 71
            }
            assert last["statusUpdate"]["status"]["state"] == "TASK_STATE_COMPLETED"
            assert first["task"]["id"] == last["statusUpdate"]["taskId"]
            [replayed] = receive()
            assert replayed["task"]["status"] == last["statusUpdate"]["status"]
        msg = message("immediate", call(70))
        msg["configuration"] = {"returnImmediately": True}
        active = json.loads(get("/a2a/message:send", msg, headers))["task"]
        assert active["status"]["state"] == "TASK_STATE_WORKING"
        done = json.loads(get("/a2a/tasks/" + active["id"], headers=headers))
        assert done["status"]["state"] == "TASK_STATE_COMPLETED"
        assert "clients OK" in run(work / "clients", base)
        print("Loopback HTTP, Agent Card, host and both protocols passed")
    finally:
        app.terminate()
        app.wait(timeout=10)


def coding_agent():
    # This is a deterministic local model peer. It observes the actual
    # compiler response before supplying a second proposal.
    import threading
    from http.server import BaseHTTPRequestHandler, HTTPServer
    from shutil import copyfile

    folder = work / "coder"
    folder.mkdir()
    copyfile(ROOT / "examples/coding_agent/tools.sd", folder / "tools.sd")
    run(SD, "tools", cwd=folder)
    run(SD, "build", "main.sd", "-o", "coder", *sys.argv[2:], cwd=folder)
    env = dict(os.environ, SDEEP_COMPILER=str(SD))
    steps = []

    class Adapter(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *args):
            pass

        def do_POST(self):
            ctx = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            turns = ctx["turns"]
            steps.append(len(turns))
            if not turns:
                msg = {"id": "1", "tool": "inspect", "arguments": {}}
            elif len(turns) == 1:
                msg = {"id": "2", "tool": "propose", "arguments": {"body": "return n"}}
            else:
                reviewed = turns[-1]["observation"]["result"]["output"]["value"]
                if reviewed["passed"]:
                    msg = {"final": "proof received"}
                else:
                    msg = {
                        "id": "3",
                        "tool": "propose",
                        "arguments": {
                            "body": "if n < 0 { return 0 } if n > 100 { return 100 } return n"
                        },
                    }
            body = json.dumps(msg).encode()
            self.send_response(200)
            self.send_header("Connection", "close")
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    with HTTPServer(("127.0.0.1", 0), Adapter) as peer:
        thread = threading.Thread(target=peer.serve_forever, daemon=True)
        thread.start()
        try:
            url = f"http://127.0.0.1:{peer.server_port}/next"
            answer = json.loads(
                run(
                    folder / "coder",
                    "agent",
                    "--allow",
                    "inspect,propose",
                    "--model",
                    url,
                    "repair the cap",
                    cwd=folder,
                    env=env,
                )
            )
        finally:
            peer.shutdown()
            thread.join()
    assert steps == [0, 1, 2, 3] and answer["turns"] == 4
    rows = answer["transcript"]["turns"]
    bad, good = [row["observation"]["result"]["output"]["value"] for row in rows[1:]]
    assert (
        not bad["passed"] and good["passed"] and bad["candidate"] != good["candidate"]
    )
    assert not json.loads(bad["report"])["ok"]
    assert all(o["discharged"] for o in json.loads(good["report"])["obligations"])
    assert not list(folder.glob("proposal_*.sd"))
    print("Four-turn local coding loop with verified repair passed")


if not __debug__:
    raise RuntimeError("enable assertions")
with tempfile.TemporaryDirectory() as folder:
    work = Path(folder)
    os.environ["SDEEP_STATE_DIR"] = str(work / "jobs")
    tool = work / "tool"
    run(SD, "init", "--agent")
    assert "tools.sd" in run(SD, "guide", "tools")
    assert "tasks/get" in run(SD, "guide", "mcp")
    assert "events/stream" in run(SD, "guide", "gateway")
    assert "deep verify" in (work / "AGENTS.md").read_text()
    original = (work / "main.sd").read_text()
    run(SD, "init", "--agent", code=1)
    assert (work / "main.sd").read_text() == original
    run(SD, "tools", "--gateway", "--check")
    gateway = work / "gateway.py"
    generated = gateway.read_text()
    # Files from the previous CLI migrate only when their checksums match.
    main = work / "main.sd"
    assert original.startswith("// Generated by deep tools.")
    assert generated.startswith("# Generated by deep tools --gateway.")
    legacy_main = original.replace("by deep tools", "by sdeep tools", 1)
    legacy_gateway = generated.replace("by deep tools", "by sdeep tools", 1)
    main.write_text(legacy_main)
    gateway.write_text(legacy_gateway + "# local edit\n")
    run(SD, "tools", "--gateway", code=1)
    assert main.read_text() == legacy_main
    assert gateway.read_text() == legacy_gateway + "# local edit\n"
    gateway.write_text(legacy_gateway)
    run(SD, "tools", "--gateway", "--check", code=1)
    run(SD, "tools", "--gateway")
    assert main.read_text() == original and gateway.read_text() == generated
    run(SD, "tools", "--gateway", "--check")
    gateway.write_text("# local edit\n")
    run(SD, "tools", "--gateway", code=1)
    assert gateway.read_text() == "# local edit\n"
    gateway.write_text(generated)
    src = work / "tools.sd"
    starter = src.read_text()
    src.write_text(starter + "\npub fn bad(x:float) -> float { return x }\n")
    run(SD, "tools", code=1)
    assert (work / "main.sd").read_text() == original
    src.write_text(
        "import std.fs\nimport std.process\nimport std.time\n"
        + starter
        + """
pub struct Item { name: str, done: bool }
fn private_helper() {}
pub fn interrupted() -> int {
    let wrote = as_Ok(fs.append_sync("effect", "X"))
    process.exit(43)
    return wrote
}
pub fn reverse(item: Item) -> Result[Item, str] {
    if item.name == "" { return Result.Err("empty name") }
    return Result.Ok(Item(item.name, not item.done))
}
pub fn pause() -> bool {
    let mark = as_Ok(fs.append_sync("started", "X"))
    time.sleep_ms(1250)
    let finished = as_Ok(fs.append_sync("finished", "X"))
    return true
}
"""
    )
    run(SD, "tools", "--check", code=1)
    run(SD, "tools")
    run(SD, "tools", "--check")
    proof = json.loads(run(SD, "verify", "main.sd", "--min-proofs", "1", "--json"))
    assert proof["ok"] and all(o["discharged"] for o in proof["obligations"])
    run(SD, "build", "main.sd", "-o", tool, *sys.argv[2:])
    run(SD, "build", ROOT / "tests/step91.sd", "-o", work / "clients", *sys.argv[2:])
    public_tools()
    extensions()
    delegation()
    subscriptions()
    recovery()
    loop()
    http()
    coding_agent()
    run(SD, "build", ROOT / "tests/step92.sd", "-o", work / "clients92", *sys.argv[2:])
    assert "Step 92 passed" in run(
        sys.executable,
        "-B",
        ROOT / "tests/step92.py",
        gateway,
        tool,
        "--controls",
        "--client",
        work / "clients92",
    )
    (work / "main.sd").write_text("fn main() {}\n")
    run(SD, "tools", code=1)
    assert (work / "main.sd").read_text() == "fn main() {}\n"
    print("Step 91 passed")
