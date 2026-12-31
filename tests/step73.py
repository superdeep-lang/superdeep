"""Reject invalid joins and ensure that every post-handshake ns is assigned once."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]/"bench"))
from step73 import SERVER, join, split


def reject(fn, *args):
    try:
        fn(*args)
    except RuntimeError:
        return
    raise AssertionError("accepted an invalid timeline")


# Two probes precede the timed requests. Responses complete out of order.
def server(key, t):
    return SERVER.pack(key, t+2, t+6, t+10, t+15, t+20, t+23, t+24, t+25, 12, 4, 1, 1)


def client(key, t):
    return [key, t, t+12, t+14, t+34, t+40]


probes = server(11, 0)*2
clients = [client(1, 100), client(2, 98), client(1, 200)]
log = probes + server(2, 98) + server(1, 100) + server(1, 200)
rows = join(clients, log)
assert rows[0] == rows[1] == rows[2]
row = rows[0]
assert split(row) == ([0, 3, 5, 3, 1, 1, 9, 6], [8, 4, 1, 1])
assert split([5, *row[1:]])[0][:2] == [5, 5]  # client finishes first
assert split([21, 22, *row[2:]])[0][:4] == [0, 0, 0, 2]  # server finishes first
reject(join, clients, log[:-1])
reject(join, clients, log + server(3, 400))
reject(join, [client(1, 100), client(1, 120)], probes + server(1, 100)*2)
reject(join, [client(2, 100)], probes + server(1, 100))
for index, bad in [(3, 1), (6, 0), (6, 16), (8, 24), (11, 36), (13, 13), (15, -1), (15, True)]:
    reject(split, [*row[:index], bad, *row[index+1:]])
print("Clock clipping, port reuse, response reordering and invalid timeline controls passed")
