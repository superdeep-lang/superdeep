"""Checks shared by the first alpha checkout and its source archive."""
from hashlib import sha256
import json
import os
from pathlib import Path
import subprocess as sp
import tomllib

ROOT = Path(__file__).resolve().parents[1]
VERSION = "0.1.0-alpha.1"
TAG = "v0.1.0-alpha.1"
RECEIPTS = "9b56145497412bebdb5e95f7962bdb58badf983ae116f346a0481a8642a9474b"
SOURCE_NAMES = "1164f532a136d0aae535260c8715213a1d54c68a6bb91c4f9c1159230ee5b9fc"


def require(condition, message):
    if not condition:
        raise SystemExit(f"Release check failed: {message}")


def package(root=ROOT, tag=TAG):
    package = tomllib.loads((root / "Cargo.toml").read_text())["package"]
    lock = tomllib.loads((root / "Cargo.lock").read_text())
    require(package["name"] == "superdeep" and package["publish"] is False, "package")
    require(package["version"] == VERSION, "Cargo.toml version")
    require(package.get("license") == "Apache-2.0", "Cargo.toml license")
    require(lock["version"] == 4, "lock format")
    require(lock["package"] == [{"name": "superdeep", "version": VERSION}], "locked package")
    require(tag == TAG == "v" + VERSION, "release tag")


def receipts(root=ROOT):
    data = (root / "bench/receipts.sha256").read_bytes()
    require(sha256(data).hexdigest() == RECEIPTS, "receipt manifest")
    pins = {name: digest for digest, name in
            (line.split("  ") for line in data.decode().splitlines())}
    paths = {p.relative_to(root).as_posix(): p for p in (root / "bench").glob("*results.json")}
    require(len(pins) == 23 and pins.keys() == paths.keys(), "receipt inventory")
    for name, path in paths.items():
        require(path.is_file() and not path.is_symlink()
                and sha256(path.read_bytes()).hexdigest() == pins[name], name)


def sources(root=ROOT):
    # Look at the same source paths in an unpacked archive and a checkout.
    require(not os.path.lexists(root / ".github"), "unexpected .github content")
    names = []
    for folder, dirs, files in os.walk(root):
        if Path(folder) == root:
            dirs[:] = [d for d in dirs if d not in (".git", "build", "target")]
        for name in files:
            if name.endswith(".sd"):
                path = Path(folder) / name
                require(not path.is_symlink(), path)
                names.append(path.relative_to(root).as_posix())
    names.sort()
    require(len(names) == 182 and sha256("\n".join(names).encode()).hexdigest() == SOURCE_NAMES,
            "first alpha .sd inventory")
    return names


def binaries(folder):
    identity = None
    for name in ("deep", "superdeep"):
        command = folder / name
        require(sp.check_output([command, "--version"], text=True).strip() == "deep " + VERSION,
                f"{name} version")
        info = json.loads(sp.check_output([command, "describe", "--json"]))
        require(info["version"] == VERSION, f"{name} report version")
        current = (info["revision"], info["compiler_id"])
        require(identity is None or current == identity, "alias identity")
        identity = current


if __name__ == "__main__":
    package()
    receipts()
    sources()
    binaries(ROOT / "target/release")
    print(TAG, "package, both commands, 23 receipts and 182 source paths passed")
