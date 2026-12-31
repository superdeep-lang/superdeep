"""Differential tests for the direct scoped worker and buffer ABI."""
from pathlib import Path
import subprocess as sp
import sys
import tempfile


def compare(sd, work, src, cases):
    rows = []
    for mode in (["--fast", "--strict-native"], ["--backend=llvm"]):
        exe = work/"test"
        sp.run([sd, "build", src, "--workers", "4", "--no-cache", *mode, "-o", exe],
               check=True, timeout=120)
        output = []
        for args, data in cases:
            run = sp.run([exe, *args], input=data, capture_output=True, timeout=45)
            output.append((run.returncode, run.stdout, run.stderr))
        rows.append(output)
    assert rows[0] == rows[1], (src, [str(row)[:200] for row in rows])
    assert rows[0][0][0] == 0
    print(src, len(cases), "matching cases")
    return rows[0]


if __name__ == "__main__":
    sd = Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder)
        data = root/"data"
        data.write_bytes(b"alpha,3010\nbeta,-\n"*2048)
        compare(sd, root, "examples/records.sd", [([data], b"")])
        compare(sd, root, "examples/histogram.sd", [([], bytes(range(256))*7), ([data], b"")])
        compare(sd, root, "examples/particles.sd", [([], b"")])
        compare(sd, root, "examples/spectral.sd", [([n], b"") for n in ("30", "512")])
        data.write_bytes(b"City;1.0\nOther;-1.5\nCity;-0.5\n")
        compare(sd, root, "apps/sgrep.sd", [(["City", data], b""), (["Unknown", data], b"")])
        compare(sd, root, "apps/onebrc.sd", [([data], b""), (["-"], b"City;11.9\n")])
        probe = root/"probe.sd"
        probe.write_text("""
fn task(i:int, scale:int, inout output:str) {
    arena {
        var a=buffer(128,i)
        a[0] *= scale
        output=to_str(a[0])
        if i % 2 == 0 { return }
    }
}
fn main() {
    var data=buffer(1025,"")
    for j in 1..17 {
        par_for(task,j,inout data)
        for i in 0..len(data) { assert(data[i]==to_str(i*j)) }
    }
    println(data[1024])
}
""")
        assert compare(sd, root, probe, [([], b"")])[0][1] == b"16384\n"
