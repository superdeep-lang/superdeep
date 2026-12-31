"""Pressure on private reactor heaps. Measure the server, excluding compiler RSS."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import socket
import subprocess as sp
import sys
import tempfile
import threading

from step23 import port_of

SOURCE = """
import std.net
import std.time

struct Note { label:str, number:int }

async fn label(i:int) -> Note {
    await time.async_sleep_ms(0)
    return Note("value-" + to_str(i), i)
}

async fn check_later(note:Note) {
    await time.async_sleep_ms(1)
    assert(note.label == "value-" + to_str(note.number))
}

async fn parent(note:Note) {
    spawn check_later(note)
}

async fn service(listener:int, size:int) {
    let permanent = await label(41)
    var active = 0
    while true {
        let req = await net.async_accept(listener, 15000)
        if is_Err(req) { break }
        let fd = as_Ok(req)
        let slab = buffer(size, fd)
        let note = await label(fd)
        assert(slab[size-1] == fd and permanent.label == "value-41")
        spawn parent(note)
        assert(as_Ok(await net.async_write(fd, permanent.label, 5000)) == 8)
        net.close(fd)
        active += 1
        if active == 8 { async_join() active = 0 }
    }
    async_join()
}

async fn main() {
    if arg(0) == "pool" {
        let listener = as_Ok(net.listen_shared("127.0.0.1",0))
        println(as_Ok(net.port(listener)))
        flush()
        let total = serve_on(service,listener,1024,4,16384)
        net.close(listener)
        assert(total == 1024)
    } else {
        var notes = Vec[Note]()
        let retained = buffer(2048, "anchor-" + arg(0))
        for i in 0..1024 {
            let row = buffer(16384, i)
            let note = await label(i)
            if i % 16 == 0 { push(inout notes,note) }
            if i % 31 == 1 { spawn parent(note) }
            if i % 31 == 3 { async_join() }
            assert(row[i] == i and retained[1024] == "anchor-root")
        }
        async_join()
        assert(len(notes) == 64)
        for j in 0..64 {
            assert(notes[j].label == "value-" + to_str(j*16))
        }
        spawn parent(notes[63])
    }
    println("pressure OK")
    flush()
    await time.async_sleep_ms(30)
}
"""


def run(exe, mode):
    samples = []
    done = threading.Event()
    with sp.Popen([exe, mode], stdout=sp.PIPE) as child:
        def sample():
            while not done.is_set():
                try:
                    for line in Path(f"/proc/{child.pid}/status").read_text().splitlines():
                        if line.startswith("VmHWM:"):
                            samples.append(int(line.split()[1]))
                except (FileNotFoundError, ProcessLookupError):
                    break
                done.wait(.005)
        thread = threading.Thread(target=sample)
        thread.start()
        try:
            if mode == "pool":
                port = port_of(child)

                def connect(_):
                    with socket.create_connection(("127.0.0.1", port), 15) as sock:
                        with sock.makefile("rb") as f:
                            assert f.read() == b"value-41"
                with ThreadPoolExecutor(max_workers=8) as pool:
                    list(pool.map(connect, range(1024)))
            assert child.wait(timeout=45) == 0
            assert child.stdout.read() == b"pressure OK\n"
        finally:
            done.set()
            thread.join()
            if child.poll() is None:
                child.kill()
    return max(samples)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--previous", type=Path)
    opts = parser.parse_args()
    if not __debug__ or sys.platform != "linux":
        sys.exit("Requires Linux with assertions enabled")
    with tempfile.TemporaryDirectory() as folder:
        work = Path(folder)
        src, exe = work/"main.sd", work/"server"
        src.write_text(SOURCE)
        flags = ["--fast", "--strict-native"]
        cases = [("direct", opts.compiler, flags), ("release", opts.compiler, ["--release"])]
        if opts.previous:
            cases.insert(0, ("previous", opts.previous, flags))
        for name, compiler, options in cases:
            report = json.loads(sp.check_output([compiler, "build", src, "--json", "--no-cache",
                                                 *options, "-o", exe], timeout=120))
            assert report["backend"] == ("llvm" if name == "release" else "native")
            for mode in ("root", "pool"):
                peak = run(exe, mode)
                print(name, mode, "sampled high-water KiB", peak, flush=True)
                # Both fixtures allocate at least 128 MiB of temporary arrays.
                # Keep sanitizer quarantine costs out of the memory budget.
                if name == "direct" and os.getenv("KIND") not in ("address", "thread"):
                    assert 0 < peak < 65536, peak
