//! Localhost transport for Ethernet II fixtures. No raw sockets, DNS or routes.
use crate::{A, B, challenge::decision_code};
use nova_frame::{EXPERIMENT, MAX, MIN, Port, TxError};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, UdpSocket};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const SESSION: Duration = Duration::from_secs(2);
const QUIET: Duration = Duration::from_millis(80);
const MAX_BATCH: usize = 64;

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn bind() -> io::Result<UdpSocket> {
    UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
}

fn pair(socket: &UdpSocket, peer: u16) -> io::Result<()> {
    if peer == 0 || peer == socket.local_addr()?.port() {
        return Err(invalid());
    }
    socket.connect((Ipv4Addr::LOCALHOST, peer))
}

/// Only the local supervisor chooses the sender port and batch size.
/// Output starts with our bound port in big endian, followed on success by
/// one [decision, size_hi, size_lo] per datagram. Never reflect UDP traffic.
pub fn receive(peer: u16, count: usize, mut report: impl Write) -> io::Result<()> {
    if !(1..=MAX_BATCH).contains(&count) {
        return Err(invalid());
    }
    let socket = bind()?;
    pair(&socket, peer)?;
    let mut rx = Port::paired(B, A).ok_or_else(invalid)?;
    let expected = socket.peer_addr()?;
    let mut rows = [0; MAX_BATCH * 3];
    // The entire UDP datagram must fit. A MAX-sized buffer can silently
    // truncate oversized messages to a valid Ethernet prefix on some OSes.
    let mut buf = [0u8; 65535];
    report.write_all(&socket.local_addr()?.port().to_be_bytes())?;
    report.flush()?;
    let until = Instant::now() + SESSION;
    for row in rows[..3 * count].chunks_exact_mut(3) {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        socket.set_read_timeout(Some(left))?;
        let (size, from) = socket.recv_from(&mut buf)?;
        if from != expected {
            return Err(invalid());
        }
        if Instant::now() >= until {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let verdict = rx.inject(&buf[..size]);
        row[0] = decision_code(&verdict);
        row[1..].copy_from_slice(&(size as u16).to_be_bytes());
    }
    // Detect unintended extra deliveries in this bounded observation window.
    socket.set_read_timeout(Some(QUIET))?;
    match socket.recv(&mut buf) {
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
            ) => {}
        Err(e) => return Err(e),
        Ok(_) => return Err(invalid()),
    }
    if rx.take_output().is_some() || rx.stats().emitted_bytes != 0 {
        return Err(invalid());
    }
    report.write_all(&rows[..3 * count])?;
    report.flush()
}

/// A send attempt has one of three outcomes: local denial, full write, or
/// permanent transport failure. Failed writes must never be retried implicitly.
struct Link<F> {
    port: Port,
    output: Option<F>,
}

impl<F: FnMut(&[u8]) -> io::Result<usize>> Link<F> {
    fn new(output: F) -> Self {
        Self {
            port: Port::paired(A, B).expect("fixed unicast addresses"),
            output: Some(output),
        }
    }

    fn allow(&mut self, limit: usize) -> io::Result<()> {
        if self.output.is_none() {
            return Err(io::ErrorKind::NotConnected.into());
        }
        self.port.authorize(B, limit).map_err(|_| invalid())
    }

    fn attempt(
        &mut self,
        dst: [u8; 6],
        protocol: u16,
        data: &[u8],
    ) -> io::Result<Result<usize, TxError>> {
        let Some(mut write) = self.output.take() else {
            return Err(io::ErrorKind::NotConnected.into());
        };
        let decision = self.port.sender().send(dst, protocol, data);
        if let Ok(len) = decision {
            let raw = self.port.take_output().ok_or_else(invalid)?;
            if raw.len() != len || write(raw)? != len {
                return Err(io::ErrorKind::WriteZero.into());
            }
        }
        self.output = Some(write);
        Ok(decision)
    }
}

pub fn demo() -> io::Result<()> {
    let socket = bind()?;
    socket.set_write_timeout(Some(SESSION))?;
    let mut child = Command::new(std::env::current_exe()?)
        .args(["loop-rx", &socket.local_addr()?.port().to_string(), "2"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let result = (|| {
        let mut pipe = child.stdout.take().ok_or_else(invalid)?;
        let mut addr = [0; 2];
        pipe.read_exact(&mut addr)?;
        pair(&socket, u16::from_be_bytes(addr))?;
        let mut tx = Link::new(|data: &[u8]| socket.send(data));
        let mut check = |budget: Option<usize>, dst, tag, data: &[u8], wanted| -> io::Result<()> {
            if let Some(limit) = budget {
                tx.allow(limit)?;
            }
            if tx.attempt(dst, tag, data)? != wanted {
                return Err(invalid());
            }
            Ok(())
        };
        check(None, B, EXPERIMENT, b"denied", Err(TxError::NoPermit))?;
        check(
            Some(MIN),
            A,
            EXPERIMENT,
            b"wrong peer",
            Err(TxError::Destination),
        )?;
        check(Some(MIN), B, 0x0800, b"wrong type", Err(TxError::Protocol))?;
        check(Some(MIN), B, EXPERIMENT, &[0; 47], Err(TxError::Budget))?;
        check(Some(MIN), B, EXPERIMENT, b"NOVA", Ok(MIN))?;
        check(None, B, EXPERIMENT, b"repeat", Err(TxError::NoPermit))?;
        check(Some(MAX), B, EXPERIMENT, &[0xab; 1500], Ok(MAX))?;
        let mut rows = [0; 6];
        pipe.read_exact(&mut rows)?;
        if rows != [0, 0, 60, 0, 5, 234] || pipe.read(&mut [0])? != 0 {
            return Err(invalid());
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    result?;
    if !status.success() {
        return Err(invalid());
    }
    println!("PASS loopback 127.0.0.1 | denied=5 accepted=2 bytes=1574");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_failure_disables_future_grants() {
        for short in [true, false] {
            let mut calls = 0;
            let mut tx = Link::new(|raw: &[u8]| {
                calls += 1;
                if short {
                    Ok(raw.len() - 1)
                } else {
                    Err(io::ErrorKind::BrokenPipe.into())
                }
            });
            tx.allow(MIN).unwrap();
            assert!(tx.attempt(B, EXPERIMENT, b"x").is_err());
            assert!(tx.port.take_output().is_none());
            assert_eq!(
                tx.allow(MIN).unwrap_err().kind(),
                io::ErrorKind::NotConnected
            );
            assert!(tx.attempt(B, EXPERIMENT, b"x").is_err());
            assert_eq!(calls, 1);
        }
    }

    #[test]
    fn only_explicit_grant_reaches_socket() {
        let sink = bind().unwrap();
        let src = bind().unwrap();
        pair(&src, sink.local_addr().unwrap().port()).unwrap();
        pair(&sink, src.local_addr().unwrap().port()).unwrap();
        sink.set_read_timeout(Some(SESSION)).unwrap();
        let mut tx = Link::new(|raw: &[u8]| src.send(raw));
        for _ in 0..1000 {
            assert_eq!(
                tx.attempt(B, EXPERIMENT, b"no").unwrap(),
                Err(TxError::NoPermit)
            );
        }
        tx.allow(MIN).unwrap();
        assert_eq!(tx.attempt(B, EXPERIMENT, b"yes").unwrap(), Ok(MIN));
        let mut actual = [0u8; MAX + 1];
        assert_eq!(sink.recv(&mut actual).unwrap(), MIN);
        assert_eq!(
            &actual[..17],
            &[2, 0, 0, 0, 0, 2, 2, 0, 0, 0, 0, 1, 136, 181, 121, 101, 115]
        );
        assert!(actual[17..MIN].iter().all(|v| *v == 0));
        sink.set_read_timeout(Some(QUIET)).unwrap();
        assert!(matches!(
            sink.recv(&mut actual).unwrap_err().kind(),
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
        ));
    }
}
