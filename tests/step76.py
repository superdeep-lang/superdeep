"""Check stream timestamps without relying on a particular kernel or machine speed."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]/"bench"))
from step76 import RECORD, join, split


def reject(fn, *args):
    try:
        fn(*args)
    except RuntimeError:
        return
    raise AssertionError("accepted invalid timing")


def server(port, t):
    return RECORD.pack(port, t+6, t+15, t+20, t+13, 1, t+23, t+26, t+27, t+30, 4, 2)


def client(port, t):
    return [port, t, t+10, t+14, t+38, t+40, t+35]


probes = server(1, 1)*2
samples = [client(1, 200), client(2, 95), client(1, 100)]
log = probes + server(1, 100) + server(2, 95) + server(1, 200)
rows = join(samples, log)
assert rows[0] == rows[1] == rows[2]
row = rows[0]
assert split(row) == ([5, 5, 3, 3, 1, 3, 5, 3, 2], (2, 5))
assert split([*row[:12], 18, *row[13:]])[1] == (0, 2)
# send() can return after the read completes. Never double count overlap.
assert split([*row[:11], 39, *row[12:]])[0][5:7] == [8, 0]
for stamp, error in [(None, 0), (-1, 15), (21, 1), (13, 2001)]:
    parts, queued = split([*row[:12], stamp, error, *row[14:]])
    assert queued is None and sum(parts) == 30
reject(join, samples, log[:-1])
reject(join, [client(1, 100), client(1, 101)], probes + server(1, 100)*2)
reject(join, [client(3, 95)], probes + server(2, 95))
for i, value in [(0, 0), (4, 39), (5, 16), (7, 24), (9, 29), (10, 36), (11, 26), (13, -1), (15, True)]:
    reject(split, [*row[:i], value, *row[i+1:]])
print("Timestamp coverage, clock overlap, bad joins, port reuse and ordering passed")
