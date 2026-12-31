"""A busy worker cannot strand a new connection in its private queue on Linux."""
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import socket
import subprocess as sp
import sys
import tempfile

from step23 import port_of

SOURCE = """
import std.net

async fn worker(listener:int, ignored:int) {
    assert(is_Err(net.close(listener)))
    while true {
        let accepted = await net.async_accept(listener, 15000)
        if is_Err(accepted) { break }
        let fd = as_Ok(accepted)
        assert(as_Ok(await net.async_write(fd, "!", 5000)) == 1)
        let read = as_Ok(await net.async_read(fd, 1, 15000))
        assert(len(read) == 1)
        assert(as_Ok(await net.async_write(fd, read, 5000)) == 1)
        assert(as_Ok(net.close(fd)))
    }
}
async fn main() {
    let plain = as_Ok(net.listen(arg(0),0))
    assert(serve_on(worker, plain, 1, 2, 0) == -1)
    assert(as_Ok(net.close(plain)))
    let group = as_Ok(net.listen_shared(arg(0),0))
    let port = as_Ok(net.port(group))
    println(port)
    flush()
    let count = serve_on(worker, group, 65, 2, 0)
    assert(as_Ok(net.port(group)) == port)
    assert(as_Ok(net.close(group)))
    println(count)
}
"""


def exercise(binary, host):
    with sp.Popen([binary, host], stdout=sp.PIPE) as proc:
        try:
            addr = (host, port_of(proc))

            def exchange(index):
                with socket.create_connection(addr, 5) as client:
                    assert client.recv(1) == b"!"
                    token = bytes([index])
                    client.sendall(token)
                    assert client.recv(2) == token and client.recv(1) == b""

            # Keep one of the two workers in its read until the entire
            # second wave has drained through the other worker.
            with socket.create_connection(addr, 5) as first:
                assert first.recv(1) == b"!"
                with ThreadPoolExecutor(max_workers=8) as pool:
                    list(pool.map(exchange, range(64)))
                first.sendall(b"x")
                assert first.recv(1) == b"x" and first.recv(1) == b""
            assert proc.wait(timeout=10) == 0 and proc.stdout.read() == b"65\n"
        finally:
            if proc.poll() is None:
                proc.kill()


if __name__ == "__main__":
    if not __debug__ or sys.platform != "linux":
        sys.exit("Linux and assertions required")
    with tempfile.TemporaryDirectory() as tmp:
        src, binary = Path(tmp)/"busy.sd", Path(tmp)/"pool"
        src.write_text(SOURCE)
        for flags in (["--fast", "--strict-native"], ["--release"]):
            sp.run([sys.argv[1], "build", src, *flags, "--no-cache", "-o", binary],
                   check=True, timeout=120)
            for host in ("127.0.0.1", "::1"):
                exercise(binary, host)
                print(flags, host, "busy peer, backlog, borrowed listener and drain passed")
