"""Step 92 black-box checks. No public peers, account or model required."""

import argparse
import base64
from contextlib import contextmanager
import hmac
import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import ssl
import subprocess as sp
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
from urllib.parse import parse_qs

K = "io.modelcontextprotocol/"
V = "2026-07-28"
CAPS = {
    "extensions": {K + n: {} for n in ("tasks", "events", "skills")},
    "elicitation": {"url": {}, "form": {}},
}
CLIENT = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def wait(check):
    for _ in range(200):
        result = check()
        if result:
            return result
        time.sleep(0.03)
    raise AssertionError("no result before deadline")


class Client:
    def __init__(self, url, auth=None):
        self.url = url
        self.auth = auth

    def request(self, path, body=None, headers=None, method=None):
        data = (
            body
            if isinstance(body, bytes)
            else None
            if body is None
            else json.dumps(body).encode()
        )
        h = {
            "A2A-Version": "1.0",
            "Content-Type": "application/json",
            **(headers or {}),
        }
        if self.auth:
            h["Authorization"] = "Bearer " + self.auth
        return CLIENT.open(
            urllib.request.Request(
                self.url + path, data=data, headers=h, method=method
            ),
            timeout=8,
        )

    def rest(self, path, body=None, method=None):
        with self.request(path, body, method=method) as res:
            return json.loads(res.read() or b"{}")

    def call(
        self,
        m,
        p=None,
        *,
        error=None,
        stream=False,
        defer=False,
        a2a=False,
        caps=CAPS,
        progress=None,
    ):
        params = dict(p or {})
        headers = {}
        if not a2a:
            meta = {K + "protocolVersion": V, K + "clientCapabilities": caps}
            if progress is not None:
                meta["progressToken"] = progress
            if defer:
                meta["superdeep.dev/task"] = True
            params["_meta"] = meta
            headers = {
                "Mcp-Method": m,
                "MCP-Protocol-Version": V,
                "Accept": "application/json, text/event-stream",
            }
            if "name" in params or "uri" in params:
                headers["Mcp-Name"] = params.get("name", params.get("uri"))
        response = self.request(
            "/a2a" if a2a else "/mcp",
            dict(jsonrpc="2.0", id=17, method=m, params=params),
            headers,
        )
        if stream:
            return response
        with response:
            answer = json.load(response)
        assert answer["id"] == 17 and answer["jsonrpc"] == "2.0", answer
        if error is not None:
            assert answer["error"]["code"] == error, answer
            return
        assert "result" in answer, answer
        return answer["result"]

    def agent(self, *a, **kw):
        return self.call(*a, a2a=True, **kw)


def frame(stream):
    while True:
        data = stream.readline()
        assert data
        if data.startswith(b"data: "):
            return json.loads(data[6:])


def bad_http(code, fn):
    try:
        fn()
    except urllib.error.HTTPError as err:
        assert err.code == code, (err.code, err.read())
        err.close()
    else:
        raise AssertionError("expected HTTP rejection")


@contextmanager
def service(work, *extra):
    cmd = [
        sys.executable,
        "-B",
        str(gateway),
        "--tool",
        str(binary),
        "--page",
        "1",
        *extra,
    ]
    proc = sp.Popen(cmd, cwd=work, stdout=sp.PIPE, stderr=sp.PIPE, text=True)
    try:
        url = proc.stdout.readline().strip()
        if not url:
            raise RuntimeError(proc.stderr.read()[:1000])
        assert url.startswith("http://127.0.0.1:")
        client = Client(url)
        if "--review" in extra:
            client.code = proc.stderr.readline().strip().split()[-1]
        yield client
    finally:
        proc.terminate()
        proc.wait(timeout=8)


def quota(n=110):
    return {"name": "quota", "arguments": {"requested": n}}


def message(mid, args=None):
    return {
        "message": {
            "messageId": mid,
            "role": "ROLE_USER",
            "parts": [{"data": args or quota()}],
        }
    }


def result(c, task):
    def done():
        t = c.call("tasks/get", {"taskId": task})
        return t if t["status"] != "working" else None

    return wait(done)


def mcp(c):
    before = c.call("events/poll", dict(name="task.changed", cursor=None))
    assert before["cursor"] and not before["events"]
    with c.call("tools/call", quota(), stream=True, progress=0) as live:
        for n in (0, 1):
            notice = frame(live)
            assert notice["method"] == "notifications/progress" and notice[
                "params"
            ] == dict(progressToken=0, progress=n, total=1)
        assert frame(live)["result"]["structuredContent"]["value"] == 100
    params = dict(name="review-workspace", arguments=dict(name="quota"))
    c.call("prompts/get", params, error=-32602)
    capabilities = dict(CAPS, roots={}, sampling={})
    need = c.call("prompts/get", params, caps=capabilities)
    assert need["inputRequests"]["workspace"]["method"] == "roots/list"
    assert need["inputRequests"]["analysis"]["method"] == "sampling/createMessage"
    params.update(
        requestState=need["requestState"],
        inputResponses={
            "workspace": {"roots": [{"uri": "file:///fixture"}]},
            "analysis": dict(
                role="assistant",
                model="local",
                content=dict(type="text", text="Test the cap"),
            ),
        },
    )
    outcome = c.call("prompts/get", params, caps=capabilities)
    assert (
        "file:///fixture" not in str(outcome)
        and outcome["messages"][-1]["content"]["text"] == "Test the cap"
    )
    c.call(
        "prompts/get",
        dict(params, arguments=dict(name="greet")),
        error=-32602,
        caps=capabilities,
    )
    first = c.call("tools/list")
    second = c.call("tools/list", {"cursor": first["nextCursor"]})
    assert len(first["tools"]) == 1 and second["tools"][0]["name"] == "greet"
    c.call("resources/list", {"cursor": first["nextCursor"]}, error=-32602)
    c.call("events/poll", {"name": "task.changed"}, caps={}, error=-32602)
    c.call("events/subscribe", {"name": "task.changed"}, error=-32024)
    assert "push" in c.call("events/list")["events"][0]["delivery"]
    events = {"name": "task.changed", "heartbeatMs": 100}
    with c.call("events/stream", events, stream=True) as live:
        assert frame(live)["method"] == "notifications/events/active"
        assert frame(live)["method"] == "notifications/events/heartbeat"
        t = c.call("tools/call", quota(), defer=True)
        assert t["status"] == "working"
        key = t["taskId"]
        row = frame(live)["params"]
        assert row["data"] == {"taskId": key, "status": "working"}
        finished = frame(live)["params"]
        assert finished["data"]["status"] == "completed"
    # No tasks/get has been sent yet. A background worker did the work.
    assert result(c, key)["result"]["structuredContent"] == {"value": 100}
    replay = c.call("events/poll", dict(name="task.changed", cursor=before["cursor"]))
    assert len(replay["events"]) == 2 and not replay["truncated"]
    assert not c.call("events/poll", dict(name="task.changed", cursor=None))["events"]
    page = c.call("events/poll", {"name": "task.changed", "cursor": row["cursor"]})
    assert page["events"][0]["cursor"] == finished["cursor"]
    assert c.call("events/poll", {"name": "task.changed", "cursor": "unknown"})[
        "truncated"
    ]
    missing = c.call("tools/call", {"name": "quota"}, defer=True)
    args = {"taskId": missing["taskId"]}
    assert (
        c.call("tasks/get", args)["inputRequests"]["fields"]["params"]["mode"] == "form"
    )
    watch = {
        "notifications": {
            "taskIds": [args["taskId"]],
            "resourceSubscriptions": ["superdeep://tasks"],
        }
    }
    with c.call("subscriptions/listen", watch, stream=True) as stream:
        assert frame(stream)["method"] == "notifications/subscriptions/acknowledged"
        assert frame(stream)["params"]["status"] == "input_required"
        c.call(
            "tasks/update",
            dict(
                args,
                inputResponses={
                    "fields": {"action": "accept", "content": {"requested": 22}}
                },
            ),
        )
        assert frame(stream)["method"] in {
            "notifications/tasks",
            "notifications/resources/updated",
        }
    assert result(c, args["taskId"])["result"]["structuredContent"]["value"] == 22
    print(
        "MCP cursors, event stream, heartbeat, background jobs, forms and subscriptions passed"
    )


def approve(c, path):
    url = path.removeprefix(c.url)
    with c.request(url) as res:
        assert b"quota" in res.read()

    def post(code):
        with c.request(
            url,
            ("code=" + code).encode(),
            {"Origin": c.url, "Content-Type": "application/x-www-form-urlencoded"},
        ) as res:
            return res.read()

    bad_http(403, lambda: post("incorrect"))
    assert b"Approved" in post(c.code)


def reviews(c):
    req = c.call("tools/call", quota())
    r = req["inputRequests"]["review"]["params"]
    assert r["mode"] == "url"
    params = dict(
        quota(),
        requestState=req["requestState"],
        inputResponses={"review": {"action": "accept"}},
    )
    c.call("tools/call", params, error=-32024)
    approve(c, r["url"])
    assert c.call("tools/call", params)["structuredContent"]["value"] == 100
    c.call("tools/call", params, error=-32602)
    form = c.call("tools/call", {"name": "quota"})
    second = c.call(
        "tools/call",
        dict(
            name="quota",
            requestState=form["requestState"],
            inputResponses={
                "fields": {"action": "accept", "content": {"requested": 46}}
            },
        ),
    )
    approve(c, second["inputRequests"]["review"]["params"]["url"])
    retry = dict(
        name="quota",
        requestState=second["requestState"],
        inputResponses=params["inputResponses"],
    )
    c.call("tools/call", dict(retry, arguments={"requested": 47}), error=-32602)
    assert c.call("tools/call", retry)["structuredContent"]["value"] == 46
    t = c.call("tools/call", quota(75), defer=True)
    ref = {"taskId": t["taskId"]}
    approve(c, c.call("tasks/get", ref)["inputRequests"]["review"]["params"]["url"])
    c.call("tasks/update", dict(ref, inputResponses=params["inputResponses"]))
    assert result(c, t["taskId"])["status"] == "completed"
    a = c.agent("SendMessage", message("requires-review"))["task"]
    assert a["status"]["state"] == "TASK_STATE_AUTH_REQUIRED"
    approve(c, a["metadata"]["reviewUrl"])
    wait(
        lambda: c.agent("GetTask", {"id": a["id"]})["status"]["state"]
        == "TASK_STATE_COMPLETED"
    )
    print(
        "URL review, no self-approval, no replay, deferred review and A2A authorization passed"
    )


def a2a(c):
    card = c.agent("GetExtendedAgentCard", {})
    assert card["skills"][0]["examples"]
    assert c.rest("/a2a/extendedAgentCard") == card
    q = message("m1", dict(name="greet", arguments={"excited": True}))
    task = c.agent("SendMessage", dict(q, tenant="alpha"))["task"]
    tid = task["id"]
    assert task["status"]["state"] == "TASK_STATE_INPUT_REQUIRED"
    c.agent("GetTask", dict(id=tid, tenant="beta"), error=-32001)
    q2 = message("m2", dict(name="greet", arguments={"name": "Jo"}))
    q2["message"]["taskId"] = tid
    done = c.rest("/a2a/alpha/message:send", q2)["task"]
    assert done["artifacts"][0]["parts"][0]["data"]["value"] == "Hello, Jo!"
    assert len(done["history"]) == 2
    assert len(c.rest("/a2a/alpha/tasks/" + tid + "?historyLength=1")["history"]) == 1
    assert (
        c.agent(
            "ListTasks",
            dict(tenant="alpha", statusTimestampAfter="2099-01-01T00:00:00Z"),
        )["tasks"]
        == []
    )
    assert c.agent("SendMessage", dict(q, tenant="alpha"))["task"]["id"] == tid
    for i, part in enumerate(
        [
            {"text": json.dumps(quota())},
            {
                "raw": base64.b64encode(json.dumps(quota()).encode()).decode(),
                "mediaType": "application/json",
            },
        ]
    ):
        req = message("media-" + str(i))
        req["message"]["parts"] = [part]
        assert (
            c.agent("SendMessage", req)["task"]["status"]["state"]
            == "TASK_STATE_COMPLETED"
        )
    req = message("url")
    req["message"].update(
        metadata={"tool": "greet"},
        parts=[
            {"url": "https://unused.invalid/", "metadata": {"field": "name"}},
            {"data": False, "metadata": {"field": "excited"}},
        ],
    )
    assert (
        "unused.invalid"
        in c.agent("SendMessage", req)["task"]["artifacts"][0]["parts"][0]["data"][
            "value"
        ]
    )
    print(
        "A2A extended card, tenant boundaries, history, filters, continuation and multipart inputs passed"
    )


def grpc_tests(c):
    import grpc
    from google.protobuf.json_format import ParseDict, MessageToDict
    from a2a.types import a2a_pb2 as pb, a2a_pb2_grpc as binding

    card = c.rest("/.well-known/agent-card.json")
    addr = card["supportedInterfaces"][-1]["url"]
    assert addr.startswith("127.0.0.1:")
    with grpc.insecure_channel(addr) as channel:
        s = binding.A2AServiceStub(channel)
        result = s.SendMessage(
            ParseDict(message("grpc"), pb.SendMessageRequest()), timeout=6
        )
        key = result.task.id
        assert (
            c.agent("GetTask", {"id": key})["artifacts"][0]["parts"][0]["data"]["value"]
            == 100
        )
        assert s.GetTask(pb.GetTaskRequest(id=key), timeout=5).id == key
        stream = list(
            s.SendStreamingMessage(
                ParseDict(message("stream"), pb.SendMessageRequest()), timeout=8
            )
        )
        assert [next(iter(MessageToDict(x))) for x in stream] == [
            "task",
            "artifactUpdate",
            "statusUpdate",
        ]
        assert s.ListTasks(pb.ListTasksRequest(), timeout=5).total_size >= 2
        assert s.GetExtendedAgentCard(
            pb.GetExtendedAgentCardRequest(), timeout=5
        ).skills
        waiting = s.SendMessage(
            ParseDict(
                message("cancel-stream", {"name": "quota", "arguments": {}}),
                pb.SendMessageRequest(),
            ),
            timeout=5,
        ).task.id
        feed = s.SubscribeToTask(pb.SubscribeToTaskRequest(id=waiting), timeout=5)
        assert next(feed).task.id == waiting
        cancelled = s.CancelTask(pb.CancelTaskRequest(id=waiting), timeout=5)
        assert MessageToDict(cancelled)["status"]["state"] == "TASK_STATE_CANCELED"
        assert next(feed).status_update.status == cancelled.status
        assert not list(feed)
        print("A2A gRPC official stub and HTTP state agreement passed")


def grpc_push(client, dest):
    import grpc
    from a2a.types import a2a_pb2 as pb, a2a_pb2_grpc as binding
    from google.protobuf.json_format import ParseDict

    card = client.rest("/.well-known/agent-card.json")
    md = (("authorization", "Bearer a2a"),)
    with grpc.insecure_channel(card["supportedInterfaces"][-1]["url"]) as channel:
        s = binding.A2AServiceStub(channel)
        config = s.CreateTaskPushNotificationConfig(
            ParseDict(dest, pb.TaskPushNotificationConfig()), metadata=md, timeout=5
        )
        assert (
            config.id
            and config.url == dest["url"]
            and not config.HasField("authentication")
        )
        ref = dict(task_id=config.task_id, id=config.id)
        assert (
            s.GetTaskPushNotificationConfig(
                pb.GetTaskPushNotificationConfigRequest(**ref), metadata=md, timeout=5
            )
            == config
        )
        query = pb.ListTaskPushNotificationConfigsRequest(task_id=config.task_id)
        assert list(
            s.ListTaskPushNotificationConfigs(query, metadata=md, timeout=5).configs
        ) == [config]
        s.DeleteTaskPushNotificationConfig(
            pb.DeleteTaskPushNotificationConfigRequest(**ref), metadata=md, timeout=5
        )
        assert not s.ListTaskPushNotificationConfigs(
            query, metadata=md, timeout=5
        ).configs
    print("Authenticated gRPC push configuration lifecycle passed")


def protected(work, grpc_enabled):
    """One local TLS peer with independent token and callback checks."""
    root = Path(work)
    cert = root / "local.crt"
    key = root / "local.key"
    cfg = root / "local.cnf"
    cfg.write_text(
        "[req]\nprompt=no\ndistinguished_name=dn\nx509_extensions=ext\n[dn]\nCN=local\n[ext]\nsubjectAltName=IP:127.0.0.1\nbasicConstraints=CA:TRUE\n"
    )
    sp.run(
        [
            "openssl",
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-config",
            cfg,
            "-nodes",
            "-days",
            "1",
            "-keyout",
            key,
            "-out",
            cert,
        ],
        capture_output=True,
        check=True,
    )
    events = []
    attempts = []
    push = []
    secret = bytes(range(32))

    class Receiver(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            raw = self.rfile.read(int(self.headers["Content-Length"]))
            body = {}
            if self.path == "/introspect":
                value = parse_qs(raw.decode())["token"][0]
                body = dict(
                    active=value != "inactive",
                    sub="operator",
                    iss=issuer,
                    scope="" if value == "limited" else "tools",
                    exp=time.time() + (-5 if value == "expired" else 300),
                    aud=client.url
                    + (
                        "/mcp"
                        if value in {"limited", "inactive", "expired"}
                        else "/" + value
                    ),
                )
            elif self.path == "/hook":
                msgid = self.headers["webhook-id"]
                ts = self.headers["webhook-timestamp"]
                sig = hmac.digest(
                    secret, (msgid + "." + ts + ".").encode() + raw, "sha256"
                )
                assert (
                    self.headers["webhook-signature"]
                    == "v1," + base64.b64encode(sig).decode()
                )
                assert self.headers["X-MCP-Subscription-Id"]
                event = json.loads(raw)
                if event.get("type") == "verification":
                    body = {"challenge": event["challenge"]}
                else:
                    attempts.append(msgid)
                    if len(attempts) == 1:
                        self.send_response(503)
                        self.end_headers()
                        return
                    events.append(event)
            elif self.path == "/push":
                assert self.headers["Authorization"] == "Bearer local-example"
                push.append(json.loads(raw)["task"])
            elif self.path != "/silent":
                raise AssertionError(self.path)
            self.send_response(200)
            self.end_headers()
            self.wfile.write(json.dumps(body).encode())

    with ThreadingHTTPServer(("127.0.0.1", 0), Receiver) as server:
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ctx.load_cert_chain(cert, key)
        server.socket = ctx.wrap_socket(server.socket, server_side=True)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        base = "https://127.0.0.1:" + str(server.server_port)
        issuer = base + "/issuer"
        try:
            with service(
                work,
                "--ca",
                str(cert),
                "--issuer",
                issuer,
                "--introspect",
                base + "/introspect",
                "--callback",
                base + "/hook",
                "--callback",
                base + "/silent",
                "--callback",
                base + "/push",
                *(["--grpc-port", "0"] if grpc_enabled else []),
            ) as client:
                assert client.rest("/.well-known/oauth-protected-resource/mcp")[
                    "authorization_servers"
                ] == [issuer]
                bad_http(401, lambda: client.call("tools/list"))
                for token in ["expired", "inactive", "a2a"]:
                    client.auth = token
                    bad_http(401, lambda: client.call("tools/list"))
                client.auth = "limited"
                bad_http(403, lambda: client.call("tools/list"))
                client.auth = "mcp"
                assert client.call("tools/list")["tools"]
                params = dict(
                    name="task.changed",
                    delivery={
                        "mode": "webhook",
                        "url": base + "/hook",
                        "secret": "whsec_" + base64.b64encode(secret).decode(),
                    },
                    ttlMs=60000,
                )
                for path, code in [("/unknown", -32024), ("/silent", -32027)]:
                    client.call(
                        "events/subscribe",
                        dict(
                            params, delivery=dict(params["delivery"], url=base + path)
                        ),
                        error=code,
                    )
                a = client.call("events/subscribe", params)
                b = client.call("events/subscribe", params)
                assert a["id"] == b["id"] and b["deliveryStatus"]["active"]
                t = client.call("tools/call", quota(), defer=True)
                wait(
                    lambda: any(
                        x["data"] == {"taskId": t["taskId"], "status": "completed"}
                        for x in events
                    )
                )
                assert len(attempts) == 3 and attempts[0] == attempts[1] != attempts[2]
                assert [x["data"]["status"] for x in events] == ["working", "completed"]
                client.call(
                    "events/unsubscribe",
                    dict(name="task.changed", delivery={"url": base + "/hook"}),
                )
                client.auth = "a2a"
                data = message("push", {"name": "quota", "arguments": {}})
                tid = client.agent("SendMessage", data)["task"]["id"]
                dest = dict(
                    taskId=tid,
                    url=base + "/push",
                    authentication=dict(scheme="Bearer", credentials="local-example"),
                )
                if grpc_enabled:
                    grpc_push(client, dest)
                result = client.agent("CreateTaskPushNotificationConfig", dest)
                path = "/a2a/tasks/" + tid + "/pushNotificationConfigs"
                assert "authentication" not in result and client.rest(path)[
                    "configs"
                ] == [result]
                address = path + "/" + result["id"]
                assert client.rest(address) == result
                client.agent("CancelTask", {"id": tid})
                wait(
                    lambda: any(
                        r["id"] == tid and r["status"]["state"] == "TASK_STATE_CANCELED"
                        for r in push
                    )
                )
                client.rest(address, method="DELETE")
                assert client.rest(path)["configs"] == []
                print(
                    "Local TLS introspection, audience, signed webhook challenge, refresh, delivery and A2A push CRUD passed"
                )
        finally:
            server.shutdown()


def controls(work):
    root = Path(work)
    with service(work, "--workers", "1") as c:
        t = c.call("tools/call", {"name": "pause"}, defer=True)
        wait(lambda: (root / "started").exists())
        c.call("tasks/cancel", {"taskId": t["taskId"]})
        assert result(c, t["taskId"])["status"] == "cancelled"
        time.sleep(1.4)
        assert not (root / "finished").exists()
        crashed = c.call("tools/call", {"name": "interrupted"}, defer=True)
        assert result(c, crashed["taskId"])["status"] == "failed"
        job = c.call("tools/call", {"name": "pause"}, defer=True)
        wait(lambda: (root / "started").read_text() == "XX")
    with service(work) as c:
        row = result(c, job["taskId"])
        assert row["status"] == "failed" and "unknown" in row["error"]["message"]
        assert result(c, crashed["taskId"])["status"] == "failed"
        assert (root / "effect").read_text() == "X" and (
            root / "started"
        ).read_text() == "XX"
        assert result(c, t["taskId"])["status"] == "cancelled"
    print(
        "Active cancellation, crashed tool, service restart and no automatic replay passed"
    )


def main():
    global gateway, binary
    parser = argparse.ArgumentParser()
    parser.add_argument("gateway", type=Path)
    parser.add_argument("tool", type=Path)
    parser.add_argument("--grpc", action="store_true")
    parser.add_argument("--controls", action="store_true")
    parser.add_argument("--client", type=Path)
    args = parser.parse_args()
    gateway = args.gateway.resolve()
    binary = args.tool.resolve()
    with tempfile.TemporaryDirectory() as work:
        with service(work) as c:
            mcp(c)
            a2a(c)
            if args.client:
                assert b"Step 92 native clients passed" in sp.check_output(
                    [args.client.resolve(), c.url], timeout=20
                )
        with service(work, "--review", "quota") as c:
            reviews(c)
        if args.grpc:
            with service(work, "--grpc-port", "0") as c:
                grpc_tests(c)
    with tempfile.TemporaryDirectory() as work:
        protected(work, args.grpc)
    if args.controls:
        with tempfile.TemporaryDirectory() as work:
            controls(work)
    print("Step 92 passed")


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    main()
