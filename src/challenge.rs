//! Offline test driver. The reference FIFO and generated inputs are independent
//! of the production parser, queue layout and encoder.
use super::{A, B};
use nova_frame::*;
use std::collections::VecDeque;

// Deterministic test stream only.
struct Stream(u64);
impl Stream {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 16
    }
}

pub(crate) fn expected(buf: &[u8], full: bool) -> Result<(), Reject> {
    if buf.len() < 60 || buf.len() > 1514 {
        return Err(Reject::Length);
    }
    match (buf[12], buf[13]) {
        (0..=5, _) => return Err(Reject::NotEthernetII),
        (129, 0) | (136, 168) | (145, 0) => return Err(Reject::Tagged),
        _ => (),
    }
    if buf[..6] != B {
        return Err(Reject::Destination);
    }
    if buf[6] % 2 == 1 || buf[6..12] == [0; 6] || buf[6..12] == B {
        return Err(Reject::Source);
    }
    if buf[12..14] != [136, 181] {
        return Err(Reject::Protocol);
    }
    if full {
        return Err(Reject::Full);
    }
    Ok(())
}

fn make_frame(buf: &mut [u8], rng: &mut Stream, step: u32) -> usize {
    let bits = rng.next();
    let n = match bits % 12 {
        0 => 0,
        1 => 59,
        2 => 60,
        3 => 1514,
        4 => 1515,
        _ => (rng.next() % 1536) as usize,
    };
    buf[..14].copy_from_slice(&[2, 0, 0, 0, 0, 2, 2, 0, 0, 0, 0, 1, 136, 181]);
    buf[14..18].copy_from_slice(&step.to_be_bytes());
    for chunk in buf[18..n.max(18)].chunks_mut(8) {
        chunk.copy_from_slice(&rng.next().to_le_bytes()[..chunk.len()]);
    }
    match rng.next() % 12 {
        0 => buf[12..14].copy_from_slice(&[129, 0]),
        1 => buf[12..14].copy_from_slice(&[0, 1]),
        2 => buf[6] |= 1,
        3 => buf[0..6].fill(255),
        4 => buf[12..14].copy_from_slice(&(rng.next() as u16).to_be_bytes()),
        5 => {
            for b in &mut buf[..14] {
                *b = rng.next() as u8;
            }
        }
        6 => buf[6..12].copy_from_slice(&B),
        _ => (),
    }
    n
}

pub fn decision_code(observed: &Result<(), Reject>) -> u8 {
    match observed {
        Ok(()) => 0,
        Err(Reject::Length) => 1,
        Err(Reject::NotEthernetII) => 2,
        Err(Reject::Tagged) => 3,
        Err(Reject::Destination) => 4,
        Err(Reject::Source) => 5,
        Err(Reject::Protocol) => 6,
        Err(Reject::Full) => 7,
    }
}

pub fn replay(seed: u64, rounds: u32) -> Stats {
    run_trace(seed, rounds, |_, _, _| {})
}

pub fn run_trace(seed: u64, rounds: u32, mut emit: impl FnMut(u8, usize, usize)) -> Stats {
    let mut rng = Stream(seed);
    let mut port = Port::new(B).unwrap();
    let mut fifo = VecDeque::with_capacity(64);
    let mut model = Stats::default();
    let mut buf = [0u8; 1536];
    for step in 0..rounds {
        let n = make_frame(&mut buf, &mut rng, step);
        let input = &buf[..n];
        let outcome = expected(input, fifo.len() == 64);
        let observed = port.inject(input);
        assert_eq!(observed, outcome, "rx seed={seed} step={step}");
        let decision = decision_code(&observed);
        match outcome {
            Ok(()) => {
                fifo.push_back(input.to_vec());
                model.accepted += 1;
            }
            Err(Reject::Length | Reject::NotEthernetII | Reject::Tagged) => model.malformed += 1,
            Err(Reject::Full) => model.full += 1,
            Err(_) => model.denied += 1,
        }
        if rng.next().is_multiple_of(4) {
            let item = fifo.pop_front();
            assert!(
                port.receiver().pop() == item.as_deref(),
                "fifo seed={seed} step={step}"
            );
        }
        let mode = rng.next() % 8;
        let limit = if mode == 1 { 1514 } else { 60 };
        if mode != 0 {
            port.authorize(A, limit).unwrap();
        }
        if mode == 2 {
            port.revoke();
        }
        if mode == 3 {
            let _unused = port.sender();
        }
        let dst = if mode == 4 { B } else { A };
        let tag = if mode == 5 { 0x0800 } else { 0x88b5 };
        let len = if mode == 7 {
            (rng.next() % 47) as usize
        } else {
            n
        };
        let wanted = match mode {
            0 | 2 | 3 => Err(TxError::NoPermit),
            4 => Err(TxError::Destination),
            5 => Err(TxError::Protocol),
            _ if len + 14 > limit => Err(TxError::Budget),
            _ => Ok((len + 14).max(60)),
        };
        let mut tx = port.sender();
        assert_eq!(
            tx.send(dst, tag, &buf[..len]),
            wanted,
            "tx seed={seed} step={step}"
        );
        assert_eq!(
            tx.send(A, 0x88b5, &[]),
            Err(TxError::NoPermit),
            "reuse seed={seed} step={step}"
        );
        let output = port.take_output();
        assert_eq!(
            output.map(<[u8]>::len),
            wanted.ok(),
            "wire seed={seed} step={step}"
        );
        if let Some(bytes) = output {
            assert_eq!(
                bytes[..14],
                [2, 0, 0, 0, 0, 1, 2, 0, 0, 0, 0, 2, 136, 181],
                "header seed={seed} step={step}"
            );
            assert!(
                bytes[14..14 + len] == buf[..len],
                "body seed={seed} step={step}"
            );
            assert!(
                bytes[14 + len..].iter().all(|b| *b == 0),
                "padding seed={seed} step={step}"
            );
            model.emitted_bytes += bytes.len() as u64;
        }
        let wire = output.map_or(0, <[u8]>::len);
        emit(decision, port.queued(), wire);
        assert_eq!(port.stats(), model, "stats seed={seed} step={step}");
        assert_eq!(port.queued(), fifo.len(), "depth seed={seed} step={step}");
    }
    while let Some(item) = fifo.pop_front() {
        assert!(
            port.receiver().pop() == Some(item.as_slice()),
            "drain seed={seed}"
        );
    }
    assert!(port.receiver().pop().is_none());
    model
}

#[test]
fn replay_seeds() {
    for seed in [0, 42, 20261227, u64::MAX] {
        let stats = replay(seed, 10_000);
        assert_eq!(stats, replay(seed, 10_000));
        assert!(stats.malformed > 0 && stats.denied > 0 && stats.emitted_bytes > 0);
    }
}
