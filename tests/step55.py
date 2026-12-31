"""Exercise native async frames and socket providers with independent clients."""
from pathlib import Path
import runpy
import subprocess as sp
import sys
import tempfile


if __name__ == "__main__":
    compiler = Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory() as d:
        work = Path(d)
        def build(src):
            exe = work/Path(src).stem
            sp.run([compiler, "build", src, "--fast", "--strict-native", "--no-cache",
                    "-o", exe], timeout=120, check=True)
            return exe

        def output(src):
            return sp.check_output([build(src)], timeout=30)

        assert output("tests/step18.sd") == b"joined\nasync OK\n"
        assert sorted(map(int, output("bench/step18/fanout.sd").splitlines())) == list(range(10000))
        sp.run([sys.executable, "-B", "tests/http_json.py", build("examples/http_json.sd")],
               timeout=45, check=True)
        sp.run([sys.executable, "-B", "tests/async18.py", build("tests/async_tcp.sd"),
                build("examples/http_async.sd")], check=True, timeout=95)
        runpy.run_path("tests/step33.py")["server"](build("bench/step33/https.sd"), work)
        print("Native joins, cancellation, fanout, TCP, HTTP and TLS passed")
