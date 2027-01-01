"""POSIX caller-side cancellation and deadline checks for all JSON commands."""
import json
import os
from pathlib import Path
import signal
import subprocess as sp
import sys
import tempfile

sd = Path(sys.argv[1]).resolve()
commands = json.loads(sp.check_output([sd, "describe", "--json"]))["machine_commands"]
assert len(commands) == len(set(commands)) == 9 and "doctor" in commands


def blocked(root, command, sig):
    # Simulate a caller which stopped draining output. A full pipe keeps even
    # the fastest command alive until cancellation without racing a small file.
    reader, writer = os.pipe()
    try:
        os.set_blocking(writer, False)
        size = 0
        while True:
            try:
                size += os.write(writer, b"x"*4096)
            except BlockingIOError:
                break
        assert size >= 4096
        os.set_blocking(writer, True)
        args = [] if command == "doctor" else ["main.sd"]
        with sp.Popen([sd, command, *args, "--json"], cwd=root, start_new_session=True,
                      stdout=writer, stderr=sp.PIPE) as process:
            try:
                try:
                    process.wait(timeout=.5)
                except sp.TimeoutExpired:
                    os.killpg(process.pid, sig)
                    status = process.wait(timeout=5)
                    assert status == -sig, (command, status)
                    print(command, sig.name, "incomplete", status)
                else:
                    raise AssertionError((command, process.returncode, process.stderr.read(512)))
            finally:
                if process.poll() is None:
                    os.killpg(process.pid, signal.SIGKILL)
        os.set_blocking(reader, False)
        assert os.read(reader, size+1) == b"x"*size
    finally:
        os.close(writer)
        os.close(reader)


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    os.mkfifo(root/"waiting.sd")
    (root/"main.sd").write_text("fn main() {}\nfn test_a() {}\nfn bench_a() {}\n")
    for command in commands:
        rejected = sp.run([sd, command, "waiting.sd", "--json"], cwd=root, capture_output=True, timeout=10)
        assert rejected.returncode != 0 and not json.loads(rejected.stdout or rejected.stderr).get("ok")
        for sig in (signal.SIGINT, signal.SIGTERM):
            blocked(root, command, sig)
