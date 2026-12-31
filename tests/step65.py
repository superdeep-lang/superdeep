"""Long-lived direct tasks at two depths, with a parent returning early."""
import argparse
import json
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile

from step61 import run

SOURCE = """
import std.time

struct Record { token:str, index:int }

async fn fresh(token:str, index:int) -> Record {
    await time.async_sleep_ms(0)
    return Record(token + to_str(index), index)
}

async fn later(saved: Record, i:int) {
    await time.async_sleep_ms(1)
    assert(saved.index == i and saved.token == "owner-" + to_str(i))
}

async fn connection(origin: Record) {
    let keep = buffer(64, origin.token)
    var series = Vec[Record]()
    var i = 0
    while i < 2048 {
        let data = buffer(16384, i)
        let label = await fresh(origin.token, i)
        if i % 32 == 0 { push(inout series, label) }
        if i % 32 == 1 { spawn later(label, i) }
        if i % 32 == 5 { async_join() }
        assert(data[16383] == i and keep[0] == "owner-")
        i += 1
    }
    for j in 0..64 {
        assert(series[j].token == "owner-" + to_str(j*32))
    }
    spawn later(series[63], 2016)
}

async fn dispatch(origin: Record) {
    let permanent = Record(origin.token + "-", origin.index)
    spawn connection(permanent)
}

async fn main() {
    let origin = Record("own" + "er", 1)
    if arg(0) == "nested" {
        spawn dispatch(origin)
    } else {
        spawn connection(Record(origin.token + "-", origin.index))
    }
    async_join()
    assert(origin.token == "owner")
    println("pressure OK")
    flush()
    await time.async_sleep_ms(30)
}
"""


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--previous", type=Path)
    a = parser.parse_args()
    if sys.platform != "linux" or not __debug__:
        sys.exit("Requires Linux with assertions enabled")
    with tempfile.TemporaryDirectory() as d:
        src, exe = Path(d)/"main.sd", Path(d)/"pressure"
        src.write_text(SOURCE)
        for side, compiler in (("previous", a.previous), ("current", a.compiler)):
            if not compiler:
                continue
            info = json.loads(sp.check_output([compiler, "build", src, "--fast", "--strict-native",
                                              "--no-cache", "--json", "-o", exe], timeout=120))
            assert info["backend"] == "native" and info["fallback"] is None
            for mode in ("spawn", "nested"):
                peak = run(exe, mode)
                print(side, mode, "sampled high-water KiB", peak, flush=True)
                if side == "current" and os.getenv("KIND") not in ("address", "thread"):
                    assert 0 < peak < 65536, peak
