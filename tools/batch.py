"""Produce a no-network reference workload and verify it locally before handoff."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys

from trace_io import read_trace

HERE = Path(__file__).resolve().parent
SEEDS = [0, 20261227, 20261228, 2**64 - 1]


def reference_script():
    text = (HERE / "oracle.py").read_text(encoding="utf-8")
    model, marker, _ = text.partition('if __name__ == "__main__":')
    if not marker:
        raise ValueError("Model entry point changed")
    return model + f"""
import hashlib
for seed in {SEEDS!r}:
    data = ('\\n'.join(decisions(seed)) + '\\n').encode('ascii')
    print(seed, hashlib.sha256(data).hexdigest())
""".lstrip()


def compose(script):
    return {"services": {"nova-reference": {
        "image": "python:3.12-slim",
        "user": "65534:65534",
        "network_mode": "none",
        "read_only": True,
        "cap_drop": ["ALL"],
        "security_opt": ["no-new-privileges:true"],
        "mem_limit": "128m",
        "pids_limit": 16,
        "cpus": 0.5,
        "restart": "no",
        "ulimits": {"cpu": {"soft": 8, "hard": 10}},
        "entrypoint": ["python3", "-I", "-B", "-S", "-c"],
        "command": [script.replace("$", "$$")],
    }}}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--compose", type=Path)
    args = parser.parse_args()
    script = reference_script()
    expected = []
    for seed in SEEDS:
        rows = read_trace([str(args.binary.resolve()), "trace", str(seed)])
        digest = hashlib.sha256(b"\n".join(rows) + b"\n").hexdigest()
        expected.append(f"{seed} {digest}")
    observed = subprocess.check_output(
        [sys.executable, "-I", "-B", "-S", "-c", script], timeout=10
    ).decode("ascii").splitlines()
    if observed != expected:
        raise SystemExit("Python/Rust discrepancy, refusing to export")
    print(*expected, sep="\n")
    if args.compose:
        args.compose.write_text(json.dumps(compose(script), indent=2), encoding="utf-8")


if __name__ == "__main__":
    main()
