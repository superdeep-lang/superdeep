"""Black-box repair loop. No model installation or external peer needed."""

import hashlib
import json
import os
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
import shutil
import subprocess as sp
import sys
import tempfile
import threading

ROOT = Path(__file__).resolve().parents[1]
EDITOR = ROOT / "examples/local_editor"
sys.path.insert(0, str(EDITOR))
import verify  # noqa: E402

START = "def clamp(x):\n    return x\n"
BAD = "def clamp(x):\n    return min(8,x)\n"
GOOD = "def clamp(x):\n    return max(1,min(8,x))\n"
CASES = "[((-3,),1), ((6,),6), ((20,),8)]"


def write(source, ident):
    return dict(
        id=ident, tool="write", arguments=dict(path="solution.py", content=source)
    )


class Model(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def do_POST(self):
        s = self.server
        data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        s.history.append(data)
        s.files.append(s.file.read_text())
        action = s.actions.pop(0)
        body = action
        if self.path == "/api/chat":
            msg = dict(role="assistant", content=action.get("final", ""))
            if "tool" in action:
                msg["tool_calls"] = [
                    dict(
                        function=dict(
                            name=action["tool"], arguments=action["arguments"]
                        )
                    )
                ]
            body = dict(done=True, done_reason="stop", model="test", message=msg)
        raw = json.dumps(body).encode()
        self.send_response(200)
        self.send_header("Connection", "close")
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)


@contextmanager
def serve(peer):
    with peer:
        t = threading.Thread(target=peer.serve_forever, args=(0.02,), daemon=True)
        t.start()
        try:
            yield peer
        finally:
            peer.shutdown()
            t.join()


def exercise(work):
    path = work / "solution.py"
    checker = verify.Checker(START, CASES)
    assert not checker.check("def clamp(x): return missing(x)")[0]
    assert not checker.check("def clamp(x):\n import os\n return x")[0]
    assert not checker.check("def clamp(x): return (")[0]
    assert not checker.check(START)[0]
    static = verify.Checker("def total(values): return -1")
    assert not static.check(
        "def total(values):\n    items=[x for i in values if x > 0]\n    for x in values: pass\n    return len(items)"
    )[0]
    assert not static.check(
        "def total(values):\n    for k, row in values.items(): row['x']=3\n    return 0"
    )[0]
    assert not static.check(
        "def total(values):\n    x=values\n    x.sort()\n    return 0"
    )[0]
    assert static.check(
        "def total(values):\n    for k, row in values.items():\n        row=row.copy()\n        row['x']=3\n    return 0"
    )[0]
    assert static.check("def total(values): return sum([x for x in values if x>0])")[0]
    with (
        serve(HTTPServer(("127.0.0.1", 0), Model)) as m,
        serve(verify.server(checker)) as v,
    ):
        records = []
        v.record = lambda raw, out: records.append((raw, out))
        m.file = path

        def run(actions, ok=False, ollama=False, allowed="read,write"):
            path.write_text(START)
            records.clear()
            m.actions = actions.copy()
            m.history = []
            m.files = []
            client = (
                ["--ollama", "test"]
                if ollama
                else ["--model", f"http://127.0.0.1:{m.server_port}/next"]
            )
            child = sp.run(
                [
                    work / "editor",
                    "agent",
                    "--allow",
                    allowed,
                    *client,
                    "--verify",
                    "write",
                    str(v.server_port),
                    "Repair clamp",
                ],
                cwd=work,
                timeout=15,
                env={**os.environ, "SDEEP_OLLAMA_PORT": str(m.server_port)},
                capture_output=True,
                text=True,
            )
            assert child.returncode == (0 if ok else 1), (child, records)
            reply = json.loads(child.stdout)
            assert path.read_text() == (GOOD if ok else START), (reply, m.files)
            return reply

        final = {"final": "Done"}
        read = dict(id="r", tool="read", arguments=dict(path="solution.py"))
        for ollama in (False, True):
            reply = run(
                [read, write(BAD, "1"), final, write(GOOD, "2"), final], True, ollama
            )
            assert reply["turns"] == 5 and m.files == [START] * 4 + [GOOD]
            assert len(records) == 2
            first, second = records
            assert not first[1]["ok"] and "expected" in first[1]["feedback"]
            assert first[1]["feedback"] in json.dumps(m.history[2])
            assert (
                second[1]["ok"]
                and second[1]["sha256"] == hashlib.sha256(second[0]).hexdigest()
            )
            assert reply["transcript"]["turns"][-1]["observation"]["verified"] is True
        assert "limit" in run([write(BAD, str(i)) for i in range(4)])["error"]
        assert len(records) == 4
        assert "cancelled" in run([write(BAD, "1"), dict(cancel=True)])["error"]
        assert "duplicate" in run([write(BAD, "1"), write(GOOD, "1")])["error"]
        assert len(records) == 1
        assert "denied" in run([write(GOOD, "1")], allowed="read")["error"]
        assert not records
        broken = write(GOOD, "invalid")
        del broken["arguments"]["content"]
        assert "cancelled" in run([broken, dict(cancel=True)])["error"]
        assert not records
        review = checker.review
        for override in [
            dict(sha256="wrong"),
            dict(ok="true"),
            dict(feedback=""),
            dict(feedback="x" * 4100),
        ]:
            checker.review = lambda raw: {**review(raw), **override}
            assert "verifier" in run([write(GOOD, "1")])["error"]
        print(
            "Verified rejection, early finish, repair, cancellation, binding, permissions and limits passed"
        )


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("enable assertions")
    compiler = Path(sys.argv[1]).resolve()
    assert (
        sp.check_output(
            [compiler, "run", ROOT / "tests/step93.sd", *sys.argv[2:]],
            cwd=ROOT,
            timeout=45,
        )
        == b"Step 93 verifier passed\n"
    )
    with tempfile.TemporaryDirectory() as d:
        w = Path(d).resolve()
        shutil.copyfile(EDITOR / "tools.sd", w / "tools.sd")
        sp.run([compiler, "tools"], cwd=w, check=True)
        sp.run(
            [compiler, "build", "main.sd", "-o", "editor", *sys.argv[2:]],
            cwd=w,
            check=True,
        )
        exercise(w)
