//! Mutate synthetic NVR1 batches and compare a fragmented reader against a slice model.
use super::*;
use crate::challenge::expected;
use std::{env, fs, panic};

struct Stream(u64);
impl Stream {
    fn pick(&mut self, bound: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 32) as usize % bound
    }

    fn batch(&mut self) -> Vec<u8> {
        let pressure = self.pick(16) == 0;
        let count = if pressure { 80 } else { 1 + self.pick(12) };
        let mut bytes = b"NVR1".to_vec();
        bytes.extend((count as u16).to_be_bytes());
        for index in 0..count {
            let (size, kind) = if pressure && index < 68 {
                (60, 0)
            } else {
                let n = [0, 0, 1, 13, 59, 60, 60, 61, 1514, self.pick(1515)][self.pick(10)];
                (n, self.pick(12))
            };
            bytes.extend((size as u16).to_be_bytes());
            let start = bytes.len();
            bytes.extend([2, 0, 0, 0, 0, 2, 2, 0, 0, 0, 0, 1, 0x88, 0xb5]);
            let header = &mut bytes[start..];
            match kind {
                1 => header[12] = 5,
                2 => header[12..].copy_from_slice(&[0x91, 0]),
                3 => header[0] = 1,
                4 => header[6..12].fill(0),
                5 => header[12] = 8,
                6 => header[11] = 2,
                7 => header[6] |= 1,
                8 => header[self.pick(14)] ^= 1 << self.pick(8),
                _ => (),
            }
            bytes.resize(start + size, self.pick(256) as u8);
        }
        let pos = self.pick(bytes.len());
        match self.pick(12) {
            0 => bytes.truncate(pos),
            1 => bytes.insert(pos, self.pick(256) as u8),
            2 => {
                bytes.remove(pos);
            }
            3 => bytes[4..6].copy_from_slice(&[0x10, self.pick(2) as u8]),
            4 => bytes[6..8].copy_from_slice(&[5, 235]),
            5 => bytes.push(0),
            6 => bytes[self.pick(4)] ^= 1,
            7 | 8 => bytes[pos] ^= 1 << self.pick(8),
            _ => (),
        }
        bytes
    }
}

// Decode the mutated bytes from scratch. Do not assume any mutation is invalid.
fn model(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut rest = bytes.strip_prefix(b"NVR1")?;
    let count = u16::from_be_bytes(rest.split_off(..2)?.try_into().ok()?);
    if !(1..=4096).contains(&count) {
        return None;
    }
    let mut depth = 0u8;
    let mut report = Vec::new();
    for _ in 0..count {
        let n = u16::from_be_bytes(rest.split_off(..2)?.try_into().ok()?) as usize;
        if n > 1514 {
            return None;
        }
        let raw = rest.split_off(..n)?;
        let code = if n == 0 {
            if depth == 0 {
                9
            } else {
                depth -= 1;
                8
            }
        } else {
            let verdict = expected(raw, depth == 64);
            depth += u8::from(verdict.is_ok());
            decision_code(&verdict)
        };
        report.extend([code, depth]);
    }
    rest.is_empty().then_some(report)
}

struct Fragments<'a> {
    rest: &'a [u8],
    chunk: usize,
    interrupt_after: Option<usize>,
}

impl Read for Fragments<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut n = buf.len().min(self.chunk);
        if let Some(left) = self.interrupt_after {
            if left == 0 {
                self.interrupt_after = None;
                return Err(io::ErrorKind::Interrupted.into());
            }
            n = n.min(left);
            self.interrupt_after = Some(left - n);
        }
        self.rest.read(&mut buf[..n])
    }
}

#[test]
fn mutated_batches() {
    let seed = env::var("NOVA_FUZZ_SEED")
        .ok()
        .map(|v| v.parse::<u64>().unwrap());
    let cases = if seed.is_some() { 100_000 } else { 512 };
    let seed = seed.unwrap_or(20261228);
    let mut valid = 0;
    let mut codes = [0u64; 10];
    for index in 0..cases {
        let case_seed = seed.wrapping_add(index);
        let mut rng = Stream(case_seed);
        let data = rng.batch();
        let chunk = [1, 2, 7, 63, 1514][rng.pick(5)];
        let offset = if rng.pick(2) == 0 {
            data.len()
        } else {
            rng.pick(data.len() + 1)
        };
        let want = model(&data);
        let mut out = Vec::new();
        let result = panic::catch_unwind(panic::AssertUnwindSafe(|| {
            serve(
                Fragments {
                    rest: &data,
                    chunk,
                    interrupt_after: Some(offset),
                },
                &mut out,
            )
        }));
        let matched = match (&want, &result) {
            (Some(rows), Ok(Ok(()))) => rows == &out,
            (None, Ok(Err(e))) => {
                out.is_empty()
                    && matches!(
                        e.kind(),
                        io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
                    )
            }
            _ => false,
        };
        if !matched {
            let file = format!("target/fuzz-{case_seed}.bin");
            fs::create_dir_all("target").unwrap();
            fs::write(&file, &data).unwrap();
            panic!(
                "seed={seed} index={index} case_seed={case_seed} chunk={chunk} interrupt={offset} sample={file} expected_len={:?} actual_len={} result={result:?}",
                want.as_ref().map(Vec::len),
                out.len()
            );
        }
        if let Some(rows) = want {
            valid += 1;
            for row in rows.chunks_exact(2) {
                codes[row[0] as usize] += 1;
            }
        }
    }
    assert!(valid > 0 && valid < cases);
    if cases == 100_000 {
        assert!(codes.iter().all(|&n| n > 0));
    }
    println!(
        "PASS fuzz seed={seed} cases={cases} valid={valid} rejected={} codes={codes:?}",
        cases - valid
    );
}
