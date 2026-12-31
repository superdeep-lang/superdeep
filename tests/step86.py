"""Test provider selection and a verified TLS exchange with the actual service."""
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]/"bench"))
import step31 as apps
from step31 import context, probe, require, resumption

for key in ("SDEEP_TLS_TRACE", "OPENSSL_CONF", "SDEEP_OPENSSL_LIB",
            "SDEEP_OPENSSL_CRYPTO_LIB", "SDEEP_AWS_LC_LIB"):
    require(key not in os.environ, f"remove {key}")
if len(sys.argv) != 4:
    sys.exit("usage: step86.py SERVICE ADAPTER APPROVED_SHA256")
approved = sys.argv[3]
launcher = Path(__file__).resolve().parents[1]/"scripts/with-aws-lc.py"
service, adapter = [Path(k).resolve(strict=True) for k in sys.argv[1:3]]
base = [sys.executable, "-B", launcher]
for path, pin, env, error in [(adapter.name, approved, {}, b"absolute"), (adapter, "0"*64, {}, b"digest"),
                              (adapter, approved, {"OPENSSL_CONF": ""}, b"conflicting")]:
    result = sp.run([*base, path, pin, service], env=dict(os.environ, **env),
                    capture_output=True, timeout=10)
    require(result.returncode == 2 and error in result.stderr, "invalid launch accepted")
with tempfile.TemporaryDirectory() as tmp:
    work = Path(tmp)
    apps.helpers["certificates"](work)
    proc = sp.Popen([*base, adapter, approved, service, "4", "4"], cwd=work, stdout=sp.PIPE)
    try:
        port = apps.helpers["port_of"](proc)
        mapped = Path(f"/proc/{proc.pid}/maps").read_text()
        require(str(adapter) in mapped and "/libssl.so.3" not in mapped, "unexpected provider")
        ctx = context(work)
        require(probe(ctx, port) == dict(group="X25519MLKEM768", cipher="AES256-GCM", tickets=2), "negotiation")
        require(resumption(ctx, port) and proc.wait(timeout=10) == 0, "drain")
    finally:
        apps.stop(proc)
require("SDEEP_AWS_LC_LIB" not in os.environ, "parent provider changed")
print("Explicit pin, provider mapping, verified echo, tickets and resumption passed")
