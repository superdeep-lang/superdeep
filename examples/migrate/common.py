"""The batch input and report format stay in Python."""
import json
from pathlib import Path
import sys


def run(summarize):
    if len(sys.argv) != 2:
        raise SystemExit("usage: pipeline_{py,sdeep}.py FILE|-")
    path = sys.argv[1]
    payload = sys.stdin.buffer.read() if path == "-" else Path(path).read_bytes()
    try:
        events, selected, errors, score = summarize(payload)
    except (ValueError, RuntimeError) as exc:
        print(exc, file=sys.stderr)
        raise SystemExit(2) from None
    print(json.dumps(dict(events=events, selected=selected, errors=errors, score=score),
                     separators=(",", ":")))
