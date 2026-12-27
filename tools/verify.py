"""Run the offline verification cycle. Only temporary copies are mutated."""
import argparse
import json
import os
from pathlib import Path
import secrets
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
CASES = [
    ("undersize", "MIN..=MAX).contains(&raw.len()", "59..=MAX).contains(&raw.len()", "all_lengths_and_types"),
    ("wrong peer", "dst != grant.dst", "false", "failure_consumes_permit"),
    ("wrong protocol", "protocol != EXPERIMENT {\n            return Err(TxError::Protocol)", "false {\n            return Err(TxError::Protocol)", "failure_consumes_permit"),
    ("budget +1", "grant.wire_limit - HEADER", "grant.wire_limit - HEADER + 1", "failure_consumes_permit"),
    ("revocation", "self.permit = None;", "// no revoke", "replacement_and_revocation_fail_closed"),
    ("shared permit", "let permit = self.permit.take();", "let permit = self.permit.as_ref().map(|g| Permit { dst:g.dst, wire_limit:g.wire_limit });", "no_inheritance_between_sender_handles"),
    ("padding", "bytes[end..len].fill(0);", "// no padding clear", "wire_backpressure_and_padding"),
    ("queue overrun", "self.count == SLOTS", "self.count > SLOTS", "million_queue_pressure_and_recovery"),
    ("source", "!unicast(frame.src) || frame.src == self.local", "false", "reject_wrong_addresses_and_spoofed_reply"),
    ("destination", "frame.dst != self.local", "false", "reject_wrong_addresses_and_spoofed_reply"),
    ("RX protocol", "frame.protocol != EXPERIMENT", "false", "all_lengths_and_types"),
    ("output overwrite", "p.out.len != 0", "false", "wire_backpressure_and_padding"),
    ("foreign source in paired mode", "self.peer.is_some_and(|peer| frame.src != peer)", "false",
     "paired_grants_are_restricted_and_revoke_on_mismatch"),
    ("foreign permit in paired mode", "self.peer.is_some_and(|peer| dst != peer)", "false",
     "paired_grants_are_restricted_and_revoke_on_mismatch"),
]


WORKER_CASES = [
    ("trailing data", "input.read(&mut [0u8])? != 0", "false",
     "reject_corruption_without_emitting_partial_results"),
    ("wrong magic", 'if &magic != b"NVR1"', "if false",
     "reject_corruption_without_emitting_partial_results"),
    ("queue reporting", "port.queued() as u8", "0",
     "process_pressure_recovery_and_metadata_only"),
    ("empty dequeue", "                9\n", "                8\n",
     "process_pressure_recovery_and_metadata_only"),
]


LOOP_CASES = [
    ("unpaired listener", "Port::paired(B, A)", "Port::new(B)", "rejects_peer_mismatch"),
    ("accept valid prefix", "rx.inject(&buf[..size])", "rx.inject(&buf[..size.min(MAX)])",
     "no_truncation_to_valid_prefix"),
    ("ignore excess datagram", "Ok(_) => return Err(invalid()),", "Ok(_) => (),",
     "extra_datagram_voids_report"),
]

LINK_CASES = [
    ("short write treated as success", "write(raw)? != len", "write(raw)? > len",
     "loopback::tests::write_failure_disables_future_grants"),
]


def mutations():
    with tempfile.TemporaryDirectory(prefix="nova-check-") as tmp:
        work = Path(tmp)
        for name in ("Cargo.toml", "Cargo.lock"):
            shutil.copyfile(ROOT / name, work / name)
        for name in ("src", "tests"):
            shutil.copytree(ROOT / name, work / name)
        env = dict(os.environ, CARGO_TARGET_DIR=str(work / "target"))
        args = ["cargo", "test", "--offline", "--locked"]
        subprocess.run(args + ["--tests"], cwd=work, env=env, check=True, timeout=120)
        suites = [
            ("lib.rs", "--test", "boundaries", CASES),
            ("ingress.rs", "--test", "worker", WORKER_CASES),
            ("loopback.rs", "--test", "loopback", LOOP_CASES),
            ("loopback.rs", "--bin", "nova-frame", LINK_CASES),
        ]
        for file, kind, suite, cases in suites:
            source = work / "src" / file
            clean = source.read_text(encoding="utf-8")
            run_mutants(work, env, args + [kind, suite], cases, source, clean)
            source.write_text(clean, encoding="utf-8")
        count = sum(len(cases) for _, _, _, cases in suites)
        print(f"Detected {count}/{count} seeded faults", flush=True)


def run_mutants(work, env, args, cases, source, clean):
    for name, before, after, case in cases:
        if clean.count(before) != 1:
            raise SystemExit(f"Review stale mutation: {name}")
        source.write_text(clean.replace(before, after), encoding="utf-8")
        result = subprocess.run(args + [case, "--", "--exact"], cwd=work, env=env,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=120)
        log = result.stdout.decode("utf-8", errors="replace")
        if result.returncode == 0 or f"test {case} ... FAILED" not in log or "1 failed" not in log:
            raise SystemExit(f"Mutation survived or infrastructure failed: {name}\n{log}")
        print(f"DETECTED {name} -> {case}", flush=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--seed", type=int)
    parser.add_argument("--skip-mutations", action="store_true")
    options = parser.parse_args()
    seed = options.seed if options.seed is not None else secrets.randbits(64)
    print(f"Replay with python tools/verify.py --seed {seed}", flush=True)
    for args in [
        ["fmt", "--check"],
        ["clippy", "--offline", "--locked", "--all-targets", "--", "-D", "warnings"],
        ["test", "--offline", "--locked"],
        ["test", "--offline", "--locked", "--release"],
        ["run", "--offline", "--locked", "--release", "--", "demo"],
        ["run", "--offline", "--locked", "--release", "--", "loopback"],
        ["run", "--offline", "--locked", "--release", "--", "challenge", str(seed), "1000000"],
    ]:
        subprocess.run(["cargo", *args], cwd=ROOT, check=True, timeout=180)
    records = subprocess.check_output(
        ["cargo", "build", "--release", "--offline", "--locked", "--message-format=json"],
        cwd=ROOT, timeout=180)
    binary, = [item["executable"] for line in records.splitlines()
               if (item := json.loads(line)).get("executable")
               and item["target"]["name"] == "nova-frame"]
    subprocess.run([sys.executable, "tools/test_trace.py"], cwd=ROOT, check=True, timeout=30)
    subprocess.run([sys.executable, "tools/compare.py", "--binary", binary, "--seed", str(seed)],
                   cwd=ROOT, check=True, timeout=60)
    subprocess.run([sys.executable, "tools/worker_check.py", "--binary", binary, "--seed", str(seed)],
                   cwd=ROOT, check=True, timeout=180)
    subprocess.run([sys.executable, "tools/loopback_check.py", "--binary", binary, "--seed", str(seed)],
                   cwd=ROOT, check=True, timeout=120)
    if not options.skip_mutations:
        mutations()


if __name__ == "__main__":
    main()
