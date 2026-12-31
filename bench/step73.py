"""Partition time samples and reject inconsistent or incomplete records."""
from collections import defaultdict, deque
from struct import Struct
from step31 import require

SERVER = Struct("=13q")


def join(clients, log):
    # The two probes finish before the first batch. Reuse of a loopback
    # port must be in chronological order and in disjoint client intervals.
    by_port = defaultdict(deque)
    require(len(log) == SERVER.size*(2+len(clients)), "server record count")
    for key, *server in SERVER.iter_unpack(log[2*SERVER.size:]):
        by_port[key].append(server)
    result = []
    last = {}
    for key, start, *client in sorted(clients, key=lambda row: row[1]):
        require(start > last.get(key, 0), "overlapping port reuse")
        last[key] = client[-1]
        require(by_port[key], "missing server")
        server = by_port[key].popleft()
        stamps = [*client, *server[:8]]
        result.append([*(t-start if t else 0 for t in stamps), *server[8:]])
    require(not any(by_port.values()), "unpaired server")
    return result


def split(row):
    require(len(row) == 16 and all(type(x) is int and x >= 0 for x in row), "clock sample")
    (est, sent, headers, end, begin, wait, wake, resume, accepted, read, write, send,
     total_cpu, final_cpu, read_cpu, write_cpu) = row
    require(0 < est <= sent <= headers <= end and
            0 < begin <= resume <= accepted <= read <= write <= send <= headers and
            (begin <= wait <= wake <= resume or wait == wake == 0 and begin == resume) and
            0 < final_cpu <= total_cpu and min(read_cpu, write_cpu) > 0, "invalid timeline")
    # Client and server proceed concurrently. Clip the server milestones to
    # the post-client interval before differencing. Never add marginal p95s.
    points = [est, *(max(est, t) for t in (wake, resume, accepted, read, write, send)), headers, end]
    phases = [b-a for a, b in zip(points, points[1:])]
    require(min(phases) >= 0 and sum(phases) == end-est, "incomplete partition")
    return phases, [total_cpu-final_cpu, final_cpu, read_cpu, write_cpu]
