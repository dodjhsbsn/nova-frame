"""Compare finite localhost UDP batches against an independent Python fixture."""
import argparse
from collections import Counter
from pathlib import Path
import random
import select
import socket
import subprocess
import threading

LOCAL = "127.0.0.1"
HEADER = bytes.fromhex("02000000000202000000000188b5")


def fixtures(rng):
    # Each batch exercises every policy outcome except a full queue.
    cases = [(0, 60), (0, 1514), (1, 0), (1, 59), (1, 1515),
             (2, 60), (3, 60), (4, 60), (5, 60), (6, 60)]
    for _ in range(54):
        code = rng.choice((0, 0, 0, 1, 2, 3, 4, 5, 6))
        size = rng.randrange(60, 257) if code != 1 else rng.randrange(1, 60)
        cases.append((code, size))
    rng.shuffle(cases)
    for code, size in cases:
        frame = bytearray(HEADER + rng.randbytes(max(0, size - 14)))
        if code == 2:
            frame[12:14] = b"\x05\xff"
        elif code == 3:
            frame[12:14] = b"\x81\x00"
        elif code == 4:
            frame[5] = 3
        elif code == 5:
            frame[11] = 3
        elif code == 6:
            frame[12:14] = b"\x08\x00"
        yield code, frame[:size]


def batch(binary, rng):
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as tx, \
            socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as other:
        tx.bind((LOCAL, 0))
        other.bind((LOCAL, 0))
        tx.settimeout(1)
        other.settimeout(1)
        args = [binary, "loop-rx", str(tx.getsockname()[1]), "64"]
        with subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                              stderr=subprocess.DEVNULL) as rx:
            timer = threading.Timer(5, rx.kill)
            timer.start()
            try:
                addr = rx.stdout.read(2)
                if len(addr) != 2 or addr == bytes(2):
                    raise RuntimeError("Missing receiver port")
                peer = (LOCAL, int.from_bytes(addr, "big"))
                wanted = bytearray()
                for index, (code, frame) in enumerate(fixtures(rng)):
                    if index % 8 == 0:
                        other.sendto(HEADER + bytes(47), peer)
                    tx.sendto(frame, peer)
                    wanted.append(code)
                    wanted.extend(len(frame).to_bytes(2, "big"))
                report = rx.stdout.read(len(wanted) + 1)
                if report != wanted or rx.wait(timeout=2) != 0:
                    raise RuntimeError("Missing, reordered or incorrect UDP decisions")
                if select.select([tx, other], [], [], 0)[0]:
                    raise RuntimeError("Unexpected return traffic")
                return Counter(report[::3])
            finally:
                timer.cancel()
                timer.join()
                if rx.poll() is None:
                    rx.kill()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--seed", type=int, default=20261229)
    parser.add_argument("--batches", type=int, choices=range(1, 65), default=64)
    args = parser.parse_args()
    rng = random.Random(args.seed)
    counts = Counter()
    for step in range(args.batches):
        try:
            counts.update(batch(str(args.binary.resolve()), rng))
        except (OSError, RuntimeError, subprocess.SubprocessError) as error:
            raise SystemExit(f"seed={args.seed} batch={step}: {error}") from error
    print(f"PASS loop-rx seed={args.seed} decisions={sum(counts.values())} "
          f"foreign_port={args.batches*8} codes={dict(sorted(counts.items()))}")


if __name__ == "__main__":
    main()
