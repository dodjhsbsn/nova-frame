"""Bounded, repeatable, offline ingress mutation and resource checks."""
from collections import deque
import json
import os
from pathlib import Path
import platform
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
REPORT = ROOT / "target" / "soak-latest.json"
FUZZ_TEST = "ingress::fuzz::mutated_batches"
RSS_LIMIT = 64 * 1024 * 1024


def build(command, kind, name):
    raw = subprocess.check_output(
        ["cargo", *command, "--locked", "--offline", "--release", "--message-format=json"],
        cwd=ROOT, timeout=180)
    binary, = [item["executable"] for line in raw.splitlines()
               if (item := json.loads(line)).get("executable")
               and item["target"]["name"] == name and kind in item["target"]["kind"]]
    return binary


def windows_usage(proc):
    import ctypes as c
    from ctypes import wintypes as w

    class Counters(c.Structure):
        _fields_ = [("size", w.DWORD), ("faults", w.DWORD), ("peak", c.c_size_t),
                    ("remaining", c.c_size_t * 7)]

    kernel = c.WinDLL("kernel32", use_last_error=True)
    handle = w.HANDLE(int(proc._handle))  # CPython retains the handle after wait().
    counters = Counters()
    counters.size = c.sizeof(counters)
    times = [c.c_ulonglong() for _ in range(4)]
    if not kernel.K32GetProcessMemoryInfo(handle, c.byref(counters), counters.size):
        raise c.WinError(c.get_last_error())
    if not kernel.GetProcessTimes(handle, *(c.byref(value) for value in times)):
        raise c.WinError(c.get_last_error())
    return counters.peak, (times[2].value + times[3].value) / 10_000


def usage(proc, timeout):
    if sys.platform == "win32":
        proc.wait(timeout=timeout)
        return windows_usage(proc)
    # Reap just this process. RUSAGE_CHILDREN would include the compiler.
    deadline = time.monotonic() + timeout
    while True:
        pid, status, metrics = os.wait4(proc.pid, os.WNOHANG)
        if pid:
            proc.returncode = os.waitstatus_to_exitcode(status)
            unit = 1 if sys.platform == "darwin" else 1024
            return metrics.ru_maxrss * unit, (metrics.ru_utime + metrics.ru_stime) * 1000
        if time.monotonic() >= deadline:
            raise subprocess.TimeoutExpired(proc.args, timeout)
        time.sleep(0.01)


def measured(command, **env):
    with tempfile.TemporaryFile() as output, subprocess.Popen(
            command, cwd=ROOT, stdin=subprocess.DEVNULL, stdout=output,
            stderr=subprocess.STDOUT, env=dict(os.environ, **env)) as proc:
        try:
            peak, cpu = usage(proc, timeout=60)
        finally:
            if proc.returncode is None:
                proc.kill()
                proc.wait()
        output.seek(0)
        text = output.read(8192).decode("utf-8", errors="replace")
        if proc.returncode:
            raise RuntimeError(f"{command} failed ({proc.returncode})\n{text}")
        if not 0 < peak <= RSS_LIMIT:
            raise RuntimeError(f"{command}: peak RSS {peak} outside 1..{RSS_LIMIT} bytes")
        return text, {"peak_bytes": peak, "cpu_ms": round(cpu, 3)}


def run(seed, cycles, rounds):
    fuzz = build(["test", "--bin", "nova-frame", "--no-run"], "bin", "nova-frame")
    pressure = build(["build", "--example", "pressure"], "example", "pressure")
    history = deque(maxlen=10)
    REPORT.parent.mkdir(exist_ok=True)
    meta = {"platform": platform.platform(), "processor": platform.processor(),
            "rustc": subprocess.check_output(["rustc", "-V"], text=True).strip(),
            "target": os.getenv("CARGO_BUILD_TARGET", "host"), "profile": "release",
            "rounds_per_workload": rounds, "latency_samples": 4096, "rss_limit_bytes": RSS_LIMIT}
    cycle = 0
    while not cycles or cycle < cycles:
        cycle += 1
        print(f"START cycle={cycle} seed={seed} rounds={rounds}", flush=True)
        text, stats = measured([fuzz, "--exact", FUZZ_TEST, "--nocapture"], NOVA_FUZZ_SEED=str(seed))
        marker = f"PASS fuzz seed={seed} cases=100000 "
        if marker not in text or "1 passed" not in text:
            raise RuntimeError(f"Missing fuzz result: {text}")
        summary = marker + text.split(marker, 1)[1].splitlines()[0]
        print(summary, flush=True)
        workloads = []
        for size in (60, 1514):
            for mode in ("parse", "rx", "wire", "full"):
                output, metrics = measured([pressure, mode, str(size), str(rounds)])
                ns, p50, p99, batch, b50, b99 = map(int, output.split())
                if ns <= 0 or not 0 <= p50 <= p99 or batch != 64 or not 0 < b50 <= b99:
                    raise RuntimeError(f"Invalid timing: {output}")
                rate = round(rounds * 1e9 / ns)
                workloads.append(dict(mode=mode, size=size, elapsed_ns=ns, frames_per_s=rate,
                                      p50_ns=p50, p99_ns=p99, batch_size=batch,
                                      batch_mean_p50_ns=b50 / batch, batch_mean_p99_ns=b99 / batch,
                                      **metrics))
                print(f"{mode:5} {size:4} B {rate:10} frames/s p99={p99} ns "
                      f"batch_mean_p99={b99 / batch:.2f} ns "
                      f"cpu={metrics['cpu_ms']} ms peak={metrics['peak_bytes']} B", flush=True)
        history.append(dict(cycle=cycle, seed=seed, fuzz=summary, fuzz_usage=stats, workloads=workloads))
        with tempfile.NamedTemporaryFile("w", dir=REPORT.parent, delete=False, encoding="utf-8") as tmp:
            json.dump(dict(meta, history=list(history)), tmp, indent=2)
        os.replace(tmp.name, REPORT)
        print(f"PASS cycle={cycle} seed={seed} report={REPORT.name}", flush=True)
        seed = (seed + 100_000) % 2**64
