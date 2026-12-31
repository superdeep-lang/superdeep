"""Filter a JSON build report and optionally attach a POSIX checksum."""
import argparse
import json
from pathlib import Path
import re
import subprocess

USAGE = """Usage: jobs [options] [--] [args...]
  -h, --help
  -v, --verbose
  -m, --match TEXT (default .*)
  --min INT (default 0)
  -o, --out TEXT (default -)
"""
parser = argparse.ArgumentParser(prog="jobs", add_help=False, allow_abbrev=False)
parser.add_argument("-h", "--help", action="store_true")
parser.add_argument("-v", "--verbose", action="store_true")
parser.add_argument("-m", "--match", default=".*")
parser.add_argument("--min", type=int, default=0)
parser.add_argument("-o", "--out", default="-")
parser.add_argument("path", nargs="?")
args = parser.parse_args()
if args.help:
    print(USAGE, end="")
    raise SystemExit
if args.path is None:
    parser.exit(2, "expected a report path\n")
path = Path(args.path)
if not path.is_file():
    parser.exit(2, "missing report\n")
jobs = json.loads(path.read_bytes())
pattern = re.compile(args.match)
lines = []
if args.verbose:
    name = "./" + args.path if args.path.startswith("-") else args.path
    crc = subprocess.check_output(["cksum", name]).split()[0].decode()
    lines.append(f"cksum {crc}\n")
for row in jobs:
    if row["ms"] >= args.min and pattern.search(row["job"]):
        lines.append(f"{row['job']}\t{row['ms']}\n")
table = "".join(lines)
if args.out == "-":
    print(table, end="")
else:
    Path(args.out).write_text(table, encoding="utf-8")
