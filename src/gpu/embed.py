"""Regenerate checked-in shader data with glslang and SPIR-V Tools."""
import json
from pathlib import Path
import struct
import subprocess
import tempfile

here = Path(__file__).resolve().parent
with tempfile.TemporaryDirectory() as tmp:
    path = Path(tmp) / "shader.spv"
    subprocess.run(["glslangValidator", "-V", "-Os", "-o", path, here / "compute.comp"], check=True)
    subprocess.run(["spirv-val", "--target-env", "vulkan1.0", path], check=True)
    values = [f"0x{x:08x}," for x, in struct.iter_unpack("<I", path.read_bytes())]
    (here / "spirv.inc").write_text("".join("".join(values[i:i+8]) + "\n" for i in range(0, len(values), 8)))
(here / "metal.inc").write_text("".join(json.dumps(line)+"\n" for line in
                                        (here / "compute.metal").read_text().splitlines(True)))
