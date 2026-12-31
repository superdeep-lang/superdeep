"""Use the generated binding for a whole batch and catch malformed input."""
from array import array
import sys

import accel
from common import run


def summarize(payload):
    counters = array("q", [0]) * 4
    accel.summarize(payload, counters)
    return tuple(counters)


if __name__ == "__main__":
    if sys.argv[1:2] == ["--demo-recovery"]:
        del sys.argv[1]
        try:
            summarize(b'{"path":')
        except RuntimeError as exc:
            print(f"Rejected test batch: {exc}. Retrying with supplied data.", file=sys.stderr)
        else:
            raise AssertionError("accepted a truncated record")
    run(summarize)
