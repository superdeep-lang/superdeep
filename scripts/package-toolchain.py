"""Build a local, relocatable kit for this host. Does not publish artifacts."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import tempfile
import tomllib
import zipfile

ROOT = Path(__file__).resolve().parents[1]
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]["version"]
HOST = f"{platform.system()}-{platform.machine()}"
TARGETS = {"Darwin-arm64": "macos-arm64", "Linux-x86_64": "linux-x86_64"}


def run(*args, cwd=ROOT, env=None):
    try:
        return subprocess.check_output(args, cwd=cwd, env=env, text=True).strip()
    except subprocess.CalledProcessError as exc:
        raise SystemExit(f"{args[0]} failed ({exc.returncode})\n{exc.output}") from exc


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def pack(destination):
    if HOST not in TARGETS:
        raise SystemExit("Run natively on Apple Silicon macOS or x86-64 Linux.")
    name = f"superdeep-{VERSION}-{TARGETS[HOST]}"
    destination.mkdir(parents=True, exist_ok=True)
    target = destination / (name + ".zip")
    sums = target.with_suffix(".zip.sha256")
    if target.exists() or sums.exists():
        raise SystemExit("Choose a new package directory.")
    run("cargo", "build", "--release", "--locked", "--offline", "--bins", "--target-dir", "target")
    rust = Path(run("rustc", "--print", "sysroot"))
    triple = next(s[6:] for s in run("rustc", "-vV").splitlines() if s.startswith("host: "))
    linker = rust / "lib/rustlib" / triple / "bin/rust-lld"
    with tempfile.TemporaryDirectory() as scratch:
        kit = Path(scratch) / name
        bin_dir = kit / "bin"
        bin_dir.mkdir(parents=True)
        for command in ("deep", "superdeep"):
            shutil.copyfile(ROOT / "target/release" / command, bin_dir / command)
        # Rust's standalone LLD dispatches on argv[0]. Keep the original bytes.
        if HOST == "Linux-x86_64":
            # rust-lld looks for the matching LLVM shared object relative to
            # its own location. Retain that layout without setting loader paths.
            bundled = kit / linker.relative_to(rust)
            bundled.parent.mkdir(parents=True)
            shutil.copyfile(linker, bundled)
            bundled.chmod(0o755)
            for lib in (rust / "lib").glob("libLLVM*.so*"):
                shutil.copyfile(lib, kit / "lib" / lib.name)
            (bin_dir / "wasm-ld").write_text(
                '#!/bin/sh\n'
                'root=$(CDPATH= cd "$(dirname "$0")/.." && pwd) || exit 1\n'
                f'exec "$root/{linker.relative_to(rust)}" -flavor wasm "$@"\n'
            )
        else:
            shutil.copyfile(linker, bin_dir / "wasm-ld")
        for cmd in bin_dir.iterdir():
            cmd.chmod(0o755)
        for file in ("LICENSE", "NOTICE.md", "SECURITY.md", "scripts/start.sh"):
            shutil.copyfile(ROOT / file, kit / Path(file).name)
        (kit / "start.sh").chmod(0o755)
        (kit / "HOST").write_text(HOST + "\n")
        (kit / "RUST-COPYRIGHT.html").write_bytes((rust / "share/doc/rust/COPYRIGHT.html").read_bytes())
        shutil.copytree(rust / "share/doc/rust/licenses", kit / "licenses")
        skill = kit / "skills/superdeep"
        skill.mkdir(parents=True)
        (skill / "SKILL.md").write_text(run(bin_dir / "deep", "guide", "skill") + "\n")
        env = {"PATH": f"{bin_dir}:/usr/bin:/bin", "HOME": scratch, "TMPDIR": scratch}
        # Preserve the CPU model when validating a kit under user-mode emulation.
        if "QEMU_CPU" in os.environ:
            env["QEMU_CPU"] = os.environ["QEMU_CPU"]
        info = json.loads(run("deep", "doctor", "--game", "--json", cwd=kit, env=env))
        alias = json.loads(run("superdeep", "describe", "--json", cwd=kit, env=env))
        if not info["ok"] or info["version"] != VERSION or info["compiler_id"] != alias["compiler_id"]:
            raise SystemExit("Toolchain smoke check failed.")
        (kit / "toolchain.json").write_text(json.dumps({
            "version": VERSION, "platform": HOST, "compiler_id": info["compiler_id"],
            "revision": alias["revision"],
            "linker": run(bin_dir / "wasm-ld", "--version"),
            "rust_distribution": run("rustc", "--version")
        }, indent=2) + "\n")
        (kit / "START.txt").write_text(f"""Superdeep {VERSION} · {HOST}
For local experiments only. See SECURITY.md. Check the release checksum
against a trusted copy before running. Keep this folder together.
This alpha supports Apple Silicon macOS. Linux builds are experimental.
Use a native host with Clang, headers and a system linker. On Linux also use
GCC, binutils and zlib development files. The kit includes the Wasm linker
from the Rust distribution. See RUST-COPYRIGHT.html and licenses/.

From the extracted folder choose a command. Each creates a new project.
  sh start.sh game flight
  sh start.sh tool toolkit
  sh start.sh app my-app

Optional last argument selects the project skill folder. Use codex, claude,
antigravity, grok, grok-cli, opencode or generic. The default is generic.
For further edits use the following in this shell from the kit root.
  export PATH="$PWD/bin:$PATH"
  deep guide skill

Open flight/play.html locally. Edit flight/orbit.sd and flight/game.html,
then run deep game in flight. For tools, edit toolkit/tools.sd, run deep
tools there, and follow AGENTS.md to check and rebuild. No global install.
""")
        files = sorted(p for p in kit.rglob("*") if p.is_file())
        (kit / "SHA256SUMS").write_text("".join(
            f"{digest(p)}  {p.relative_to(kit)}\n" for p in files))
        with zipfile.ZipFile(target, "x", compression=zipfile.ZIP_DEFLATED) as z:
            for file in files + [kit / "SHA256SUMS"]:
                z.write(file, name + "/" + file.relative_to(kit).as_posix())
        sums.write_text(f"{digest(target)}  {target.name}\n")
        print(sums.read_text().strip())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("destination", type=Path)
    pack(parser.parse_args().destination.resolve())
