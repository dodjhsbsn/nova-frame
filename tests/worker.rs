use std::io::Write;
use std::process::{Command, Output, Stdio};

fn worker(input: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_nova-frame"))
        .arg("ingress")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut writer = child.stdin.take().unwrap();
    writer.write_all(input).unwrap();
    drop(writer);
    child.wait_with_output().unwrap()
}

fn frame(tag: u16) -> [u8; 60] {
    let mut f = [0xb7; 60];
    f[..12].copy_from_slice(&[2, 0, 0, 0, 0, 2, 2, 0, 0, 0, 0, 1]);
    f[12..14].copy_from_slice(&tag.to_be_bytes());
    f
}

#[test]
fn process_pressure_recovery_and_metadata_only() {
    let mut buf = b"NVR1\x10\x00".to_vec();
    let mut want = Vec::new();
    for n in 0..4096 {
        match n {
            0..64 => {
                buf.extend([0, 60]);
                buf.extend(frame(0x88b5));
                want.extend([0, n as u8 + 1]);
            }
            64..4029 => {
                buf.extend([0, 60]);
                buf.extend(frame(0x88b5));
                want.extend([7, 64]);
            }
            4029 => {
                buf.extend([0, 60]);
                buf.extend(frame(0x0800));
                want.extend([6, 64]);
            }
            4030..4094 => {
                buf.extend([0, 0]);
                want.extend([8, (4093 - n) as u8]);
            }
            4094 => {
                buf.extend([0, 0]);
                want.extend([9, 0]);
            }
            _ => {
                buf.extend([0, 60]);
                buf.extend(frame(0x88b5));
                want.extend([0, 1]);
            }
        }
    }
    let result = worker(&buf);
    assert!(result.status.success());
    assert_eq!(result.stdout.len(), 8192);
    assert!(result.stdout == want);
    assert!(result.stderr.is_empty());
}

#[test]
fn reject_corruption_without_emitting_partial_results() {
    let mut buf = b"NVR1\x00\x01\x00\x3c".to_vec();
    buf.extend(frame(0x88b5));
    let mut trailing = buf.clone();
    trailing.push(0);
    let mut magic = buf.clone();
    magic[0] = 0;
    let mut truncated = buf.clone();
    truncated[5] = 2;
    truncated.extend([0, 60, 0xb7]);
    for bad in [trailing, magic, truncated, b"NVR1\x00\x01\xff\xff".to_vec()] {
        let result = worker(&bad);
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stdout.is_empty());
        assert!(result.stderr.len() < 100 && !result.stderr.contains(&0xb7));
    }
    let fresh = worker(&buf);
    assert_eq!(fresh.stdout, [0, 1]);
}

#[test]
fn maximum_batch_requires_a_clean_end() {
    // At the largest legal input, even the last byte still matters.
    let mut batch = b"NVR1\x10\x00".to_vec();
    let mut raw = [0xb7; 1514];
    raw[..60].copy_from_slice(&frame(0x88b5));
    let mut expected = Vec::new();
    for n in 0..4096 {
        batch.extend([0x05, 0xea]);
        batch.extend_from_slice(&raw);
        expected.extend(if n < 64 { [0, n as u8 + 1] } else { [7, 64] });
    }
    let len = batch.len();
    let valid = worker(&batch);
    assert!(valid.status.success() && valid.stderr.is_empty());
    assert_eq!(valid.stdout, expected);

    batch.push(0);
    for size in [len - 1, len + 1] {
        let bad = worker(&batch[..size]);
        assert_eq!(bad.status.code(), Some(1));
        assert!(bad.stdout.is_empty(), "partial report for size={size}");
        assert!(bad.stderr.len() < 100 && !bad.stderr.contains(&0xb7));
    }
}
