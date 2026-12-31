"""A service group has an exact accept count even across worker shutdown."""
import concurrent.futures
from pathlib import Path
import socket
import subprocess as sp
import sys
import tempfile

from step23 import port_of

SOURCE = """
import std.net

async fn worker(listener:int, mode:int) {
    if mode == 0 { return }
    while true {
        let req = await net.async_accept(listener, 12000)
        if is_Err(req) { break }
        let fd = as_Ok(req)
        assert(as_Ok(await net.async_write(fd, "ok", 5000)) == 2)
        net.close(fd)
    }
}
async fn main() {
    let host = arg(0)
    let group = as_Ok(net.listen_shared(host,0))
    println(as_Ok(net.port(group)))
    flush()
    let n = serve_on(worker, group, parse_int(arg(1)), parse_int(arg(2)), parse_int(arg(3)))
    net.close(group)
    println(n)
}
"""


def exercise(binary, host, total, workers):
    with sp.Popen([binary, host, str(max(total, 1)), str(workers), str(int(total != 0))],
                  stdout=sp.PIPE) as proc:
        try:
            port = port_of(proc)

            def connection(_):
                with socket.create_connection((host, port), 10) as sock:
                    assert sock.makefile("rb").read() == b"ok"

            with concurrent.futures.ThreadPoolExecutor(max_workers=12) as pool:
                list(pool.map(connection, range(total)))
            assert proc.wait(timeout=10) == 0
            assert proc.stdout.read() == f"{total}\n".encode()
        finally:
            if proc.poll() is None:
                proc.kill()


if __name__ == "__main__":
    if not __debug__:
        sys.exit("Enable assertions")
    with tempfile.TemporaryDirectory() as d:
        src, exe = Path(d)/"server.sd", Path(d)/"server"
        src.write_text(SOURCE)
        for flags in (["--fast", "--strict-native"], ["--release"]):
            sp.run([sys.argv[1], "build", src, *flags, "--no-cache", "-o", exe], check=True, timeout=120)
            for n, workers in ((0, 4), (1, 8), (257, 1), (769, 4)):
                exercise(exe, "127.0.0.1", n, workers)
            exercise(exe, "::1", 73, 4)
            print(flags, "exact accept counts and early shutdown passed")
