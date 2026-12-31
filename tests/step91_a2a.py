"""Optional independent A2A SDK interop against the generated starter."""

import argparse
import asyncio
import subprocess
import sys
import tempfile
import httpx
from pathlib import Path
from a2a.client import A2ACardResolver
from a2a.client.transports.jsonrpc import JsonRpcTransport
from a2a.client.transports.rest import RestTransport
from a2a.types import (
    SendMessageRequest,
    GetTaskRequest,
    ListTasksRequest,
    CancelTaskRequest,
    SubscribeToTaskRequest,
    TaskState,
)
from google.protobuf.json_format import ParseDict, MessageToDict


def request(mid, args):
    return ParseDict(
        dict(
            message=dict(
                messageId=mid,
                role="ROLE_USER",
                parts=[dict(data=dict(name="quota", arguments=args))],
            )
        ),
        SendMessageRequest(),
    )


async def run(url):
    async with httpx.AsyncClient(
        trust_env=False, timeout=5, headers={"A2A-Version": "1.0"}
    ) as peer:
        card = await A2ACardResolver(peer, url).get_agent_card()
        assert [x.id for x in card.skills] == ["quota", "greet"]
        assert card.capabilities.streaming and not card.capabilities.push_notifications
        assert [i.protocol_binding for i in card.supported_interfaces] == [
            "JSONRPC",
            "HTTP+JSON",
        ]
        print(
            "Agent Card resolved",
            [
                (i.protocol_binding, i.protocol_version)
                for i in card.supported_interfaces
            ],
        )
        for i, cls in zip(
            card.supported_interfaces, [JsonRpcTransport, RestTransport], strict=True
        ):
            assert i.url == url + "/a2a" and i.protocol_version == "1.0"
            t = cls(peer, card, i.url, is_shared_httpx=True)
            x = request("sample-" + i.protocol_binding, {"requested": 111})
            job = (await t.send_message(x)).task
            assert job.status.state == TaskState.TASK_STATE_COMPLETED, job
            assert MessageToDict(job.artifacts[0].parts[0])["data"] == {"value": 100}
            assert (await t.send_message(x)).task.id == job.id
            assert (await t.get_task(GetTaskRequest(id=job.id))).id == job.id
            listing = await t.list_tasks(
                ListTasksRequest(context_id=job.context_id, include_artifacts=True)
            )
            assert len(listing.tasks) == 1 and listing.tasks[0].id == job.id
            pending = (
                await t.send_message(request("missing-" + i.protocol_binding, {}))
            ).task
            assert pending.status.state == TaskState.TASK_STATE_INPUT_REQUIRED
            watch = t.subscribe(SubscribeToTaskRequest(id=pending.id))
            first = await watch.__anext__()
            assert (
                first.task.id == pending.id
                and first.task.status.state == TaskState.TASK_STATE_INPUT_REQUIRED
            )
            stopped = await t.cancel_task(CancelTaskRequest(id=pending.id))
            assert stopped.status.state == TaskState.TASK_STATE_CANCELED
            changes = [u async for u in watch]
            assert (
                len(changes) == 1
                and changes[0].status_update.status.state
                == TaskState.TASK_STATE_CANCELED
            )
            delayed = request("now-" + i.protocol_binding, {"requested": 22})
            delayed.configuration.return_immediately = True
            working = (await t.send_message(delayed)).task
            assert working.status.state == TaskState.TASK_STATE_WORKING
            # The companion keeps serving requests while the job is in flight.
            for _ in range(100 if args.gateway else 1):
                current = await t.get_task(GetTaskRequest(id=working.id))
                if current.status.state != TaskState.TASK_STATE_WORKING:
                    break
                await asyncio.sleep(0.03)
            assert current.status.state == TaskState.TASK_STATE_COMPLETED
            stream = request("stream-" + i.protocol_binding, {"requested": 42})
            events = [e async for e in t.send_message_streaming(stream)]
            assert (
                len(events) == 3
                and events[0].task.status.state == TaskState.TASK_STATE_WORKING
            )
            assert MessageToDict(events[1].artifact_update.artifact.parts[0])[
                "data"
            ] == {"value": 42}
            assert (
                events[-1].status_update.status.state == TaskState.TASK_STATE_COMPLETED
            )
            print(
                cls.__name__,
                "passed nonblocking response, send stream and concurrent task subscription",
            )
            print(
                cls.__name__,
                "passed send, artifact, duplicate, get, list, input required and cancel",
            )


if not __debug__:
    raise RuntimeError("enable assertions")
parser = argparse.ArgumentParser()
parser.add_argument("tool", type=Path)
parser.add_argument("--gateway", type=Path)
args = parser.parse_args()
with tempfile.TemporaryDirectory() as d:
    app = subprocess.Popen(
        [sys.executable, "-B", args.gateway.resolve(), "--tool", args.tool.resolve()]
        if args.gateway
        else [args.tool.resolve(), "serve"],
        cwd=d,
        stdout=subprocess.PIPE,
        text=True,
    )
    try:
        url = app.stdout.readline().strip()
        assert url.startswith("http://127.0.0.1:")
        asyncio.run(run(url))
    finally:
        app.terminate()
        app.wait(timeout=5)
