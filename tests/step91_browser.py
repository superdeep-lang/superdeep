"""Optional real Chrome check of the generated MCP Apps host and sandboxed view."""

import argparse
import json
import socket
import subprocess as sp
import tempfile
import time
import urllib.request
from pathlib import Path


def check(tool, driver, browser, capture):
    with tempfile.TemporaryDirectory() as folder:
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        host = sp.Popen([tool, "serve"], cwd=folder, stdout=sp.PIPE, text=True)
        chrome = sp.Popen([driver, f"--port={port}"], cwd=folder, stdout=sp.DEVNULL)
        base = f"http://127.0.0.1:{port}"
        session = ""

        def api(method, path, data=None):
            payload = None if data is None else json.dumps(data).encode()
            req = urllib.request.Request(
                base + session + path,
                data=payload,
                method=method,
                headers={"Content-Type": "application/json"},
            )
            with urllib.request.urlopen(req, timeout=20) as reply:
                return json.load(reply)["value"]

        def js(script):
            return api("POST", "/execute/sync", {"script": script, "args": []})

        def wait(test):
            for _ in range(120):
                if js("return " + test):
                    return
                time.sleep(0.1)
            raise AssertionError((test, js("return document.body.innerText")))

        def frame():
            element = api(
                "POST", "/element", {"using": "css selector", "value": "iframe"}
            )
            api("POST", "/frame", {"id": element})

        def top():
            api("POST", "/frame", {"id": None})

        try:
            url = host.stdout.readline().strip()
            assert url.startswith("http://127.0.0.1:"), url
            for _ in range(80):
                try:
                    api("GET", "/status")
                    break
                except OSError:
                    time.sleep(0.1)
            opts = {
                "binary": str(browser),
                "args": [
                    "--headless=new",
                    "--window-size=1230,900",
                    "--no-first-run",
                    "--disable-background-networking",
                    "--user-data-dir=" + str(Path(folder) / "profile"),
                ],
            }
            result = api(
                "POST",
                "/session",
                {
                    "capabilities": {
                        "alwaysMatch": {
                            "browserName": "chrome",
                            "goog:chromeOptions": opts,
                        }
                    }
                },
            )
            session = "/session/" + result["sessionId"]
            api("POST", "/url", {"url": url})
            wait(
                "document.querySelector('#status').textContent.includes('Local session')"
            )
            assert (
                js("return document.querySelector('iframe').getAttribute('sandbox')")
                == "allow-scripts"
            )
            assert js("return document.querySelector('h1').textContent") == "quota"
            frame()
            js("""
                window.seen={};
                addEventListener("message",e=>{if(e.source===parent)window.seen[e.data.id]=e.data});
                for (const [id,method,params] of [
                    [21,"tools/list",{}],
                    [22,"resources/read",{uri:"skill://superdeep/using-tools/SKILL.md"}],
                    [23,"ui/request-display-mode",{mode:"pip"}],
                    [24,"ui/open-link",{url:"file:///unavailable"}],
                    [25,"ui/update-model-context",{structuredContent:{local:42}}],
                    [26,"ui/notifications/size-changed",{height:345}]
                ])parent.postMessage({jsonrpc:"2.0",id,method,params},"*")
            """)
            wait("window.seen[21] && window.seen[22] && window.seen[25]")
            assert js("return window.seen[21].result.tools[0].name") == "quota"
            assert "using-tools" in js("return window.seen[22].result.contents[0].text")
            assert js("return window.seen[23].result.mode") == "pip"
            assert js("return window.seen[24].error.code") == -32602
            top()
            assert "42" in js(
                "return document.querySelector('#context pre').textContent"
            )
            assert js("return document.querySelector('iframe').height") == "345"
            frame()
            js(
                "parent.postMessage({jsonrpc:'2.0',id:27,method:'ui/request-display-mode',params:{mode:'inline'}},'*')"
            )
            wait("window.seen[27]?.result.mode === 'inline'")
            top()
            for op, expected in [("deny", "Declined"), ("approve", "100")]:
                frame()
                wait("document.querySelector('[name=requested]') !== null")
                js(
                    "document.querySelector('[name=requested]').value='123';document.querySelector('button').click()"
                )
                top()
                wait("document.querySelector('dialog').open")
                assert "123" in js(
                    "return document.querySelector('#preview').textContent"
                )
                if capture and op == "approve":
                    import base64

                    with capture.open("xb") as f:
                        f.write(base64.b64decode(api("GET", "/screenshot")))
                js("document.querySelector('#" + op + "').click()")
                frame()
                wait(
                    "document.querySelector('output').textContent.includes('"
                    + expected
                    + "')"
                )
                top()
            js("document.querySelectorAll('nav button')[1].click()")
            wait("document.querySelector('h1').textContent === 'greet'")
            frame()
            wait("document.querySelector('[name=excited]') !== null")
            print(
                "Chrome",
                result["capabilities"]["browserVersion"],
                "sandbox, initialization, decline, approval, callback result and second tool passed",
            )
        finally:
            try:
                if session:
                    api("DELETE", "")
            finally:
                for child in [host, chrome]:
                    child.terminate()
                    child.wait(timeout=10)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("tool", type=Path)
    parser.add_argument("driver", type=Path)
    parser.add_argument("browser", type=Path)
    parser.add_argument("--capture", type=Path)
    args = parser.parse_args()
    check(
        args.tool.resolve(), args.driver.resolve(), args.browser.resolve(), args.capture
    )
