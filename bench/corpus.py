"""Reproduce Blood v0.0.25 cli_gen_log. See BLOOD-LICENSE.txt and bench/README.md."""

from hashlib import sha256
from pathlib import Path

DIGEST = "5cd8bb327d8124c941add4ff761722957628528ea7ac02b142b62b2ff62663a4"


def generate():
    labels = ["ERROR", "WARN", "DEBUG"] + ["INFO"] * 17
    words = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu".split()
    x, y = 7, 11
    for i in range(500_000):
        x, y = (251 * x + 11) % 32749, (241 * y + 7) % 32719
        r = x * 32719 + y
        stamp = f"2026-12-10T12:{i // 60 % 60:02}:{i % 60:02}Z"
        attrs = f"level={labels[r % 20]} svc=svc-{r % 32:02} host=node-{r % 128:03}"
        trace = f"req={i:07} ms={1 + r % 900:03} trace={r:08x} msg={words[r % 12]}"
        tag = " NEEDLE_A" if i % 997 == 0 else ""
        yield f"{stamp} {attrs} {trace}{tag}\n".encode("ascii")


def prepare(folder: Path):
    path = folder / "log50m.txt"
    if not path.exists():
        with path.open("xb") as f:
            f.writelines(generate())
    if sha256(path.read_bytes()).hexdigest() != DIGEST:
        raise ValueError(f"unexpected log50m digest: {path}")
    return path
