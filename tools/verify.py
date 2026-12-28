"""Run the offline verification cycle. Only temporary copies are mutated."""
import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import secrets
import shutil
import subprocess
import sys
import tarfile
import tempfile

import soak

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
    ("reuse old budget for same destination", "self.revoke();",
     "if self.permit.as_ref().is_some_and(|g| g.dst == dst) { return Ok(()); } self.revoke();",
     "every_wire_budget_replaces_the_previous_limit"),
    ("RX rejection cancels TX grant", "let result = self.admit(raw);",
     "let result = self.admit(raw); if result.is_err() { self.revoke(); }",
     "receive_pressure_preserves_permits_and_pending_output"),
    ("FIFO ignores head after wrap", "(self.head + self.count) % SLOTS", "self.count % SLOTS",
     "receive_pressure_preserves_permits_and_pending_output"),
]


WORKER_CASES = [
    ("trailing data", "has_suffix(&mut input)?", "false",
     "reject_corruption_without_emitting_partial_results"),
    ("wrong magic", 'if &magic != b"NVR1"', "if false",
     "reject_corruption_without_emitting_partial_results"),
    ("queue reporting", "port.queued() as u8", "0",
     "process_pressure_recovery_and_metadata_only"),
    ("empty dequeue", "                9\n", "                8\n",
     "process_pressure_recovery_and_metadata_only"),
    ("skip EOF at record limit", "if has_suffix(&mut input)?",
     "if count < MAX_RECORDS && has_suffix(&mut input)?",
     "maximum_batch_requires_a_clean_end"),
]


PIPE_CASES = [
    ("short frame misreports depth", "port.queued() as u8",
     "port.queued() as u8 + u8::from(len == 13)", "ingress::fuzz::mutated_batches"),
    ("read error mistaken for EOF", "has_suffix(&mut input)?",
     "has_suffix(&mut input).unwrap_or(false)",
     "ingress::tests::read_error_is_not_a_clean_eof"),
    ("abort on interrupted EOF probe", "io::ErrorKind::Interrupted => continue",
     "io::ErrorKind::Interrupted => return Err(e)",
     "ingress::tests::interrupted_end_check_retries_before_committing"),
    ("accept short report", "output.write_all(&report[..2 * count])?;",
     "let _ = output.write(&report[..2 * count])?;",
     "ingress::tests::incomplete_report_is_an_error"),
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
            ("ingress.rs", "--bin", "nova-frame", PIPE_CASES),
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


def windows_gnu(work):
    """Use Rust's matching self-contained MinGW, without changing global PATH."""
    target = "x86_64-pc-windows-gnu"
    package = f"rust-mingw-1.92.0-{target}"
    path = Path.home() / ".cache" / "nova-frame" / (package + ".tar.xz")
    if not path.is_file():
        raise SystemExit(f"Missing {path}. See Windows GNU setup in README.md")
    if not subprocess.check_output(["rustc", "-V"], timeout=15).startswith(b"rustc 1.92.0 "):
        raise SystemExit("--windows-gnu requires Rust 1.92.0 and its matching rust-mingw")
    with path.open("rb") as source:
        archive = source.read(6 * 1024 * 1024)
    # rust-mingw xz_hash from the Rust 1.92.0 distribution manifest.
    if hashlib.sha256(archive).hexdigest() != "2487737162915cf6f5addec5e3c472ed89e801bf163c6f6733d87806af44294e":
        raise SystemExit(f"Unexpected rust-mingw checksum: {path}")
    with tarfile.open(fileobj=io.BytesIO(archive), mode="r:xz") as bundle:
        bundle.extractall(work, filter="data")
    root = work / package / "rust-mingw" / "lib" / "rustlib" / target
    tools = root / "bin" / "self-contained"
    libs = root / "lib" / "self-contained"
    os.environ.update(
        CARGO_BUILD_TARGET=target,
        CARGO_TARGET_DIR=str(work / "target"),
        CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=str(tools / "x86_64-w64-mingw32-gcc.exe"),
        CARGO_ENCODED_RUSTFLAGS=f"-Lnative={libs}\x1f-Clink-self-contained=yes",
        PATH=str(tools) + os.pathsep + os.environ["PATH"],
    )


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--seed", type=int)
    parser.add_argument("--skip-mutations", action="store_true")
    parser.add_argument("--windows-gnu", action="store_true",
                        help="Use the cached Rust 1.92.0 Windows x64 GNU linker (see README)")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--quick", action="store_true", help="Run debug Rust tests only")
    mode.add_argument("--soak", type=int, metavar="N",
                      help="Only run fuzz and pressure for N cycles (0: until interrupted)")
    options = parser.parse_args()
    if options.soak is not None and (options.soak < 0 or options.skip_mutations):
        parser.error("--soak requires N >= 0 and cannot be combined with --skip-mutations")
    seed = options.seed if options.seed is not None else secrets.randbits(64)
    if not 0 <= seed < 2**64:
        parser.error("Expected a u64 seed")
    replay = "python tools/verify.py" + (" --quick" if options.quick else f" --seed {seed}")
    if options.windows_gnu:
        replay += " --windows-gnu"
    if options.skip_mutations:
        replay += " --skip-mutations"
    if options.soak is not None:
        replay += f" --soak {options.soak}"
    print(f"Replay with {replay}", flush=True)
    if options.windows_gnu:
        with tempfile.TemporaryDirectory(prefix="nova-gnu-") as tmp:
            windows_gnu(Path(tmp))
            verify(options, seed)
    else:
        verify(options, seed)


def verify(options, seed):
    if options.soak is not None:
        soak.run(seed, options.soak, 10_000_000)
        return
    if options.quick:
        subprocess.run(["cargo", "test", "--offline", "--locked"], cwd=ROOT, check=True, timeout=180)
        print("PASS quick (debug Rust tests only)", flush=True)
        return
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
    soak.run(seed, 1, 1_000_000)
    if not options.skip_mutations:
        mutations()
    scope = "mutations skipped" if options.skip_mutations else "including mutations"
    print(f"PASS verify seed={seed} ({scope})", flush=True)


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        sys.exit(130)
