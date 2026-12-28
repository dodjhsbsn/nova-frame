use nova_frame::*;
const A: Mac = [2, 0, 0, 0, 0, 1];
const B: Mac = [2, 0, 0, 0, 0, 2];
const GROUP: Mac = [1, 0, 0, 0, 0, 1];

#[test]
fn paired_grants_are_restricted_and_revoke_on_mismatch() {
    let other = [2, 0, 0, 0, 0, 3];
    for bad in [A, GROUP, [0; 6], [255; 6]] {
        assert!(Port::paired(A, bad).is_none());
    }
    let mut port = Port::paired(A, B).unwrap();
    port.authorize(B, MAX).unwrap();
    assert_eq!(port.authorize(other, MAX), Err(TxError::Destination));
    assert_eq!(
        port.sender().send(B, EXPERIMENT, b"x"),
        Err(TxError::NoPermit)
    );
    assert!(port.take_output().is_none());
    let mut input = example();
    input[6..12].copy_from_slice(&other);
    let mut receiver = Port::paired(B, A).unwrap();
    assert_eq!(receiver.inject(&input), Err(Reject::Source));
    assert_eq!(receiver.stats().denied, 1);
    assert_eq!(receiver.queued(), 0);
    assert_eq!(receiver.inject(&example()), Ok(()));
    assert_eq!(Port::new(B).unwrap().inject(&input), Ok(()));
}

fn example() -> [u8; 60] {
    let mut buf = [0; 60];
    buf[..16].copy_from_slice(&[2, 0, 0, 0, 0, 2, 2, 0, 0, 0, 0, 1, 0x88, 0xb5, 7, 0]);
    buf
}

#[test]
fn all_lengths_and_types() {
    let mut buf = [0; 1516];
    buf[..60].copy_from_slice(&example());
    for n in 0..=1516 {
        assert_eq!(
            parse(&buf[..n]).is_ok(),
            (60..=1514).contains(&n),
            "len {n}"
        );
    }
    let mut b = Port::new(B).unwrap();
    for tag in 0..=u16::MAX {
        buf[12..14].copy_from_slice(&tag.to_be_bytes());
        assert_eq!(
            parse(&buf[..60]).is_ok(),
            tag >= 1536 && !matches!(tag, 0x8100 | 0x88a8 | 0x9100)
        );
        assert_eq!(b.inject(&buf[..60]).is_ok(), tag == 0x88b5, "tag {tag}");
    }
    assert_eq!(b.queued(), 1);
    assert_eq!(b.receiver().pop(), Some(example().as_slice()));
}

#[test]
fn reject_wrong_addresses_and_spoofed_reply() {
    let mut b = Port::new(B).unwrap();
    for invalid in [[0; 6], [255; 6], GROUP, B] {
        let mut buf = example();
        buf[6..12].copy_from_slice(&invalid);
        assert_eq!(b.inject(&buf), Err(Reject::Source));
        assert_eq!(b.authorize(invalid, 60), Err(TxError::Destination));
        if invalid != B {
            assert!(Port::new(invalid).is_none());
        }
    }
    for dst in [[0; 6], [255; 6], GROUP, A] {
        let mut buf = example();
        buf[..6].copy_from_slice(&dst);
        assert_eq!(b.inject(&buf), Err(Reject::Destination));
    }
    assert_eq!(b.queued(), 0);
    b.inject(&example()).unwrap();
    let claimed_src = parse(b.receiver().pop().unwrap()).unwrap().src;
    assert_eq!(
        b.sender().send(claimed_src, EXPERIMENT, &[]),
        Err(TxError::NoPermit)
    );
    assert_eq!(b.stats().emitted_bytes, 0);
    assert!(b.take_output().is_none());
}

#[test]
fn failure_consumes_permit() {
    let mut a = Port::new(A).unwrap();
    for (dst, tag, size, error) in [
        (A, EXPERIMENT, 1, TxError::Destination),
        (B, 0x88b6, 1, TxError::Protocol),
        (B, EXPERIMENT, 47, TxError::Budget),
        (B, EXPERIMENT, 1501, TxError::Budget),
    ] {
        a.authorize(B, 60).unwrap();
        let mut sender = a.sender();
        assert_eq!(sender.send(dst, tag, &vec![5; size]), Err(error));
        assert_eq!(sender.send(B, EXPERIMENT, &[]), Err(TxError::NoPermit));
        assert!(a.take_output().is_none());
        assert_eq!(a.stats().emitted_bytes, 0);
    }
}

#[test]
fn no_inheritance_between_sender_handles() {
    let mut a = Port::new(A).unwrap();
    a.authorize(B, 60).unwrap();
    {
        let _unused = a.sender();
    }
    assert_eq!(a.sender().send(B, EXPERIMENT, &[]), Err(TxError::NoPermit));
    assert!(a.take_output().is_none());
}

#[test]
fn replacement_and_revocation_fail_closed() {
    let mut a = Port::new(A).unwrap();
    for size in [0, 59, 1515, usize::MAX] {
        a.authorize(B, MAX).unwrap();
        assert_eq!(a.authorize(B, size), Err(TxError::Budget));
        assert_eq!(a.sender().send(B, EXPERIMENT, &[]), Err(TxError::NoPermit));
    }
    a.authorize(B, MAX).unwrap();
    a.revoke();
    assert_eq!(a.sender().send(B, EXPERIMENT, &[]), Err(TxError::NoPermit));
    assert!(a.take_output().is_none());
}

#[test]
fn wire_backpressure_and_padding() {
    let mut a = Port::new(A).unwrap();
    a.authorize(B, 1514).unwrap();
    let mut sender = a.sender();
    assert_eq!(sender.send(B, EXPERIMENT, &[99; 1500]), Ok(1514));
    assert_eq!(sender.send(B, EXPERIMENT, &[]), Err(TxError::NoPermit));
    a.authorize(B, 60).unwrap();
    assert_eq!(a.sender().send(B, EXPERIMENT, &[1]), Err(TxError::Busy));
    assert_eq!(&a.take_output().unwrap()[14..], &[99; 1500]);
    assert_eq!(a.sender().send(B, EXPERIMENT, &[1]), Err(TxError::NoPermit));
    a.authorize(B, 60).unwrap();
    assert_eq!(a.sender().send(B, EXPERIMENT, &[7, 0]), Ok(60));
    assert_eq!(a.take_output(), Some(example().as_slice()));
    assert!(a.take_output().is_none());
    assert_eq!(a.stats().emitted_bytes, 1574);
}

#[test]
fn million_queue_pressure_and_recovery() {
    let mut b = Port::new(B).unwrap();
    let mut raw = example();
    for id in 0..1_000_000u32 {
        raw[14..18].copy_from_slice(&id.to_be_bytes());
        let outcome = b.inject(&raw);
        assert_eq!(outcome, if id < 64 { Ok(()) } else { Err(Reject::Full) });
    }
    assert_eq!(
        b.stats(),
        Stats {
            accepted: 64,
            full: 999_936,
            ..Stats::default()
        }
    );
    assert_eq!(b.queued(), 64);
    for id in 0..64u32 {
        assert_eq!(&b.receiver().pop().unwrap()[14..18], &id.to_be_bytes());
    }
    assert!(b.receiver().pop().is_none());
    b.inject(&example()).unwrap();
    assert_eq!(b.receiver().pop(), Some(example().as_slice()));
}

#[test]
fn every_wire_budget_replaces_the_previous_limit() {
    let mut a = Port::paired(A, B).unwrap();
    let body = [0xa5; 1501];
    let mut total = 0;
    for limit in 60..=1514 {
        let capacity = limit - 14;
        a.authorize(B, 1514).unwrap();
        a.authorize(B, limit).unwrap();
        let mut tx = a.sender();
        assert_eq!(
            tx.send(B, EXPERIMENT, &body[..capacity + 1]),
            Err(TxError::Budget),
            "limit={limit}"
        );
        assert_eq!(tx.send(B, EXPERIMENT, &[]), Err(TxError::NoPermit));
        assert!(a.take_output().is_none());

        a.authorize(B, 60).unwrap();
        a.authorize(B, limit).unwrap();
        assert_eq!(
            a.sender().send(B, EXPERIMENT, &body[..capacity]),
            Ok(limit),
            "limit={limit}"
        );
        let raw = a.take_output().unwrap();
        assert_eq!(&raw[..14], &example()[..14]);
        assert_eq!(&raw[14..], &body[..capacity]);
        total += limit as u64;
        assert_eq!(a.stats().emitted_bytes, total);
    }
}

#[test]
fn receive_pressure_preserves_permits_and_pending_output() {
    // Cross all four permit / pending-output states with a full, wrapping FIFO.
    for pending in [false, true] {
        for granted in [false, true] {
            let mut b = Port::paired(B, A).unwrap();
            if pending {
                b.authorize(A, 60).unwrap();
                b.sender().send(A, EXPERIMENT, b"old").unwrap();
            }
            if granted {
                b.authorize(A, 60).unwrap();
            }
            let mut input = example();
            for id in 0..192u8 {
                input[14] = id;
                if id >= 64 {
                    assert_eq!(b.inject(&input), Err(Reject::Full));
                    let mut wrong = input;
                    wrong[11] = 3;
                    assert_eq!(b.inject(&wrong), Err(Reject::Source));
                    assert_eq!(b.inject(&input[..59]), Err(Reject::Length));
                    let mut oldest = example();
                    oldest[14] = id - 64;
                    assert_eq!(b.receiver().pop(), Some(oldest.as_slice()));
                }
                b.inject(&input).unwrap();
            }
            assert_eq!(b.queued(), 64);
            assert_eq!(
                b.stats(),
                Stats {
                    accepted: 192,
                    full: 128,
                    denied: 128,
                    malformed: 128,
                    emitted_bytes: if pending { 60 } else { 0 },
                }
            );
            let wanted = match (granted, pending) {
                (false, _) => Err(TxError::NoPermit),
                (true, true) => Err(TxError::Busy),
                (true, false) => Ok(60),
            };
            assert_eq!(b.sender().send(A, EXPERIMENT, b"new"), wanted);
            if pending || granted {
                let mut wire = [0; 60];
                wire[..6].copy_from_slice(&A);
                wire[6..12].copy_from_slice(&B);
                wire[12..14].copy_from_slice(&[0x88, 0xb5]);
                wire[14..17].copy_from_slice(if pending { b"old" } else { b"new" });
                assert_eq!(b.take_output(), Some(wire.as_slice()));
            }
            assert!(b.take_output().is_none());
            assert_eq!(b.sender().send(A, EXPERIMENT, &[]), Err(TxError::NoPermit));
            for id in 128..192 {
                input[14] = id;
                assert_eq!(b.receiver().pop(), Some(input.as_slice()));
            }
            assert!(b.receiver().pop().is_none());
        }
    }
}
