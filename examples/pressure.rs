//! Single-process synthetic workload. Run in release mode via tools/verify.py.
use nova_frame::{EXPERIMENT, Port, Reject, parse};
use std::hint::black_box;
use std::time::Instant;

const A: [u8; 6] = [2, 0, 0, 0, 0, 1];
const B: [u8; 6] = [2, 0, 0, 0, 0, 2];
const WARMUP: u64 = 10_000;
const SAMPLES: usize = 4096;
const BATCH: usize = 64;

fn latency(step: &mut impl FnMut(), batch: usize) -> (u64, u64) {
    let mut samples = [0u64; SAMPLES];
    for sample in &mut samples {
        let start = Instant::now();
        for _ in 0..batch {
            step();
        }
        *sample = start.elapsed().as_nanos() as u64;
    }
    samples.sort_unstable();
    (
        samples[SAMPLES / 2 - 1],
        samples[(SAMPLES * 99).div_ceil(100) - 1],
    )
}

fn measure(mut step: impl FnMut(), rounds: u64) {
    for _ in 0..WARMUP {
        step();
    }
    let start = Instant::now();
    for _ in 0..rounds {
        step();
    }
    let ns = start.elapsed().as_nanos();
    // Use a separate pass so that per-operation clock reads do not affect throughput.
    let (p50, p99) = latency(&mut step, 1);
    let (batch50, batch99) = latency(&mut step, BATCH);
    println!("{ns} {p50} {p99} {BATCH} {batch50} {batch99}");
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mode = args.next().unwrap();
    let len: usize = args.next().unwrap().parse().unwrap();
    let rounds: u64 = args.next().unwrap().parse().unwrap();
    assert!(matches!(len, 60 | 1514) && (1..=10_000_000).contains(&rounds));
    let total = rounds + WARMUP + (SAMPLES * (BATCH + 1)) as u64;
    let mut frame = vec![0xa5; len];
    frame[..6].copy_from_slice(&B);
    frame[6..12].copy_from_slice(&A);
    frame[12..14].copy_from_slice(&EXPERIMENT.to_be_bytes());
    if mode == "parse" {
        measure(
            || {
                black_box(parse(black_box(&frame)).unwrap());
            },
            rounds,
        );
        return;
    }
    let mut rx = Port::paired(B, A).unwrap();
    match mode.as_str() {
        "rx" => measure(
            || {
                rx.inject(black_box(&frame)).unwrap();
                black_box(rx.receiver().pop().unwrap());
            },
            rounds,
        ),
        "wire" => {
            let mut tx = Port::paired(A, B).unwrap();
            measure(
                || {
                    tx.authorize(B, len).unwrap();
                    tx.sender()
                        .send(B, EXPERIMENT, black_box(&frame[14..]))
                        .unwrap();
                    rx.inject(black_box(tx.take_output().unwrap())).unwrap();
                    black_box(rx.receiver().pop().unwrap());
                },
                rounds,
            );
            assert_eq!(tx.stats().emitted_bytes, total * len as u64);
            assert!(tx.take_output().is_none());
        }
        "full" => {
            for i in 0..64 {
                frame[14] = i;
                rx.inject(&frame).unwrap();
            }
            frame[14] = 255;
            measure(
                || assert_eq!(rx.inject(black_box(&frame)), Err(Reject::Full)),
                rounds,
            );
            assert_eq!(rx.stats().full, total);
            assert_eq!(rx.stats().accepted, 64);
            assert_eq!(rx.queued(), 64);
            for i in 0..64 {
                assert_eq!(rx.receiver().pop().unwrap()[14], i);
            }
            rx.inject(&frame).unwrap();
            assert_eq!(rx.receiver().pop(), Some(frame.as_slice()));
        }
        _ => panic!("unknown workload"),
    }
    if mode != "full" {
        assert_eq!(rx.stats().accepted, total);
        assert_eq!(rx.stats().full, 0);
    }
    assert_eq!(rx.queued(), 0);
    assert_eq!(rx.stats().emitted_bytes, 0);
    assert!(rx.take_output().is_none());
}
