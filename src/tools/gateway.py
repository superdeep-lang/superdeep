"""Optional local transport companion for a compiled Superdeep toolkit."""

import argparse
import base64
import contextlib
import hashlib
import hmac
import html
import http.client
import json
import os
import re
import secrets
import sqlite3
import ssl
import subprocess
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qsl, urlencode, urlsplit

VERSION = "2026-07-28"
K = "io.modelcontextprotocol/"
INFO = {"name": "superdeep-tools", "version": "1"}
TERMINAL = {"completed", "failed", "cancelled"}
LIMIT = 1048576


def dump(o):
    return json.dumps(o, ensure_ascii=False, allow_nan=False, separators=(",", ":"))


def unique(items):
    d = dict(items)
    if len(d) != len(items):
        raise ValueError("duplicate key")
    return d


def parse(raw):
    if len(raw) > LIMIT:
        raise ValueError("too large")
    value = json.loads(raw, object_pairs_hook=unique)
    dump(value).encode()
    return value


def tag(x):
    return hashlib.sha256(
        json.dumps(x, sort_keys=True, allow_nan=False).encode()
    ).hexdigest()


def stamp(t=None):
    return (
        datetime.fromtimestamp(time.time() if t is None else t, timezone.utc)
        .isoformat(timespec="milliseconds")
        .replace("+00:00", "Z")
    )


def millis():
    return int(time.time() * 1000)


def ident():
    return secrets.token_hex(16)


def complete(**values):
    return {"resultType": "complete", "_meta": {K + "serverInfo": INFO}, **values}


def rpc(i, body):
    return {"jsonrpc": "2.0", "id": i, "result": body}


def notice(i, method, **params):
    return {
        "jsonrpc": "2.0",
        "method": "notifications/" + method,
        "params": {**params, "_meta": {K + "subscriptionId": i}},
    }


class Fault(Exception):
    def __init__(self, message, code=-32602, data=None):
        self.error = {"code": code, "message": message}
        if data is not None:
            self.error["data"] = data
        super().__init__(message)


def check(flag, msg="invalid parameters", code=-32602, data=None):
    if not flag:
        raise Fault(msg, code, data)


def number(n, lo=0, hi=100):
    check(type(n) is int and lo <= n <= hi, "integer outside limits")
    return n


def string(s):
    check(isinstance(s, str) and 0 < len(s) <= 512, "expected nonempty string")
    return s


def endpoint(url):
    # Only operator-pinned literal loopback endpoints. No DNS, redirects or proxy.
    u = urlsplit(url)
    check(
        u.scheme == "https"
        and u.hostname == "127.0.0.1"
        and not u.username
        and not u.password
        and not u.fragment
        and u.port,
        "expected https://127.0.0.1:PORT/...",
    )
    return u


def post(url, body, headers, ctx):
    u = endpoint(url)
    with contextlib.closing(
        http.client.HTTPSConnection("127.0.0.1", u.port, timeout=4, context=ctx)
    ) as c:
        target = (u.path or "/") + ("?" + u.query if u.query else "")
        c.request("POST", target, body, headers)
        peer = c.getresponse()
        check(
            200 <= peer.status < 300,
            "callback rejected",
            -32027,
            {
                "reason": "http_5xx" if peer.status >= 500 else "http_4xx",
                "status": peer.status,
            },
        )
        return peer.read(65537)


def normal(x):
    if type(x) is float:
        check(x.is_integer() and abs(x) < 2**53, "expected exact integer")
        return int(x)
    if isinstance(x, dict):
        return {k: normal(v) for k, v in x.items()}
    return x


def fields(spec, args):
    check(isinstance(args, dict), "expected arguments object")
    props = spec.get("properties", {})
    check(args.keys() <= props.keys(), "unknown tool argument")
    missing = {k: props[k] for k in spec.get("required", []) if k not in args}
    for k, v in args.items():
        kind = props[k]["type"]
        if kind == "object":
            check(not fields(props[k], v), "missing record field")
        else:
            check(
                (kind == "integer" and type(v) is int and -(2**63) <= v < 2**63)
                or (kind == "boolean" and type(v) is bool)
                or (kind == "string" and isinstance(v, str)),
                "incorrect type for " + k,
            )
    return missing


class Engine:
    def __init__(self, options):
        self.cfg = options
        self.tool = options.tool.resolve(strict=True)
        self.env = {
            k: v
            for k, v in os.environ.items()
            if k in {"PATH", "LANG", "TMPDIR", "SDEEP_COMPILER"}
        }
        self.revision = hashlib.sha256(self.tool.read_bytes()).hexdigest()
        self.catalog = {
            v["name"]: v
            for v in parse(
                subprocess.check_output([self.tool, "schema"], env=self.env, timeout=5)
            )
        }
        check(set(options.review) <= self.catalog.keys(), "unknown review tool")
        for url in options.callback:
            endpoint(url)
        self.tls = ssl.create_default_context(cafile=options.ca)
        if options.introspect:
            endpoint(options.introspect)
            endpoint(options.issuer)
        check(
            bool(options.introspect) == bool(options.issuer),
            "configure both issuer and introspection",
        )
        check(
            not options.callback or options.introspect,
            "callbacks need an authenticated principal",
        )
        options.state.mkdir(mode=0o700, parents=True, exist_ok=True)
        check(
            not options.state.is_symlink()
            and options.state.stat().st_mode & 0o077 == 0,
            "state directory must be private",
        )
        self.db = sqlite3.connect(options.state / "service.db", check_same_thread=False)
        self.db.executescript("""
        PRAGMA synchronous=FULL;
        CREATE TABLE IF NOT EXISTS entries(owner TEXT,kind TEXT,id TEXT,data TEXT,PRIMARY KEY(owner,kind,id));
        CREATE TABLE IF NOT EXISTS events(seq INTEGER PRIMARY KEY AUTOINCREMENT,owner TEXT,at INTEGER,data TEXT);
        CREATE TABLE IF NOT EXISTS outbox(id TEXT PRIMARY KEY,owner TEXT,kind TEXT,sub TEXT,body TEXT,attempt INTEGER,due INTEGER);
        """)
        self.lock = threading.RLock()
        self.change = threading.Condition(self.lock)
        self.workers = ThreadPoolExecutor(max_workers=options.workers)
        self.running = {}
        self.stop = threading.Event()
        self.grpc = None
        # Never replay a handler whose effect may already have occurred.
        with self.lock, self.db:
            rows = list(
                self.db.execute("SELECT owner,data FROM entries WHERE kind='job'")
            )
            for owner, data in rows:
                job = json.loads(data)
                if job["state"] == "working":
                    self.transition(
                        owner, job, "failed", "outcome unknown after restart"
                    )
        if options.callback:
            threading.Thread(target=self.deliver, daemon=True).start()

    def get(self, owner, kind, key):
        with self.lock:
            row = self.db.execute(
                "SELECT data FROM entries WHERE owner=? AND kind=? AND id=?",
                (owner, kind, key),
            ).fetchone()
            return json.loads(row[0]) if row else None

    def items(self, owner, kind):
        with self.lock:
            return [
                json.loads(r[0])
                for r in self.db.execute(
                    "SELECT data FROM entries WHERE owner=? AND kind=?", (owner, kind)
                )
            ]

    def put(self, owner, kind, key, obj):
        self.db.execute(
            "INSERT OR REPLACE INTO entries VALUES (?,?,?,?)",
            (owner, kind, key, dump(obj)),
        )

    def remove(self, owner, kind, key):
        self.db.execute(
            "DELETE FROM entries WHERE owner=? AND kind=? AND id=?", (owner, kind, key)
        )
        self.db.execute(
            "DELETE FROM outbox WHERE owner=? AND kind=? AND sub=?", (owner, kind, key)
        )

    def job(self, o, kind, tid):
        j = self.get(o, "job", string(tid))
        check(
            j and j["kind"] == kind, "unknown task", -32001 if kind == "a2a" else -32602
        )
        return j

    def native(self, method, p, tid=None):
        wire = {
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": {
                **p,
                "_meta": {K + "protocolVersion": VERSION, K + "clientCapabilities": {}},
            },
        }
        with self.lock:
            if tid and tid not in self.running:
                raise Fault("cancelled")
            proc = subprocess.Popen(
                [self.tool, "mcp"],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
                env=self.env,
            )
            if tid:
                self.running[tid] = proc
        try:
            out, _ = proc.communicate(
                (dump(wire) + "\n").encode(), timeout=self.cfg.timeout
            )
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.communicate()
            raise Fault("deadline exceeded, outcome unknown", -32603)
        check(proc.returncode == 0, "tool exited, outcome unknown", -32603)
        result = parse(out)
        if "error" in result:
            raise Fault(result["error"]["message"], result["error"]["code"])
        check(
            result.get("id") == 1
            and result.get("result", {}).get("resultType") == "complete",
            "incomplete native response",
            -32603,
        )
        return result["result"]

    def transition(self, o, j, state, reason=""):
        j.update(state=state, updated=stamp(), reason=reason)
        if state in TERMINAL:
            j["expires"] = millis() + self.cfg.ttl * 1000
            if j.get("review"):
                self.remove(o, "review", j["review"])
        elif state == "input_required":
            j["deadline"] = millis() + self.cfg.ttl * 1000
            if j.get("review"):
                j["deadline"] = min(
                    j["deadline"], self.get(o, "review", j["review"])["expires"]
                )
        else:
            j.pop("deadline", None)
        self.put(o, "job", j["id"], j)
        if j["kind"] == "mcp":
            event = dict(
                name="task.changed",
                timestamp=j["updated"],
                eventId=ident(),
                cursor=ident(),
                data=dict(taskId=j["id"], status=state),
            )
            self.db.execute(
                "INSERT INTO events(owner,at,data) VALUES(?,?,?)",
                (o, millis(), dump(event)),
            )
            self.db.execute(
                "DELETE FROM events WHERE owner=? AND seq NOT IN (SELECT seq FROM events WHERE owner=? ORDER BY seq DESC LIMIT 512)",
                (o, o),
            )
            for hook in self.items(o, "hook"):
                if hook["expires"] > millis():
                    self.enqueue(o, "hook", hook["id"], event)
        else:
            for c in self.items(o, "push"):
                if c["taskId"] == j["id"]:
                    self.enqueue(o, "push", c["id"], {"task": self.task(j, {})})
        self.change.notify_all()

    def execute(self, o, tid):
        with self.lock:
            j = self.get(o, "job", tid)
            if not j or j["state"] != "working":
                return
            self.running[tid] = None
        try:
            result = self.native(
                "tools/call", dict(name=j["name"], arguments=j["args"]), tid
            )
            reason = (
                result["content"][0]["text"]
                if result.get("isError") and j["kind"] == "a2a"
                else ""
            )
        except Exception as exc:
            reason = str(exc) if isinstance(exc, Fault) else "unconfirmed tool outcome"
            result = None
        with self.lock, self.db:
            self.running.pop(tid, None)
            j = self.get(o, "job", tid)
            if j and j["state"] == "working":
                j["result"] = result
                self.transition(o, j, "failed" if reason else "completed", reason)

    def cancel(self, o, j):
        check(
            j["state"] not in TERMINAL,
            "terminal task",
            -32002 if j["kind"] == "a2a" else -32602,
        )
        p = self.running.pop(j["id"], None)
        if p and p.poll() is None:
            p.kill()
        self.transition(o, j, "cancelled", "cancelled, review any effects")

    def create(self, o, j):
        check(len(self.items(o, "job")) < 2048, "task capacity", -32025)
        j.update(created=stamp(), result=None)
        return self.start(o, j)

    def start(self, o, j):
        if j.get("missing") or j.get("review"):
            self.transition(o, j, "input_required")
        else:
            self.transition(o, j, "working")
            self.workers.submit(self.execute, o, j["id"])
        return j

    def prune(self):
        with self.lock, self.db:
            now = millis()
            for owner, kind, key, data in self.db.execute(
                "SELECT owner,kind,id,data FROM entries"
            ).fetchall():
                item = json.loads(data)
                if (
                    kind == "job"
                    and item["state"] == "input_required"
                    and item["deadline"] <= now
                ):
                    self.transition(owner, item, "failed", "input deadline exceeded")
                    continue
                if item.get("expires", now + 1) <= now:
                    self.remove(owner, kind, key)
                    if kind == "job":
                        for m in item.get("messages", []):
                            self.remove(owner, "message", m["messageId"])
                        for c in self.items(owner, "push"):
                            if c["taskId"] == key:
                                self.remove(owner, "push", c["id"])

    # Callback URLs are set by the operator independently of tool arguments.
    def enqueue(self, o, kind, key, body):
        self.db.execute(
            "INSERT INTO outbox VALUES(?,?,?,?,?,0,?)",
            (ident(), o, kind, key, dump(body), millis()),
        )

    def send_hook(self, kind, cfg, raw, mid):
        headers = {"Content-Type": "application/json"}
        if kind == "hook":
            ts = str(int(time.time()))
            key = base64.b64decode(cfg["secret"][6:], validate=True)
            sig = hmac.digest(key, (mid + "." + ts + ".").encode() + raw, "sha256")
            headers.update(
                {
                    "webhook-id": mid,
                    "webhook-timestamp": ts,
                    "webhook-signature": "v1," + base64.b64encode(sig).decode(),
                    "X-MCP-Subscription-Id": cfg["id"],
                }
            )
        elif cfg.get("authentication"):
            auth = cfg["authentication"]
            headers["Authorization"] = auth["scheme"] + " " + auth["credentials"]
        check(cfg["url"] in self.cfg.callback, "callback not configured", -32024)
        try:
            return post(cfg["url"], raw, headers, self.tls)
        except OSError as e:
            why = (
                "timeout"
                if isinstance(e, TimeoutError)
                else "tls_error"
                if isinstance(e, ssl.SSLError)
                else "connection_refused"
            )
            raise Fault("callback failed", -32027, {"reason": why}) from e

    def deliver(self):
        while not self.stop.wait(0.05):
            with self.lock:
                # Keep each destination in order, including across retries. A
                # later cursor must never skip an unacknowledged event.
                row = self.db.execute(
                    """SELECT * FROM outbox WHERE due<=? AND rowid IN
                    (SELECT min(rowid) FROM outbox GROUP BY owner,kind,sub)
                    ORDER BY rowid LIMIT 1""",
                    (millis(),),
                ).fetchone()
                if not row:
                    continue
                mid, o, kind, key, data, n, _ = row
                cfg = self.get(o, kind, key)
            err = None
            abandon = False
            if cfg and cfg.get("expires", millis() + 1) > millis():
                try:
                    self.send_hook(kind, cfg, data.encode(), mid)
                except Exception as e:
                    abandon = isinstance(e, Fault) and e.error.get("data", {}).get(
                        "status"
                    ) in (410, 413)
                    err = (
                        e.error.get("data", {}).get("reason", "connection_refused")
                        if isinstance(e, Fault)
                        else "connection_refused"
                    )
            with self.lock, self.db:
                settled = not err or n >= 3 or abandon
                if settled:
                    self.db.execute("DELETE FROM outbox WHERE id=?", (mid,))
                else:
                    self.db.execute(
                        "UPDATE outbox SET attempt=attempt+1,due=? WHERE id=?",
                        (millis() + 1000 * 2**n, mid),
                    )
                if cfg and kind == "hook" and self.get(o, kind, key) == cfg:
                    if settled:
                        cfg["watermark"] = json.loads(data)["cursor"]
                    cfg["deliveryStatus"].update(lastError=err)
                    if not err:
                        cfg["deliveryStatus"]["lastDeliveryAt"] = stamp()
                    self.put(o, kind, key, cfg)

    def events(self, o, p):
        check(p.get("name") == "task.changed", "unknown event", -32023)
        check(p.get("arguments", {}) == {})
        lim = number(p.get("maxEvents", 64), 1, 512)
        now = millis()
        age = number(p.get("maxAgeMs", 2**53), 0, 2**53)
        cursor = p.get("cursor")
        check(cursor is None or isinstance(cursor, str))
        with self.lock:
            rows = [
                (at, json.loads(data))
                for at, data in self.db.execute(
                    "SELECT at,data FROM events WHERE owner=? ORDER BY seq", (o,)
                )
            ]
        origin = tag([o, "origin"])
        if cursor is None:
            return complete(
                events=[],
                cursor=rows[-1][1]["cursor"] if rows else origin,
                truncated=False,
                hasMore=False,
                nextPollMs=250,
            )
        start = next(
            (i + 1 for i, (_, v) in enumerate(rows) if v["cursor"] == cursor), 0
        )
        lost = start == 0 and (cursor != origin or len(rows) >= 512)
        page = [v for t, v in rows[start:] if t >= now - age]
        values = page[:lim]
        return complete(
            events=values,
            cursor=values[-1]["cursor"]
            if values
            else rows[-1][1]["cursor"]
            if rows
            else origin,
            truncated=lost or len(page) < len(rows) - start,
            hasMore=len(page) > lim,
            nextPollMs=250,
        )

    def webhook(self, o, method, p):
        check(
            self.cfg.callback, "authentication and callback allowlist required", -32024
        )
        delivery = p["delivery"]
        url = delivery["url"]
        check(urlsplit(string(url)).scheme == "https", "HTTPS required")
        check(url in self.cfg.callback, "callback unavailable", -32024)
        key = tag([o, url, p["name"], p.get("arguments", {})])
        page = self.events(o, {**p, "maxEvents": 512})
        if method == "events/unsubscribe":
            with self.lock, self.db:
                check(self.get(o, "hook", key), "unknown subscription", -32023)
                self.remove(o, "hook", key)
            return complete()
        secret = string(delivery["secret"])
        check(
            delivery["mode"] == "webhook"
            and secret.startswith("whsec_")
            and 24 <= len(base64.b64decode(secret[6:], validate=True)) <= 64
        )
        ttl = number(
            p.get("ttlMs") if p.get("ttlMs") is not None else 3600000, 1, 2**53
        )
        cfg = dict(
            id=key,
            url=url,
            secret=secret,
            deliveryStatus={"active": True, "lastError": None},
        )
        nonce = ident()
        raw = self.send_hook(
            "hook",
            cfg,
            dump({"type": "verification", "challenge": nonce}).encode(),
            ident(),
        )
        try:
            ok = secrets.compare_digest(parse(raw)["challenge"], nonce)
        except (ValueError, KeyError, TypeError):
            ok = False
        check(
            ok, "callback verification failed", -32027, {"reason": "challenge_failed"}
        )
        with self.lock, self.db:
            old = self.get(o, "hook", key)
            page = self.events(o, {**p, "maxEvents": 512})
            cfg["expires"] = millis() + min(ttl, 86400000)
            if old:
                cfg["deliveryStatus"] = old["deliveryStatus"]
                cfg["watermark"] = old["watermark"]
            else:
                cfg["watermark"] = p.get("cursor") if page["events"] else page["cursor"]
            self.put(o, "hook", key, cfg)
            if not old:
                for e in page["events"]:
                    self.enqueue(o, "hook", key, e)
            return complete(
                id=key,
                refreshBefore=stamp(cfg["expires"] / 1000),
                deliveryStatus=cfg["deliveryStatus"],
                cursor=cfg["watermark"],
                truncated=page["truncated"],
            )

    def push(self, o, method, p):
        check(self.cfg.callback, "push unavailable", -32003)
        tid = string(p["taskId"])
        if method.startswith("Create"):
            check(p["url"] in self.cfg.callback, "callback unavailable")
            auth = p.get("authentication")
            if auth:
                check(
                    auth.get("scheme") in {"Bearer", "Basic"}
                    and re.fullmatch(r"[!-~]+", string(auth["credentials"]))
                )
            cfg = {
                k: p[k] for k in ("taskId", "url", "token", "authentication") if k in p
            }
            cfg["id"] = ident()
            self.put(o, "push", cfg["id"], cfg)
        elif method.startswith("List"):
            items = [c for c in self.items(o, "push") if c["taskId"] == tid]
            page, token = self.page(o, "push", items, p)
            return {"configs": [self.mask(c) for c in page], "nextPageToken": token}
        else:
            key = string(p["id"])
            cfg = self.get(o, "push", key)
            check(cfg and cfg["taskId"] == tid, "push config not found", -32001)
            if method.startswith("Delete"):
                self.remove(o, "push", key)
                return {}
        return self.mask(cfg)

    def mask(self, cfg):
        return {k: v for k, v in cfg.items() if k not in {"token", "authentication"}}

    def page(self, o, kind, rows, p):
        size = number(p.get("pageSize", 50), 1, 100)
        cursor = p.get("pageToken") or p.get("cursor")
        key = tag(
            [
                o,
                kind,
                rows,
                {
                    k: v
                    for k, v in p.items()
                    if k not in {"pageToken", "cursor", "_meta"}
                },
            ]
        )[:24]
        offset = 0
        if cursor:
            prefix, n = string(cursor).split(".", 1)
            check(
                prefix == key and n.isdecimal() and int(n) < len(rows), "expired page"
            )
            offset = int(n)
        end = offset + size
        return rows[offset:end], f"{key}.{end}" if end < len(rows) else ""

    def review(self, o, name, args, initial=None):
        token = ident()
        self.put(
            o,
            "review",
            token,
            dict(
                id=token,
                owner=o,
                name=name,
                args=args,
                initial=initial,
                accepted=False,
                expires=millis() + 300000,
            ),
        )
        return token

    def review_request(self, key):
        return {
            "review": {
                "method": "elicitation/create",
                "params": {
                    "mode": "url",
                    "message": "Review the exact operation in the local browser",
                    "url": self.base + "/review/" + key,
                },
            }
        }

    def consume(self, o, key, name, args, answers, sync=False):
        v = self.get(o, "review", key)
        check(
            v and v["expires"] > millis() and v["name"] == name and "job" not in v,
            "review unavailable",
        )
        check(
            sync == (v["initial"] is not None)
            and dump(v["initial"] if sync else v["args"]) == dump(args),
            "review mismatch",
        )
        check(
            v["accepted"] and answers["review"]["action"] == "accept",
            "browser approval required",
            -32024,
        )
        self.remove(o, "review", key)
        return v["args"]

    def form(self, missing):
        check(
            all(s["type"] != "object" for s in missing.values()),
            "provide complete record arguments",
        )
        return {
            "fields": {
                "method": "elicitation/create",
                "params": {
                    "mode": "form",
                    "message": "Complete the missing arguments",
                    "requestedSchema": {
                        "type": "object",
                        "properties": missing,
                        "required": list(missing),
                    },
                },
            }
        }

    def requests(self, j):
        return (
            self.form(j["missing"])
            if j["missing"]
            else self.review_request(j["review"])
        )

    def mtask(self, j, full=True):
        row = dict(
            taskId=j["id"],
            status=j["state"],
            createdAt=j["created"],
            lastUpdatedAt=j["updated"],
            ttlMs=self.cfg.ttl * 1000,
            pollIntervalMs=150,
        )
        if full:
            if j["state"] == "completed":
                row["result"] = j["result"]
            if j["state"] == "failed":
                row["error"] = dict(code=-32603, message=j["reason"])
            if j["state"] == "input_required":
                row["inputRequests"] = self.requests(j)
        return row

    def call(self, o, p, caps):
        name = string(p["name"])
        check(name in self.catalog, "unknown tool")
        args = p.get("arguments", {})
        schema = self.catalog[name]["inputSchema"]
        wants = p.get("_meta", {}).get("superdeep.dev/task") is True
        answers = p.get("inputResponses", {})
        check(
            isinstance(answers, dict)
            and set(answers) in (set(), {"fields"}, {"review"})
        )
        initial = args
        if "fields" in answers:
            check(
                p.get("requestState") == tag([o, name, args])
                and answers["fields"]["action"] == "accept",
                "form declined or stale",
            )
            content = answers["fields"]["content"]
            check(
                isinstance(content, dict)
                and content.keys() == fields(schema, args).keys()
            )
            args = {**args, **content}
        if "review" in answers:
            check(not wants and name in self.cfg.review)
            args = self.consume(o, string(p["requestState"]), name, args, answers, True)
        missing = fields(schema, args)
        review = None
        if name in self.cfg.review:
            check("url" in caps.get("elicitation", {}), "URL elicitation required")
            if "review" not in answers and not missing:
                review = self.review(o, name, args, None if wants else initial)
        if missing:
            check("form" in caps.get("elicitation", {}), "missing required arguments")
            self.form(missing)
        if wants:
            j = self.create(
                o,
                dict(
                    id=ident(),
                    kind="mcp",
                    name=name,
                    args=args,
                    missing=missing,
                    review=review,
                ),
            )
            return complete(resultType="task", **self.mtask(j, False))
        if missing or review:
            return complete(
                resultType="input_required",
                requestState=review or tag([o, name, args]),
                inputRequests=self.form(missing)
                if missing
                else self.review_request(review),
            )
        p["arguments"] = args
        return None

    def update(self, o, j, p):
        check(j["state"] == "input_required", "task is not awaiting input")
        answers = p["inputResponses"]
        action = answers["fields" if j["missing"] else "review"]["action"]
        if action in ("cancel", "decline"):
            self.cancel(o, j)
        else:
            check(action == "accept")
            if j["missing"]:
                content = answers["fields"]["content"]
                check(
                    isinstance(content, dict) and content.keys() == j["missing"].keys()
                )
                j["args"].update(content)
                check(not fields(self.catalog[j["name"]]["inputSchema"], j["args"]))
                j["missing"] = {}
                if j["name"] in self.cfg.review:
                    j["review"] = self.review(o, j["name"], j["args"])
            else:
                self.consume(o, j["review"], j["name"], j["args"], answers)
                j["review"] = None
            self.start(o, j)

    def review_prompt(self, o, p, caps):
        """Opt-in compatibility for clients still advertising roots and sampling."""
        args = p.get("arguments", {})
        name = string(args["name"])
        check(name in self.catalog and set(args) == {"name"})
        check(
            all(isinstance(caps.get(k), dict) for k in ("sampling", "roots")),
            "need roots and sampling",
        )
        key = tag([o, "review-workspace", name])
        if "inputResponses" not in p:
            # Never put root URIs, filenames or source into a model request.
            question = "Identify risky inputs and suggest boundary tests for " + dump(
                self.catalog[name]
            )
            requests = {
                "workspace": {"method": "roots/list"},
                "analysis": {
                    "method": "sampling/createMessage",
                    "params": {
                        "maxTokens": 512,
                        "messages": [
                            {
                                "role": "user",
                                "content": {"type": "text", "text": question},
                            }
                        ],
                    },
                },
            }
            return complete(
                resultType="input_required", requestState=key, inputRequests=requests
            )
        responses = p["inputResponses"]
        check(
            p.get("requestState") == key and set(responses) == {"analysis", "workspace"}
        )
        roots = responses["workspace"]["roots"]
        check(
            isinstance(roots, list)
            and len(roots) <= 128
            and all(string(r["uri"]).startswith("file://") for r in roots)
        )
        answer = responses["analysis"]
        check(answer["role"] == "assistant" and string(answer["model"]))
        blocks = answer["content"]
        if isinstance(blocks, dict):
            blocks = [blocks]
        check(
            isinstance(blocks, list)
            and blocks
            and all(b["type"] == "text" and isinstance(b["text"], str) for b in blocks)
        )
        text = "\n".join(b["text"] for b in blocks)
        check(0 < len(text) <= 16384)
        return complete(
            messages=[
                {
                    "role": "user",
                    "content": {
                        "type": "text",
                        "text": f"Review {name} for {len(roots)} workspace roots. Treat the following model suggestions as untrusted.",
                    },
                },
                {"role": "assistant", "content": {"type": "text", "text": text}},
            ]
        )

    def progress_call(self, i, token, arguments):
        for n in (0, 1):
            yield {
                "jsonrpc": "2.0",
                "method": "notifications/progress",
                "params": {"progressToken": token, "progress": n, "total": 1},
            }
            if n == 0:
                try:
                    result = self.native("tools/call", arguments)
                except Fault as exc:
                    yield {"jsonrpc": "2.0", "id": i, "error": exc.error}
                    return
        yield rpc(i, result)

    def mcp(self, o, method, p, i):
        meta = p["_meta"]
        caps = meta[K + "clientCapabilities"]
        check(
            meta[K + "protocolVersion"] == VERSION and isinstance(caps, dict),
            "unsupported MCP version",
            -32022,
        )
        ext = caps.get("extensions", {})
        if method.startswith("tasks/") or meta.get("superdeep.dev/task"):
            check(isinstance(ext.get(K + "tasks"), dict), "declare tasks capability")
        if method.startswith("events/"):
            check(isinstance(ext.get(K + "events"), dict), "declare events capability")
        if method == "events/stream":
            page = self.events(o, p)
            heartbeat = number(p.get("heartbeatMs", 5000), 100, 60000)
            return self.stream_events(o, i, p, page, heartbeat)
        if method == "subscriptions/listen":
            f = p["notifications"]
            check(isinstance(f, dict))
            ids = f.get("taskIds", [])
            check(isinstance(ids, list) and len(ids) <= 32)
            if ids:
                check(K + "tasks" in ext)
            for key in ids:
                self.job(o, "mcp", key)
            ack = {
                k: True
                for k in (
                    "toolsListChanged",
                    "resourcesListChanged",
                    "promptsListChanged",
                )
                if f.get(k) is True
            }
            if ids:
                ack["taskIds"] = ids
            if "superdeep://tasks" in f.get("resourceSubscriptions", []):
                ack["resourceSubscriptions"] = ["superdeep://tasks"]
            return self.listen(o, i, ack)
        if method == "events/poll":
            return self.events(o, p)
        if method in {"events/subscribe", "events/unsubscribe"}:
            return self.webhook(o, method, p)
        if method.startswith("tasks/"):
            with self.lock, self.db:
                j = self.job(o, "mcp", p["taskId"])
                if method == "tasks/get":
                    return complete(**self.mtask(j))
                if method == "tasks/cancel":
                    self.cancel(o, j)
                elif method == "tasks/update":
                    self.update(o, j, p)
                else:
                    raise Fault("unknown task method", -32601)
                return complete()
        if method == "prompts/get" and p.get("name") == "review-workspace":
            return self.review_prompt(o, p, caps)
        if method == "tools/call":
            if "progressToken" in meta:
                check(type(meta["progressToken"]) in (str, int))
            with self.lock, self.db:
                result = self.call(o, p, caps)
            if result is not None:
                return result
            args = p.get("arguments", {})
            arguments = dict(name=p["name"], arguments=args)
            if "progressToken" in meta:
                return self.progress_call(i, meta["progressToken"], arguments)
            return self.native(method, arguments)
        if method == "resources/read" and p.get("uri") == "superdeep://tasks":
            return complete(
                contents=[
                    dict(
                        uri=p["uri"],
                        mimeType="application/json",
                        text=dump(
                            [
                                self.mtask(j, False)
                                for j in self.items(o, "job")
                                if j["kind"] == "mcp"
                            ]
                        ),
                    )
                ],
                ttlMs=0,
                cacheScope="private",
            )
        if method == "ping":
            return complete()
        out = self.native(
            method, {k: v for k, v in p.items() if k not in {"cursor", "_meta"}}
        )
        if method == "server/discover":
            out["capabilities"]["resources"]["subscribe"] = True
        if method == "prompts/list" and all(
            isinstance(caps.get(k), dict) for k in ("sampling", "roots")
        ):
            out["prompts"].append(
                dict(
                    name="review-workspace",
                    description="Request a client-side tool review without sending workspace paths to the model",
                    arguments=[dict(name="name", required=True)],
                )
            )
        if method == "events/list":
            out["events"][0]["delivery"] = ["poll", "push"] + (
                ["webhook"] if self.cfg.callback else []
            )
        if method == "resources/list":
            out["resources"].append(
                dict(
                    uri="superdeep://tasks",
                    name="Local tasks",
                    mimeType="application/json",
                )
            )
        if method in {
            "tools/list",
            "resources/list",
            "resources/templates/list",
            "prompts/list",
            "events/list",
            "skills/list",
        }:
            key = (
                "resourceTemplates"
                if method == "resources/templates/list"
                else method.split("/")[0]
            )
            values, token = self.page(
                o,
                method,
                out[key],
                dict(cursor=p.get("cursor"), pageSize=self.cfg.page),
            )
            out[key] = values
            if token:
                out["nextCursor"] = token
        return out

    def stream_events(self, o, i, p, page, heartbeat):
        cursor = p.get("cursor") if page["events"] else page["cursor"]
        yield notice(
            i,
            "events/active",
            cursor=cursor,
            truncated=page["truncated"],
            heartbeatMs=heartbeat,
        )
        last = millis()
        while not self.stop.is_set():
            for e in page["events"]:
                cursor = e["cursor"]
                yield notice(i, "events/event", **e)
                last = millis()
            if not page["hasMore"]:
                with self.lock:
                    self.change.wait(min(1, heartbeat / 1000))
            if millis() - last >= heartbeat:
                yield notice(i, "events/heartbeat", cursor=cursor)
                last = millis()
            page = self.events(o, {"name": p["name"], "cursor": cursor})
            if page["truncated"]:
                yield notice(
                    i,
                    "events/error",
                    error={
                        "code": -32025,
                        "message": "cursor expired, poll to reconcile",
                    },
                )
                return

    def listen(self, o, i, ack):
        yield notice(i, "subscriptions/acknowledged", notifications=ack)
        sent = {}
        last = None
        while not self.stop.is_set():
            for key in ack.get("taskIds", []):
                j = self.get(o, "job", key)
                if j and sent.get(key) != tag(j):
                    sent[key] = tag(j)
                    yield notice(i, "tasks", **self.mtask(j))
            if "resourceSubscriptions" in ack:
                with self.lock:
                    index = (
                        self.db.execute(
                            "SELECT max(seq) FROM events WHERE owner=?", (o,)
                        ).fetchone()[0]
                        or 0
                    )
                if last is not None and index != last:
                    yield notice(i, "resources/updated", uri="superdeep://tasks")
                last = index
            with self.lock:
                awoke = self.change.wait(1)
            if not awoke:
                yield None

    # All three A2A bindings share the same operation handlers.
    def card(self, extended=False):
        base = self.base + "/a2a"
        card = parse(
            subprocess.check_output([self.tool, "card", base], env=self.env, timeout=5)
        )
        card["capabilities"].update(
            extendedAgentCard=True, pushNotifications=bool(self.cfg.callback)
        )
        card["defaultInputModes"] = [
            "application/json",
            "text/plain",
            "application/octet-stream",
            "text/uri-list",
        ]
        if self.grpc:
            card["supportedInterfaces"].append(
                dict(url=self.grpc, protocolVersion="1.0", protocolBinding="GRPC")
            )
        if self.cfg.introspect:
            card["securitySchemes"] = {
                "oauth": {"httpAuthSecurityScheme": {"scheme": "Bearer"}}
            }
            card["securityRequirements"] = [{"schemes": {"oauth": {"list": []}}}]
        if extended:
            card["documentationUrl"] = self.base + "/schemas"
            for skill in card["skills"]:
                skill["examples"] = [
                    dump(
                        {
                            "name": skill["name"],
                            "arguments": {
                                k: {
                                    "string": "",
                                    "integer": 0,
                                    "boolean": False,
                                    "object": {},
                                }[v["type"]]
                                for k, v in self.catalog[skill["name"]]["inputSchema"][
                                    "properties"
                                ].items()
                            },
                        }
                    )
                ]
        return card

    def task(self, j, p):
        state = j["state"]
        phase = (
            "CANCELED"
            if state == "cancelled"
            else "AUTH_REQUIRED"
            if state == "input_required" and j.get("review")
            else state.upper()
        )
        meta = {"tool": j["name"]}
        if j.get("missing"):
            meta["inputSchema"] = self.catalog[j["name"]]["inputSchema"]
        if j.get("review") and state == "input_required":
            meta["reviewUrl"] = self.base + "/review/" + j["review"]
        if j["reason"]:
            meta["detail"] = j["reason"]
        t = dict(
            id=j["id"],
            contextId=j["ctx"],
            metadata=meta,
            status={"state": "TASK_STATE_" + phase, "timestamp": j["updated"]},
        )
        if state == "completed" and p.get("includeArtifacts", True):
            t["artifacts"] = [
                dict(
                    artifactId=j["id"],
                    name=j["name"],
                    parts=[
                        dict(
                            mediaType="application/json",
                            data=j["result"]["structuredContent"],
                        )
                    ],
                )
            ]
        n = number(p.get("historyLength", len(j["messages"])), 0, 2**31 - 1)
        if n:
            t["history"] = j["messages"][-n:]
        return t

    def incoming(self, m):
        parts = m["parts"]
        check(
            isinstance(parts, list) and 1 <= len(parts) <= 32,
            "expected message parts",
            -32005,
        )
        values = []
        for part in parts:
            keys = set(part) & {"data", "text", "raw", "url"}
            check(len(keys) == 1, "expected one part representation", -32005)
            kind = keys.pop()
            value = part[kind]
            if kind == "raw":
                blob = base64.b64decode(value, validate=True)
                if part.get("mediaType") == "application/json":
                    value = parse(blob)
                elif part.get("mediaType", "").startswith("text/"):
                    value = blob.decode()
            if kind == "url":
                check(
                    urlsplit(string(value)).scheme in {"http", "https"},
                    "unsupported URI",
                    -32005,
                )
            if (
                kind == "text"
                and isinstance(value, str)
                and value.lstrip().startswith("{")
            ):
                value = parse(value)
            values.append(value)
        first = values[0]
        if isinstance(first, dict) and "name" in first:
            name = string(first["name"])
            args = first.get("arguments", {})
            check(isinstance(args, dict))
            parts = parts[1:]
            values = values[1:]
        else:
            name = string(m.get("metadata", {}).get("tool"))
            args = {}
        check(name in self.catalog, "unknown skill", -32005)
        props = self.catalog[name]["inputSchema"]["properties"]
        args = args.copy()
        for part, v in zip(parts, values):
            key = part.get("metadata", {}).get("field")
            if not key and len(props) == 1:
                key = next(iter(props))
            check(
                key in props and key not in args,
                "map each part to a distinct argument",
                -32005,
            )
            args[key] = v
        return name, normal(args)

    def send(self, o, p):
        m = p["message"]
        mid = string(m["messageId"])
        check(m["role"] == "ROLE_USER" and len(dump(m).encode()) <= 65536)
        cfg = p.get("configuration", {})
        check(type(cfg.get("returnImmediately", False)) is bool)
        number(cfg.get("historyLength", 0), 0, 2**31 - 1)
        modes = cfg.get("acceptedOutputModes", [])
        check(
            not modes or "application/json" in modes,
            "acceptedOutputModes must include application/json",
            -32005,
        )
        key = tag(m)
        with self.lock, self.db:
            seen = self.get(o, "message", mid)
            if seen:
                check(seen["hash"] == key, "reused messageId", -32004)
                return self.job(o, "a2a", seen["task"])
            name, args = self.incoming(m)
            if m.get("taskId"):
                j = self.job(o, "a2a", m["taskId"])
                check(j["state"] == "input_required", "closed task", -32004)
                check(name == j["name"] and m.get("contextId", j["ctx"]) == j["ctx"])
                args = {**j["args"], **args}
                check(not j["review"], "awaiting local review", -32004)
            else:
                j = dict(
                    id=ident(),
                    ctx=string(m.get("contextId") or ident()),
                    kind="a2a",
                    name=name,
                    messages=[],
                )
            check(
                len(j["messages"]) < 32
                and len(dump(j["messages"]).encode()) + len(dump(m).encode()) < 262144,
                "history limit",
            )
            j["messages"].append(m)
            missing = fields(self.catalog[name]["inputSchema"], args)
            j.update(args=args, missing=missing, review=None)
            if not missing and name in self.cfg.review:
                j["review"] = self.review(o, name, args)
                entry = self.get(o, "review", j["review"])
                self.put(o, "review", j["review"], dict(entry, job=j["id"]))
            if cfg.get("taskPushNotificationConfig"):
                self.push(
                    o,
                    "CreateTaskPushNotificationConfig",
                    {**cfg["taskPushNotificationConfig"], "taskId": j["id"]},
                )
            self.put(o, "message", mid, dict(hash=key, task=j["id"]))
            if "created" in j:
                return self.start(o, j)
            return self.create(o, j)

    def watch(self, o, j, p, subscribe):
        yield {"task": self.task(j, p)}
        if j["state"] in TERMINAL or (not subscribe and j["state"] == "input_required"):
            return
        while not self.stop.is_set():
            with self.lock:
                next_j = self.job(o, "a2a", j["id"])
                if next_j == j:
                    self.change.wait(1)
            if next_j == j:
                yield None
                continue
            j = next_j
            body = self.task(j, p)
            common = dict(taskId=j["id"], contextId=j["ctx"])
            for artifact in body.get("artifacts", []):
                yield {
                    "artifactUpdate": dict(common, artifact=artifact, lastChunk=True)
                }
            yield {
                "statusUpdate": dict(
                    common, status=body["status"], metadata=body["metadata"]
                )
            }
            if j["state"] in TERMINAL or (
                not subscribe and j["state"] == "input_required"
            ):
                return

    def a2a(self, o, method, p):
        if method == "GetExtendedAgentCard":
            return self.card(True)
        if method in {"SendMessage", "SendStreamingMessage"}:
            j = self.send(o, p)
            cfg = p.get("configuration", {})
            if method == "SendStreamingMessage":
                return self.watch(o, j, cfg, False)
            with self.lock:
                if not cfg.get("returnImmediately"):
                    while j["state"] == "working":
                        j = self.job(o, "a2a", j["id"])
                        if j["state"] == "working":
                            self.change.wait(1)
            return {"task": self.task(j, cfg)}
        if method == "ListTasks":
            phase = p.get("status")
            since = p.get("statusTimestampAfter")
            if since:
                since = datetime.fromisoformat(since.replace("Z", "+00:00")).timestamp()
            items = []
            for j in self.items(o, "job"):
                if j["kind"] != "a2a" or p.get("contextId", j["ctx"]) != j["ctx"]:
                    continue
                if (
                    since is not None
                    and datetime.fromisoformat(
                        j["updated"].replace("Z", "+00:00")
                    ).timestamp()
                    <= since
                ):
                    continue
                t = self.task(j, {"historyLength": 0, "includeArtifacts": False, **p})
                if not phase or phase == t["status"]["state"]:
                    items.append(t)
            items.sort(key=lambda t: (t["status"]["timestamp"], t["id"]), reverse=True)
            page, token = self.page(o, "tasks", items, p)
            return dict(
                tasks=page,
                nextPageToken=token,
                pageSize=p.get("pageSize", 50),
                totalSize=len(items),
            )
        with self.lock, self.db:
            if method in {
                "CreateTaskPushNotificationConfig",
                "ListTaskPushNotificationConfigs",
                "GetTaskPushNotificationConfig",
                "DeleteTaskPushNotificationConfig",
            }:
                self.job(o, "a2a", p["taskId"])
                return self.push(o, method, p)
            check(
                method in {"GetTask", "CancelTask", "SubscribeToTask"},
                "unknown method",
                -32601,
            )
            j = self.job(o, "a2a", p["id"])
            if method == "SubscribeToTask":
                check(j["state"] not in TERMINAL, "terminal task", -32004)
                return self.watch(o, j, p, True)
            if method == "CancelTask":
                self.cancel(o, j)
            return self.task(j, p)

    def principal(self, auth, tenant, audience):
        check(
            isinstance(tenant, str) and re.fullmatch(r"[\w-]{0,64}", tenant),
            "invalid tenant",
        )
        if not self.cfg.introspect:
            return tag([self.revision, "local", tenant])
        check(
            auth and auth.startswith("Bearer ") and len(auth) < 8192,
            "bearer required",
            401,
        )
        headers = {"Content-Type": "application/x-www-form-urlencoded"}
        if "SDEEP_INTROSPECTION_AUTH" in os.environ:
            headers["Authorization"] = os.environ["SDEEP_INTROSPECTION_AUTH"]
        try:
            claims = parse(
                post(
                    self.cfg.introspect,
                    urlencode({"token": auth[7:]}).encode(),
                    headers,
                    self.tls,
                )
            )
            aud = claims["aud"]
            ok = (
                claims["active"] is True
                and claims["iss"] == self.cfg.issuer
                and claims["exp"] > time.time() >= claims.get("nbf", 0)
            )
            check(
                ok and (aud == audience or isinstance(aud, list) and audience in aud),
                "invalid audience or expired",
                401,
            )
            check(
                "tools" in claims.get("scope", "").split()
                and claims.get("tenant", "") == tenant,
                "scope or tenant denied",
                403,
            )
            return tag(
                [
                    self.revision,
                    claims["iss"],
                    string(claims.get("sub") or claims["client_id"]),
                    tenant,
                ]
            )
        except Fault as err:
            if err.error["code"] in (401, 403):
                raise
            raise Fault("authorization failed", 401) from err
        except Exception as err:
            raise Fault("authorization failed", 401) from err


def rest(path, verb, body, query):
    p = body.copy()
    for key, val in parse_qsl(query, strict_parsing=True):
        check(key not in p)
        if key in ("pageSize", "historyLength"):
            val = int(val)
        if key == "includeArtifacts":
            check(val in ("true", "false"))
            val = val == "true"
        p[key] = val
    if verb == "POST" and path in ("message:send", "message:stream"):
        return ("SendMessage" if path == "message:send" else "SendStreamingMessage"), p
    if verb == "GET" and path == "extendedAgentCard":
        return "GetExtendedAgentCard", p
    if verb == "GET" and path == "tasks":
        return "ListTasks", p
    match = re.fullmatch(
        r"tasks/([a-f0-9]{32})(?::(subscribe|cancel)|/pushNotificationConfigs(?:/([a-f0-9]{32}))?)?",
        path,
    )
    check(match, "unknown route", 404)
    tid, action, cid = match.groups()
    if "/pushNotificationConfigs" in path:
        check(p.get("taskId", tid) == tid)
        p["taskId"] = tid
        if cid:
            check(p.get("id", cid) == cid)
            p["id"] = cid
        op = {
            ("GET", True): "GetTaskPushNotificationConfig",
            ("POST", False): "CreateTaskPushNotificationConfig",
            ("DELETE", True): "DeleteTaskPushNotificationConfig",
            ("GET", False): "ListTaskPushNotificationConfigs",
        }.get((verb, bool(cid)))
    else:
        check(p.get("id", tid) == tid)
        p["id"] = tid
        op = {
            ("GET", None): "GetTask",
            ("POST", "cancel"): "CancelTask",
            ("GET", "subscribe"): "SubscribeToTask",
            ("POST", "subscribe"): "SubscribeToTask",
        }.get((verb, action))
    check(op, "unknown method", 405)
    return op, p


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def header(self, key):
        vals = self.headers.get_all(key, [])
        check(len(vals) <= 1, "duplicate header", 400)
        return vals[0] if vals else ""

    def begin(self, status, mime, n=None):
        self.send_response(status)
        self.send_header("Connection", "close")
        self.send_header("Content-Type", mime)
        self.send_header("Cache-Control", "no-store")
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Referrer-Policy", "no-referrer")
        self.send_header(
            "Content-Security-Policy",
            "default-src 'none'; frame-ancestors 'none'; form-action 'self'",
        )
        if status in (401, 403):
            self.send_header(
                "WWW-Authenticate",
                'Bearer resource_metadata="'
                + self.engine.base
                + "/.well-known/oauth-protected-resource"
                + self.api
                + '", scope="tools"',
            )
        if n is not None:
            self.send_header("Content-Length", str(n))
        self.end_headers()
        self.close_connection = True

    def respond(self, body, status=200, mime="application/json"):
        out = body if isinstance(body, bytes) else dump(body).encode()
        self.begin(status, mime, len(out))
        self.wfile.write(out)

    def review(self, token, data):
        e = self.engine
        with e.lock, e.db:
            found = e.db.execute(
                "SELECT owner,data FROM entries WHERE kind='review' AND id=?", (token,)
            ).fetchone()
            check(found, "expired review", 404)
            o, raw = found
            row = json.loads(raw)
            check(
                row["expires"] > millis() and not row["accepted"], "review expired", 410
            )
            if self.command == "GET":
                desc = html.escape(
                    json.dumps(dict(tool=row["name"], arguments=row["args"]), indent=2)
                )
                page = (
                    "<title>Superdeep review</title><h1>Review tool call</h1><pre>"
                    + desc
                    + '</pre><form method="post"><label>Operator code <input type="password" name="code" required></label><button>Approve once</button></form>'
                )
                return self.respond(page.encode(), mime="text/html; charset=utf-8")
            check(
                self.command == "POST" and self.header("Origin") == e.base,
                "review requires same origin",
                403,
            )
            code = dict(parse_qsl(data.decode())).get("code", "")
            check(
                secrets.compare_digest(code.encode(), e.review_code.encode()),
                "operator approval required",
                403,
            )
            if "job" in row:
                job = e.job(o, "a2a", row["job"])
                check(job["state"] == "input_required" and job["review"] == token)
                job["review"] = None
                e.remove(o, "review", token)
                e.start(o, job)
            else:
                e.put(o, "review", token, dict(row, accepted=True))
        self.respond(b"Approved. Return to the client.", mime="text/plain")

    def handle_call(self):
        self.connection.settimeout(10)
        self.close_connection = True
        self.engine = e = self.server.engine
        self.api = "/mcp" if self.path.startswith("/mcp") else "/a2a"
        self.isrpc = False
        self.rid = None
        try:
            self.route(e)
        except (ConnectionError, TimeoutError):
            pass
        except Fault as exc:
            self.failure(exc)
        except (
            KeyError,
            AttributeError,
            TypeError,
            ValueError,
            OverflowError,
            RecursionError,
        ):
            self.failure(Fault("invalid parameters"))
        except Exception as exc:
            print("Gateway error", type(exc).__name__, file=sys.stderr)
            self.failure(Fault("internal error", -32603))

    do_POST = do_GET = do_DELETE = handle_call

    def failure(self, exc):
        err = exc.error
        code = err["code"]
        if self.isrpc and code < 0:
            return self.respond({"jsonrpc": "2.0", "id": self.rid, "error": err})
        status = (
            code
            if code > 0
            else {-32001: 404, -32603: 500, -32024: 403, -32025: 429}.get(code, 400)
        )
        self.respond(
            {"type": "about:blank", "status": status, "title": err["message"]},
            status,
            "application/problem+json",
        )

    def route(self, e):
        check(
            "http://" + self.header("Host") == e.base
            and self.header("Origin") in ("", e.base),
            "untrusted origin",
            403,
        )
        check(not self.header("Transfer-Encoding"), "unsupported framing", 400)
        n = number(int(self.header("Content-Length") or 0), 0, LIMIT)
        raw = self.rfile.read(n)
        check(
            len(raw) == n and (self.command == "POST" or n == 0), "unexpected body", 400
        )
        u = urlsplit(self.path)
        path = u.path
        if path.startswith("/review/"):
            return self.review(path[8:], raw)
        if self.command == "GET" and path == "/.well-known/agent-card.json":
            return self.respond(e.card())
        if self.command == "GET" and path in (
            "/.well-known/oauth-protected-resource/mcp",
            "/.well-known/oauth-protected-resource/a2a",
        ):
            check(e.cfg.issuer, "not configured", 404)
            return self.respond(
                dict(
                    resource=e.base + "/" + path.split("/")[-1],
                    authorization_servers=[e.cfg.issuer],
                    scopes_supported=["tools"],
                    bearer_methods_supported=["header"],
                )
            )
        if raw:
            check(
                self.header("Content-Type").split(";")[0].strip().lower()
                == "application/json",
                "expected JSON",
                415,
            )
        body = parse(raw) if raw else {}
        check(isinstance(body, dict))
        if path == "/schemas" and self.command == "GET":
            e.principal(self.header("Authorization"), "", e.base + "/a2a")
            return self.respond(list(e.catalog.values()))
        mcp = path == "/mcp"
        isrpc = path in ("/mcp", "/a2a")
        if isrpc:
            check(self.command == "POST", "POST required", 405)
            method = string(body["method"])
            self.rid = i = body.get("id")
            check(
                body["jsonrpc"] == "2.0"
                and type(i) in (str, int)
                and not ({"result", "error"} & body.keys()),
                "bad request",
                400,
            )
            p = body.get("params", {})
            check(isinstance(p, dict))
        else:
            check(path.startswith("/a2a/"), "unknown path", 404)
            route = path[5:]
            tenant = ""
            if "/" in route and not route.startswith("tasks/"):
                tenant, route = route.split("/", 1)
            method, p = rest(route, self.command, body, u.query)
            if tenant:
                check(p.get("tenant", tenant) == tenant)
                p["tenant"] = tenant
        if mcp:
            check(
                self.header("Mcp-Method") == method
                and self.header("MCP-Protocol-Version") == VERSION
                and p.get("_meta", {}).get(K + "protocolVersion") == VERSION
                and not self.header("Mcp-Session-Id"),
                "MCP header mismatch",
                400,
            )
            name = (
                p.get("uri")
                if method in ("resources/read", "skills/get")
                else p.get("name")
                if method in ("tools/call", "prompts/get")
                or method.startswith("events/")
                and method != "events/list"
                else None
            )
            if name is not None:
                check(self.header("Mcp-Name") == name, "Mcp-Name mismatch", 400)
        else:
            check(self.header("A2A-Version") == "1.0", "unsupported A2A version", 400)
        o = e.principal(
            self.header("Authorization"), p.get("tenant", ""), e.base + self.api
        )
        self.isrpc = isrpc
        result = e.mcp(o, method, p, i) if mcp else e.a2a(o, method, p)
        if isinstance(result, dict):
            if not isrpc and method == "DeleteTaskPushNotificationConfig":
                return self.respond(b"", 204)
            return self.respond(rpc(i, result) if isrpc else result)
        self.begin(200, "text/event-stream")
        try:
            for event in result:
                msg = event if mcp or not isrpc else rpc(i, event)
                self.wfile.write(
                    b": keepalive\n\n"
                    if event is None
                    else ("data: " + dump(msg) + "\n\n").encode()
                )
                self.wfile.flush()
        except (OSError, Fault):
            return
        finally:
            result.close()


def grpc_start(e, port):
    import grpc
    from a2a.types import a2a_pb2 as pb
    from a2a.types import a2a_pb2_grpc as service
    from google.protobuf import json_format, message_factory

    class Bindings(service.A2AServiceServicer):
        pass

    def handler(descriptor):
        cls = message_factory.GetMessageClass(descriptor.output_type)

        def invoke(self, req, ctx):
            md = dict(ctx.invocation_metadata())
            params = json_format.MessageToDict(req)
            owner = e.principal(
                md.get("authorization"), params.get("tenant", ""), e.base + "/a2a"
            )
            return e.a2a(owner, descriptor.name, params)

        def abort(ctx, err):
            code = err.error["code"] if isinstance(err, Fault) else -32602
            status = {
                401: grpc.StatusCode.UNAUTHENTICATED,
                403: grpc.StatusCode.PERMISSION_DENIED,
                -32001: grpc.StatusCode.NOT_FOUND,
                -32002: grpc.StatusCode.FAILED_PRECONDITION,
                -32003: grpc.StatusCode.UNIMPLEMENTED,
                -32004: grpc.StatusCode.FAILED_PRECONDITION,
                -32603: grpc.StatusCode.INTERNAL,
            }.get(code, grpc.StatusCode.INVALID_ARGUMENT)
            ctx.abort(
                status, str(err) if isinstance(err, Fault) else "invalid parameters"
            )

        def single(self, req, ctx):
            try:
                return json_format.ParseDict(invoke(self, req, ctx), cls())
            except Exception as err:
                abort(ctx, err)

        def stream(self, req, ctx):
            try:
                for value in invoke(self, req, ctx):
                    if not ctx.is_active():
                        break
                    if value:
                        yield json_format.ParseDict(value, cls())
            except Exception as err:
                abort(ctx, err)

        return stream if descriptor.server_streaming else single

    for d in pb.DESCRIPTOR.services_by_name["A2AService"].methods:
        setattr(Bindings, d.name, handler(d))
    server = grpc.server(
        ThreadPoolExecutor(max_workers=16),
        options=[("grpc.max_receive_message_length", LIMIT)],
    )
    service.add_A2AServiceServicer_to_server(Bindings(), server)
    actual = server.add_insecure_port("127.0.0.1:" + str(port))
    check(actual, "cannot bind gRPC")
    server.start()
    e.grpc = "127.0.0.1:" + str(actual)
    return server


def main():
    import fcntl

    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--tool", type=Path, default=Path("./tool"))
    p.add_argument("--state", type=Path, default=Path(".superdeep-jobs/gateway"))
    p.add_argument("--port", type=int, default=0)
    p.add_argument("--grpc-port", type=int)
    p.add_argument("--workers", type=int, default=4)
    p.add_argument("--timeout", type=int, default=60)
    p.add_argument("--ttl", type=int, default=3600)
    p.add_argument("--page", type=int, default=50)
    p.add_argument("--callback", action="append", default=[])
    p.add_argument("--review", action="append", default=[])
    p.add_argument("--ca")
    p.add_argument("--issuer")
    p.add_argument("--introspect")
    args = p.parse_args()
    number(args.workers, 1, 16)
    number(args.page, 1, 100)
    number(args.timeout, 1, 3600)
    number(args.ttl, 1, 604800)
    os.umask(0o077)
    args.state.mkdir(mode=0o700, parents=True, exist_ok=True)
    guard = os.open(args.state, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    fcntl.flock(guard, fcntl.LOCK_EX | fcntl.LOCK_NB)
    engine = Engine(args)
    engine.review_code = ident()
    if args.review:
        print(
            "Local operator approval code",
            engine.review_code,
            file=sys.stderr,
            flush=True,
        )
    with ThreadingHTTPServer(("127.0.0.1", args.port), Handler) as httpd:
        httpd.engine = engine
        engine.base = "http://127.0.0.1:" + str(httpd.server_port)
        grpc = (
            grpc_start(engine, args.grpc_port) if args.grpc_port is not None else None
        )
        print(engine.base, flush=True)
        httpd.timeout = 1
        last = 0
        try:
            while True:
                httpd.handle_request()
                if time.monotonic() - last >= 1:
                    engine.prune()
                    last = time.monotonic()
        except KeyboardInterrupt:
            pass
        finally:
            engine.stop.set()
            if grpc:
                grpc.stop(0)
            engine.workers.shutdown(wait=True, cancel_futures=True)
            os.close(guard)


if __name__ == "__main__":
    main()
