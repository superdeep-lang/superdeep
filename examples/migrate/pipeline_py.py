"""Reference implementation using only the Python standard library."""
import io
import json
import re
from common import run

ROUTE = re.compile(r"^/api/(orders|payments)/[0-9]+$")


def summarize(payload):
    events = selected = errors = score = 0
    for events, line in enumerate(io.BytesIO(payload), 1):
        try:
            record = json.loads(line)
            path = record["path"]
            code = record["status"]
            ms = record["latency_ms"]
            if (not isinstance(path, str) or type(code) is not int or not 100 <= code <= 599
                    or type(ms) not in (float, int) or not 0 <= ms <= 86_400_000):
                raise ValueError
        except (ValueError, KeyError, TypeError):
            raise ValueError(f"invalid event on line {events}") from None
        if ROUTE.match(path):
            selected += 1
            errors += code >= 500
            score += 1 + 2 * (ms >= 200) + 5 * (code >= 500)
    return events, selected, errors, score


if __name__ == "__main__":
    run(summarize)
