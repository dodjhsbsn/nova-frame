# NOVA Frame

[中文首页](README.md) · [Command and protocol reference (中文)](docs/REFERENCE.md) · [Validation history (中文)](VALIDATION.md) · [MIT license](LICENSE)

**Receiving a frame gives you an address. Does it give you permission to reply?** NOVA Frame lets you test that distinction on a single machine. A trusted controller grants one transmission attempt. Even a failed attempt consumes the permit.

NOVA Frame is an experimental Ethernet II port written in Rust with no third-party crates. It supports in-memory simulation, a receive-only worker on standard input, and two processes exchanging synthetic frames over localhost UDP.

> **0.4.0-alpha.1** · This guide follows the `main` branch. Use synthetic data only. The project has no physical NIC driver, peer authentication, encryption, or replay protection.

## Run the demos

Use Git, Rust 1.92, Cargo and a native linker. The Windows MSVC target needs C++ Build Tools and the Windows SDK. For Windows x64 without `link.exe`, the [GNU verification instructions](README.md#windows-gnu-测试) cover the matching Rust 1.92.0 components.

```sh
git clone https://github.com/dodjhsbsn/nova-frame.git
cd nova-frame
cargo run --offline --locked --release -- demo
cargo run --offline --locked --release -- loopback
```

The in-memory demo prints two lines in Chinese. B receives a request from A but emits **0 bytes** when it tries to reply without permission. After a grant, B emits **60 bytes** including the header and padding. A second attempt fails.

The loopback demo starts a receive-only child process on `127.0.0.1`. The sender denies five attempts locally. The child reports two frames of 60 and 1514 bytes.

```text
PASS loopback 127.0.0.1 | denied=5 accepted=2 bytes=1574
```

## How the port works

- **Receive.** [`Port::inject`](src/lib.rs) checks frame format, destination, source and EtherType before admitting a frame. The FIFO holds 64 frames. When full, it rejects new arrivals and preserves the queued frames in order.
- **Transmit.** The trusted owner calls `authorize` with a destination and a byte limit. Calling `sender()` moves the permit into a handle. Dropping it forfeits the grant. A successful write fills a single output slot until the driver drains it.
- **Observe.** [The pipe worker](src/ingress.rs) reports decisions and queue depths. [The UDP receiver](src/loopback.rs) reports decisions and datagram lengths. Neither report includes payload bytes.

These constraints apply to calls through the library. Other code in the process can open its own sockets. Address filters cannot establish peer identity.

## Reproduce a test run

Full verification needs rustfmt, Clippy and Python 3.10 or later. Use `python3` if needed.

```sh
cargo test --offline --locked
python tools/verify.py --seed 20261228
```

The [verification script](tools/verify.py) checks formatting and lints, runs debug and release tests, replays one million events twice, compares the implementation with an independent Python model, exercises the pipe and loopback interfaces, and injects faults into temporary copies. A complete run exits with code 0 and prints `PASS verify seed=20261228 (including mutations)`.

Full verification also runs 100,000 mutated synthetic batches and eight in-memory workloads of one million operations each. For longer runs, use `python tools/verify.py --soak 10 --seed 20261228`. Each cycle runs 100,000 batches and ten million operations per workload. Use `--soak 0` to keep running in the foreground until the first failure or Ctrl+C. Replay a mismatch with `--soak 1 --seed <case_seed>`. The failing batch is saved as `target/fuzz-<case_seed>.bin`. The last ten completed cycles of the current run are stored in `target/soak-latest.json`. Each measured process has a 60-second timeout and a post-run peak RSS check of 64 MiB.

Omit `--seed` to generate a new seed. Keep the replay command printed on the first line. When [reporting a problem](https://github.com/dodjhsbsn/nova-frame/issues), include the OS, toolchain versions, seed, failing step and a minimal synthetic example. Leave out real captures, credentials and personal settings.
