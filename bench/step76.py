"""Partition time samples and reject inconsistent or incomplete records."""
from collections import defaultdict, deque
from struct import Struct
from step31 import require

RECORD = Struct("=12q")


def join(clients, data):
    require(len(data) == RECORD.size*(len(clients)+2), "record count")
    pending, last = defaultdict(deque), {}
    for key, *row in RECORD.iter_unpack(data[2*RECORD.size:]):
        pending[key].append(row)
    rows = []
    for key, start, est, posted, headers, end, first in sorted(clients, key=lambda c: c[1]):
        require(start > last.get(key, 0) and pending[key], "missing or overlapping request")
        last[key] = end
        wait, poll, wake, stamp, error, resume, finish, send, sent, early, final = pending[key].popleft()
        clocks = (est, posted, headers, end, first, wait, poll, wake, resume, finish, send, sent)
        # A missing or ambiguous wall-clock timestamp must not drop the request.
        rows.append([*(t-start if t else 0 for t in clocks), stamp-start if stamp else None,
                     error, early, final])
    require(not any(pending.values()), "extra record")
    return rows


def split(row):
    est, posted, headers, end, first, wait, poll, wake, resume, finish, send, sent, stamp, err, early, final = row
    require(all(type(x) is int and x >= 0 for x in row[:12]+row[13:]) and
            (stamp is None or type(stamp) is int) and 0 < est <= posted <= first <= headers <= end and
            0 < resume <= finish <= send <= first and sent >= send and final > 0 and
            (0 < wait <= poll <= wake <= resume or wait == poll == wake == 0), "bad clocks")
    # The client can consume bytes before the server returns from send().
    points = [est, *(max(est, v) for v in (poll, wake, resume, finish, send, min(sent, first))),
              first, headers, end]
    parts = [b-a for a, b in zip(points, points[1:])]
    require(sum(parts) == end-est and min(parts) >= 0, "invalid partition")
    queued = None
    if stamp is not None and 0 < stamp <= wake and err <= 2000:
        queued = (max(0, poll-max(stamp, est)), max(0, wake-max(poll, stamp, est)))
    return parts, queued
