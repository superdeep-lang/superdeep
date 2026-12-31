"""Independent controls. All browser commands, assertions and PNG work live in .sd."""
import argparse
import hashlib
import json
from pathlib import Path
import select
import shutil
import socket
import subprocess as sp
import tempfile
import time
from urllib.parse import urlparse

ROOT = Path(__file__).resolve().parents[1]
APP = Path("examples/browser")
SUITE = Path("tests/step27.sd")
ABANDON = Path("tests/step27_timeout.sd")
PINS = {Path(path): sha for sha, path in
        (line.split() for line in (ROOT / "tests/step27.sha256").read_text().splitlines())}


def sha(path):
    return hashlib.sha256((ROOT / path).read_bytes()).hexdigest()


def run(*args, fail=False):
    r = sp.run(args, cwd=ROOT, capture_output=True, timeout=120)
    assert (r.returncode != 0) == fail, (args, r.returncode, r.stderr[:900], r.stdout[:500])
    return r.stdout


def core(c, work):
    for path, digest in PINS.items():
        assert sha(path) == digest, f"reviewed input changed: {path}"
    modules = ["ui", "webdriver", "visual", "adapter", "process"]
    for name in modules:
        d = json.loads(run(c, "verify", f"std/{name}.sd", "--json"))
        assert d["ok"] and d["obligations"] and all(o["discharged"] for o in d["obligations"]), name
    for source in [SUITE, ABANDON, APP/"verify.sd", APP/"server.sd", APP/"approve.sd"]:
        for action in ("verify", "explain"):
            d = json.loads(run(c, action, source, "--json"))
            obligations = d["obligations"]
            assert (action == "explain" or d["ok"]) and obligations and all(o["discharged"] for o in obligations), (action, source)
            if action == "explain":
                assert d["bounds"]["checked"] == 0, source
            if source == APP/"verify.sd":
                assert {"std.webdriver", "std.visual", "std.flate", "std.adapter", "std.process"} <= {
                    o["file"] for o in obligations}
    assert run(c, "run", SUITE) == b"step27 pixels OK\n"
    approve, dst = work/"approve", work/"reference.png"
    run(c, "build", APP/"approve.sd", "-o", approve)
    image = APP/"goldens/desktop.png"
    digest = PINS[image]
    dst.write_bytes(b"old")
    run(approve, image, digest, dst, fail=True)
    run(approve, "--update-golden", image, "0"*64, dst, fail=True)
    run(approve, "--update-golden", SUITE, PINS[SUITE], dst, fail=True)
    assert dst.read_bytes() == b"old"
    assert run(approve, "--update-golden", image, digest, dst).decode().strip() == sha(dst) == digest
    print("Step 27 core passed", flush=True)


def stopped(directory):
    # Only inspect the disposable profile and port recorded by this adapter.
    endpoint, cwd = (directory/"abandoned.txt").read_text().splitlines()
    port = urlparse(endpoint).port
    assert port and cwd.endswith("/work")
    for _ in range(40):
        with socket.socket() as sock:
            sock.settimeout(0.2)
            listening = sock.connect_ex(("127.0.0.1", port)) == 0
        tasks = run("ps", "-axo", "command=").decode(errors="replace")
        if not listening and cwd not in tasks:
            return
        time.sleep(0.05)
    raise AssertionError(f"service or browser still present for {cwd}")


def live(args, work):
    c = args.compiler
    out = args.output.resolve()
    out.mkdir(parents=True)
    site, adapter, abandon = work/"site", work/"adapter", work/"abandon"
    site.mkdir()
    demo = Path("examples/wasm_demo")
    shutil.copy(ROOT/demo/"index.html", site)
    run(c, "build", demo/"sim.sd", "--target", "wasm32", "--release", "-o", site/"sim.wasm")
    run(c, "bind", demo/"sim.sd", "--wasm", "-o", site/"sim.mjs")
    for source, dest in [(APP/"server.sd", site/"serve"), (APP/"verify.sd", adapter), (ABANDON, abandon)]:
        run(c, "build", source, "-o", dest)
    binaries = {exe: sha(exe) for exe in (adapter, abandon, args.driver)}
    audit = dict(browser=str(args.browser), driver_sha256=binaries[args.driver],
                 adapter_sha256=binaries[adapter], isolated_ci=args.isolated_ci,
                 driver_version=run(args.driver, "--version").decode().strip(),
                 compiler_sha256=sha(c), policy_sha256=sha(Path("tests/step27.sha256")))
    (out/"environment.json").write_text(json.dumps(audit, indent=2)+"\n")
    clean = (ROOT/APP/"profile.html").read_text()
    config = work/"ui.json"
    panel = APP/"goldens/desktop.png"
    mobile = APP/"goldens/mobile.png"
    changed = work/"weak.sd"
    changed.write_text((ROOT/SUITE).read_text().replace("delta.pixels == 2", "true"))

    def check(name, ids, *, fault=None, step="complete", selector="", actual=None,
              block=None, suite=SUITE, golden=panel, binary=adapter, timeout=45000):
        page = clean
        if fault:
            assert page.count(fault[0]) == 1, fault
            page = page.replace(*fault)
        (site/"profile.html").write_text(page)
        shots = out/name
        command = [c, "qa", suite, "--json", "--pin", suite, PINS[SUITE],
                   "--adapter", binary, binaries[binary], "--adapter-capability", "webdriver",
                   "--webdriver", args.driver, binaries[args.driver],
                   "--adapter-input", "ui.json", config, sha(config),
                   "--artifacts", shots, "--timeout-ms", str(timeout)]
        for key in ids:
            command += ["--adapter-case", key]
            if key in ("desktop", "mobile"):
                path = panel if key == "desktop" else mobile
                command += ["--golden", key, golden if key == "desktop" else mobile, PINS[path]]
        r = sp.run(command, cwd=ROOT, capture_output=True, timeout=110)
        (out/(name+".json")).write_bytes(r.stdout)
        expected = 2 if block else int(step != "complete")
        assert r.returncode == expected, (name, r.returncode, r.stderr[:800], r.stdout[-900:])
        d = json.loads(r.stdout)
        assert d["ok"] == (expected == 0)
        if block:
            assert d["adapter"] is None and any(block in b for b in d["blockers"]), d["blockers"]
            if binary == abandon:
                stopped(shots)
            else:
                assert not shots.exists()
            print(name, block, flush=True)
            return
        assert not d["blockers"] and [item["id"] for item in d["ui"]] == ids
        assert [json.loads(item["message"]) for item in d["adapter"]["items"]] == d["ui"]
        for item in d["ui"]:
            key = item["id"]
            small = key == "mobile"
            assert item["step"] == step and item["selector"] == selector, item
            assert item["browser"].startswith("Chromium ") and not item["capture_error"], item
            assert (item["width"], item["height"]) == ((390, 740) if small else (1024, 768))
            if actual is not None:
                assert item["actual"] == actual and item["expected"] != actual, item
            if step == "expect_name":
                assert item["role"] == "button" and item["expected"] == "Save profile"
            if key != "drift":
                assert item["screenshot_sha256"] == sha(shots/(key+".png"))
                if step in ("complete", "expect_pixels"):
                    assert item["golden_sha256"] == PINS[mobile if small else panel]
            if step == "expect_pixels":
                assert item["diff_sha256"] == sha(shots/(key+".diff.png"))
                box = [item[k] for k in ("pixels", "x", "y", "diff_width", "diff_height")]
                assert box == ([768, 292, 16, 12, 64] if small else [1056, 612, 16, 12, 88]), box
            else:
                assert item["pixels"] == 0 and not item["diff_sha256"]
            print(name, key, step, item["actual"], flush=True)

    with sp.Popen([site/"serve"], cwd=site, stdout=sp.PIPE) as server:
        try:
            assert select.select([server.stdout], [], [], 5)[0], "fixture server startup"
            port = int(server.stdout.readline())
            config.write_text(json.dumps(dict(origin=f"http://127.0.0.1:{port}",
                                             browser=str(args.browser), isolated_ci=args.isolated_ci)))
            both = ["desktop", "mobile"]
            check("control", both+["drift"])
            check("disconnect", ["desktop"], fault=("Listener('click'", "Listener('unused'"),
                  step="expect_text", selector="#status", actual="Ready")
            check("clip", both, fault=("#panel.saved #indicator {", "#panel.saved #indicator { width: calc(100% - 12px);"),
                  step="expect_pixels", selector="#panel")
            check("name", ["desktop"], fault=('<button id="save"', '<button id="save" aria-label="Archive profile"'),
                  step="expect_name", selector="#save", actual="Archive profile")
            check("label", ["desktop"], fault=('for="name"', 'for="other"'),
                  step="expect_label", selector="#name", actual="")
            check("keyboard", ["mobile"], fault=("</script>", "save.onkeydown=e=>{if(e.key==='Enter')e.preventDefault()}\n</script>"),
                  step="expect_text", selector="#status", actual="Ready")
            check("persistence", ["desktop"], fault=("localStorage.setItem('recipient', recipient.value)", ""),
                  step="expect_value", selector="#name", actual="")
            check("wrong-golden", ["desktop"], golden=mobile, block="golden-desktop.png digest changed")
            check("weak-source", ["desktop"], suite=changed, block="weak.sd digest changed")
            check("crash", ["crash"], binary=abandon, block="adapter process status")
            check("timeout", ["timeout"], binary=abandon, block="adapter deadline exceeded", timeout=6000)
            check("repeat", both+["drift"])
            assert sha(mobile) == PINS[mobile] and sha(panel) == PINS[panel]
        finally:
            server.terminate()
            try:
                server.wait(timeout=5)
            except sp.TimeoutExpired:
                server.kill()
    print("Step 27 real Chromium passed with controls", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--live", action="store_true")
    parser.add_argument("--browser", type=Path)
    parser.add_argument("--driver", type=Path)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--isolated-ci", action="store_true",
                        help="disable Chromium's sandbox only in an already isolated CI container")
    opts = parser.parse_args()
    opts.compiler = opts.compiler.resolve(strict=True)
    if opts.live:
        if not (opts.browser and opts.driver and opts.output):
            parser.error("--live needs --browser, --driver and --output NEW_DIRECTORY")
        opts.browser = opts.browser.resolve(strict=True)
        opts.driver = opts.driver.resolve(strict=True)
    elif opts.browser or opts.driver or opts.output or opts.isolated_ci:
        parser.error("browser options require --live")
    with tempfile.TemporaryDirectory() as tmp:
        core(opts.compiler, Path(tmp))
        if opts.live:
            live(opts, Path(tmp))
