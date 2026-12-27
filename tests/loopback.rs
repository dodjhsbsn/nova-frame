use std::io::Read;
use std::net::{Ipv4Addr, UdpSocket};
use std::process::{Command, Stdio};
use std::time::Duration;

fn socket() -> UdpSocket {
    UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap()
}

fn frame(size: usize) -> Vec<u8> {
    let mut bytes = vec![0xad; size];
    if size >= 14 {
        bytes[..14].copy_from_slice(&[2, 0, 0, 0, 0, 2, 2, 0, 0, 0, 0, 1, 0x88, 0xb5]);
    }
    bytes
}

fn run(count: usize, send: impl FnOnce(&UdpSocket, u16), success: bool) -> Vec<u8> {
    let src = socket();
    let mut child = Command::new(env!("CARGO_BIN_EXE_nova-frame"))
        .args([
            "loop-rx",
            &src.local_addr().unwrap().port().to_string(),
            &count.to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut addr = [0; 2];
    child
        .stdout
        .as_mut()
        .unwrap()
        .read_exact(&mut addr)
        .unwrap();
    let port = u16::from_be_bytes(addr);
    assert_ne!(port, 0);
    src.connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    send(&src, port);
    let result = child.wait_with_output().unwrap();
    assert_eq!(result.status.code(), Some(if success { 0 } else { 1 }));
    if !success {
        assert!(result.stdout.is_empty());
    }
    src.set_read_timeout(Some(Duration::from_millis(60)))
        .unwrap();
    let err = src.recv(&mut [0u8; 1500]).unwrap_err();
    assert!(matches!(
        err.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    ));
    result.stdout
}

#[test]
fn rejects_peer_mismatch() {
    let got = run(
        2,
        |src, port| {
            let stranger = socket();
            stranger
                .send_to(&frame(61), (Ipv4Addr::LOCALHOST, port))
                .unwrap();
            let mut wrong = frame(60);
            wrong[11] = 3;
            src.send(&wrong).unwrap();
            src.send(&frame(60)).unwrap();
        },
        true,
    );
    assert_eq!(got, [5, 0, 60, 0, 0, 60]);
}

#[test]
fn no_truncation_to_valid_prefix() {
    let cases = [
        (0usize, 1u8),
        (59, 1),
        (60, 0),
        (1514, 0),
        (1515, 1),
        (4096, 1),
        (60, 0),
    ];
    let got = run(
        cases.len(),
        |src, _| {
            for (size, _) in cases {
                src.send(&frame(size)).unwrap();
            }
        },
        true,
    );
    let expected: Vec<_> = cases
        .into_iter()
        .flat_map(|(size, code)| [code, (size >> 8) as u8, size as u8])
        .collect();
    assert_eq!(got, expected);
}

#[test]
fn extra_datagram_voids_report() {
    run(
        1,
        |src, _| {
            src.send(&frame(60)).unwrap();
            src.send(&frame(60)).unwrap();
        },
        false,
    );
}

#[test]
fn timeout_voids_report() {
    run(
        2,
        |src, _| {
            src.send(&frame(60)).unwrap();
        },
        false,
    );
}

#[test]
fn invalid_controls_never_announce_listener() {
    for (port, count) in [("0", "1"), ("99999", "2"), ("1025", "0"), ("1025", "65")] {
        let out = Command::new(env!("CARGO_BIN_EXE_nova-frame"))
            .args(["loop-rx", port, count])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
    }
}

#[test]
fn two_process_demo() {
    let out = Command::new(env!("CARGO_BIN_EXE_nova-frame"))
        .arg("loopback")
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().trim(),
        "PASS loopback 127.0.0.1 | denied=5 accepted=2 bytes=1574"
    );
}
