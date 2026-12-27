"""Reproducible pipe tests for an already-built NOVA binary."""
import argparse
import random
import subprocess
from pathlib import Path

HEADER = bytes.fromhex("02000000000202000000000188b5")


def burst(rng, count, start):
    packet = bytearray(b"NVR1" + count.to_bytes(2, "big"))
    result = bytearray()
    depth = 0
    for index in range(start, start + count):
        mode = rng.randrange(16)
        if mode < 4:
            raw = b""
            code = 8 if depth else 9
            depth = max(depth - 1, 0)
        elif mode == 4:
            raw = rng.randbytes(rng.randint(1, 59))
            code = 1
        else:
            length = rng.choice([60, 61, 96, 256, 1514])
            raw = bytearray(HEADER + index.to_bytes(4, "big") + rng.randbytes(length-18))
            if mode == 5:
                raw[12:14] = bytes.fromhex("05ff")
                code = 2
            elif mode == 6:
                raw[12:14] = bytes.fromhex("88a8")
                code = 3
            elif mode == 7:
                raw[0] = 1
                code = 4
            elif mode == 8:
                raw[6:12] = raw[:6]
                code = 5
            elif mode == 9:
                raw[12:14] = bytes.fromhex("88b6")
                code = 6
            elif depth == 64:
                code = 7
            else:
                depth += 1
                code = 0
        packet += len(raw).to_bytes(2, "big") + raw
        result.extend((code, depth))
    return packet, result


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--seed", type=int, default=20261228)
    parser.add_argument("--rounds", type=int, default=1_000_000)
    args = parser.parse_args()
    if not 1 <= args.rounds <= 10_000_000:
        parser.error("rounds must be in 1..10000000")
    command = [str(args.binary.resolve()), "ingress"]
    rng = random.Random(args.seed)
    totals = [0] * 10
    for start in range(0, args.rounds, 4096):
        packet, wanted = burst(rng, min(args.rounds - start, 4096), start)
        check = subprocess.run(command, input=packet, capture_output=True, timeout=10)
        if check.returncode or check.stderr or len(check.stdout) != len(wanted):
            raise SystemExit(f"Invalid result at seed={args.seed} batch_start={start}")
        if check.stdout != wanted:
            pos = next(i for i,(a,b) in enumerate(zip(check.stdout, wanted)) if a != b)
            raise SystemExit(f"Mismatch seed={args.seed} step={start+pos//2}")
        for code in check.stdout[::2]:
            totals[code] += 1
    print(f"PASS seed={args.seed} records={sum(totals)} codes={totals}")


if __name__ == "__main__":
    main()
