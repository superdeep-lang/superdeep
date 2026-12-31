"""Independent JSON-RPC peer and HTTP header checks, no external network."""
import http.client
import socket
import json
from pathlib import Path
import subprocess as sp
import sys
import tempfile
import time
import statistics

V = "2026-07-28"
K = "io.modelcontextprotocol/"
META = {K+"protocolVersion": V, K+"clientCapabilities": {}}


def message(method="tools/call", i=1, **params):
    return dict(jsonrpc="2.0", id=i, method=method, params={"_meta": META, **params})


def echo(i):
    return message(i=i, name="echo", arguments={"text": f"row {i} Ω"})


def stream(exe):
    with sp.Popen([exe], stdin=sp.PIPE, stdout=sp.PIPE, text=True) as p:
        def call(query):
            print(json.dumps(query) if isinstance(query, dict) else query, file=p.stdin, flush=True)
            out = json.loads(p.stdout.readline())
            if isinstance(query, dict):
                assert out["id"] == query["id"] and out["jsonrpc"] == "2.0"
            return out
        assert call(message("server/discover"))["result"]["supportedVersions"] == [V]
        for method, result in [("tools", "tools"), ("resources", "resources"), ("prompts", "prompts")]:
            body = call(message(method+"/list"))["result"]
            assert len(body[result]) == 1 and body["ttlMs"] == 0 and body["cacheScope"] == "private"
        assert call(message("resources/read", uri="app://version"))["result"]["contents"][0]["text"] == "1"
        assert call(message("prompts/get", name="hello"))["result"]["messages"][0]["role"] == "user"
        assert call(message("ping"))["error"]["code"] == -32601
        assert call(message(name="echo", arguments={"text": 2}))["error"]["code"] == -32602
        assert call(message(_meta={K+"protocolVersion": V}))["error"]["code"] == -32602
        assert call(message(_meta={K+"protocolVersion": "2099"}))["error"]["code"] == -32022
        assert call('{"id":1,"id":2}')["error"]["code"] == -32600
        samples = []
        for i in range(512):
            q = echo(i)
            start = time.monotonic_ns()
            result = call(q)["result"]
            samples.append(time.monotonic_ns()-start)
            assert result["resultType"] == "complete" and K+"serverInfo" in result["_meta"]
            assert result["structuredContent"] == q["params"]["arguments"] and "ttlMs" not in result
        p.stdin.close()
        assert p.wait(timeout=5) == 0
        print("512 sequential calls, median ns", statistics.median(samples), "p95", sorted(samples)[486])
    reply = dict(jsonrpc="2.0", id=3, result=dict(content=[{"type":"text","text":"client"}],
                 resultType="complete", _meta={K+"serverInfo": {"name":"python","version":"1"}}))
    for i in (3, 4):
        reply["id"] = i
        trial = sp.run([exe, "client"], input=json.dumps(reply)+"\n", text=True, capture_output=True, timeout=5)
        assert json.loads(trial.stdout.splitlines()[0])["params"]["_meta"] == META
        assert trial.returncode == (0 if i == 3 else 1), trial


def http_peer(exe):
    with sp.Popen([exe, "http"], stdout=sp.PIPE) as p:
        try:
            port = int(p.stdout.readline())
            url = f"http://127.0.0.1:{port}/mcp"
            assert json.loads(sp.check_output([exe, "post", url], timeout=10))["structuredContent"]["text"] == "client"
            for extra, expected in [({}, 200), ({"Origin":"https://invalid.example"}, 403),
                                    ({"Mcp-Method":"tools/list"}, 400), ({"Mcp-Name":"other"}, 400),
                                    ({"Content-Type":"text/plain"}, 415), ({"Mcp-Session-Id":"legacy"}, 400)]:
                c = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
                h = {"MCP-Protocol-Version":V, "Mcp-Method":"tools/call", "Mcp-Name":"echo",
                     "Accept":"application/json, text/event-stream", "Content-Type":"application/json"}
                c.request("POST", "/mcp", json.dumps(echo(8)), {**h, **extra})
                res = c.getresponse()
                assert res.status == expected, (extra, res.status)
                if expected == 200:
                    assert json.loads(res.read())["result"]["structuredContent"] == echo(8)["params"]["arguments"]
                c.close()
        finally:
            p.terminate()


def event_peer(exe):
    reply = dict(jsonrpc="2.0", id=3, result=dict(content=[{"type":"text","text":"✓"}],
                 resultType="complete", _meta={K+"serverInfo": {"name":"python","version":"1"}}))
    progress = dict(jsonrpc="2.0", method="notifications/progress",
                    params={"progressToken":"token", "progress":1})
    prefix = b": heartbeat\r\nid: first\r\ndata: " + json.dumps(progress).encode() + b"\r\n\r\n"
    pretty = json.dumps(reply, ensure_ascii=False, indent=2).replace("\n", "\ndata: ")
    final = b"event: message\nid: two\ndata: " + pretty.encode() + b"\n\n"
    trials = [prefix+final, prefix, prefix+final[:-1], prefix+prefix+final, final+final,
              prefix.replace(b'"token"',b'"other"')+final, prefix+final.replace(b'"id": 3',b'"id": 4'),
              prefix+b"id: bad\0id\n"+final, b": \xff\n"+final, final+b"data: {}"]
    for i, body in enumerate(trials):
        with socket.create_server(("127.0.0.1", 0)) as server:
            server.settimeout(6)
            url = "http://127.0.0.1:%d/mcp" % server.getsockname()[1]
            with sp.Popen([exe, "events", url], stdout=sp.PIPE, stderr=sp.PIPE) as client:
                try:
                    with server.accept()[0] as conn:
                        conn.settimeout(5)
                        with conn.makefile("rb") as f:
                            assert f.readline().startswith(b"POST /mcp ")
                            headers = http.client.parse_headers(f)
                            request = json.loads(f.read(int(headers["Content-Length"])))
                            assert request["params"]["_meta"] == {**META, "progressToken":"token"}
                            wire = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
                            for at in range(0, len(body), 7):
                                chunk = body[at:at+7]
                                wire += b"%x\r\n" % len(chunk) + chunk + b"\r\n"
                            conn.sendall(wire + b"0\r\n\r\n")
                    out, err = client.communicate(timeout=6)
                    assert client.returncode == (1 if i else 0), (i, out, err)
                    if not i:
                        head, value = out.splitlines()
                        assert head == b"two 1" and json.loads(value)["content"] == reply["result"]["content"]
                    else:
                        assert not out
                finally:
                    if client.poll() is None:
                        client.kill()
    print("MCP chunked SSE, multiline completion and nine rejected streams passed")


with tempfile.TemporaryDirectory() as tmp:
    exe = Path(tmp)/"mcp"
    if sys.argv[1] == "--binary":
        exe = Path(sys.argv[2]).resolve()
    else:
        sp.run([sys.argv[1], "build", "tests/step41.sd", *sys.argv[2:], "-o", exe], check=True)
    stream(exe)
    http_peer(exe)
    event_peer(exe)
    print("MCP client and server passed")
