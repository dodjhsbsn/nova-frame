"""Compare synthetic event traces. Defaults to a local, offline reference."""
import argparse
from pathlib import Path
import re
import sys
from trace_io import read_trace

HERE = Path(__file__).resolve().parent
parser = argparse.ArgumentParser()
parser.add_argument("--ssh", help="Previously verified SSH alias for a Linux reference runner")
parser.add_argument("--binary", type=Path, required=True)
parser.add_argument("--seed", type=int, default=20261227)
args = parser.parse_args()
if not 0 <= args.seed < 2**64:
    parser.error("Expected a u64 seed")
seed = str(args.seed)
oracle = (HERE / "oracle.py").read_bytes()
if args.ssh is not None:
    if not re.fullmatch(r"[A-Za-z0-9_][A-Za-z0-9_.-]*", args.ssh):
        parser.error("Invalid SSH alias")
    command = ["ssh", "-T", "-oBatchMode=yes", "-oStrictHostKeyChecking=yes",
               "-oUpdateHostKeys=no", "-oClearAllForwardings=yes", "-oForwardAgent=no",
               "-oConnectTimeout=10", args.ssh,
               f"ulimit -t 5 && ulimit -v 131072 && exec timeout 10 nice -n 10 python3 -I -B -S - {seed}"]
else:
    command = [sys.executable, "-I", "-B", "-S", "-", seed]
try:
    actual = read_trace([str(args.binary.resolve()), "trace", seed], timeout=20)
    reference = read_trace(command, source=oracle)
except (ValueError, OSError, RuntimeError) as exc:
    raise SystemExit(f"Trace check failed for seed={seed}: {exc}") from exc
for index, (found, wanted) in enumerate(zip(actual, reference)):
    if found != wanted:
        raise SystemExit(f"Mismatch at seed={seed} step={index}, local result={found!r}")
print(f"PASS: 4096/4096 decisions, queue depths and emitted lengths; seed={seed}")
