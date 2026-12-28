//! Offline, receive-only worker. The caller supplies a bounded byte stream,
//! never a port, permit, interface name or network destination.
use crate::{B, challenge::decision_code};
use nova_frame::{MAX, Port};
use std::io::{self, Read, Write};

const MAX_RECORDS: usize = 4096;

#[cfg(test)]
mod fuzz;

// Match read_exact's handling of transient interruptions. Only a successful
// zero-byte read proves that there is no trailing data.
fn has_suffix(input: &mut impl Read) -> io::Result<bool> {
    loop {
        match input.read(&mut [0u8]) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            result => return result.map(|n| n != 0),
        }
    }
}

pub fn serve(mut input: impl Read, mut output: impl Write) -> io::Result<()> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let mut magic = [0; 4];
    input.read_exact(&mut magic)?;
    if &magic != b"NVR1" {
        return Err(invalid());
    }
    let mut size = [0; 2];
    input.read_exact(&mut size)?;
    let count = usize::from(u16::from_be_bytes(size));
    if !(1..=MAX_RECORDS).contains(&count) {
        return Err(invalid());
    }

    let mut port = Port::new(B).expect("fixed unicast address");
    let mut frame = [0; MAX];
    // Stage all metadata. An invalid suffix must not produce a valid-looking prefix.
    let mut report = [0; MAX_RECORDS * 2];
    for row in report[..count * 2].chunks_exact_mut(2) {
        input.read_exact(&mut size)?;
        let len = usize::from(u16::from_be_bytes(size));
        if len == 0 {
            row[0] = if port.receiver().pop().is_some() {
                8
            } else {
                9
            };
        } else {
            let raw = frame.get_mut(..len).ok_or_else(invalid)?;
            input.read_exact(raw)?;
            row[0] = decision_code(&port.inject(raw));
        }
        row[1] = port.queued() as u8;
    }
    if has_suffix(&mut input)? || port.take_output().is_some() || port.stats().emitted_bytes != 0 {
        return Err(invalid());
    }
    output.write_all(&report[..2 * count])?;
    output.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    struct Short<'a>(&'a [u8]);
    impl Read for Short<'_> {
        fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
            self.0.read(&mut dst[..1])
        }
    }

    fn sample() -> Vec<u8> {
        let mut data = b"NVR1\x00\x03\x00\x3c".to_vec();
        data.extend(B);
        data.extend(crate::A);
        data.extend([0x88, 0xb5]);
        data.extend([0xc5; 46]);
        data.extend([0; 4]);
        data
    }

    #[test]
    fn reject_partial_record_and_suffix() {
        let mut bytes = sample();
        let mut out = Vec::new();
        for n in 0..bytes.len() {
            assert!(serve(&bytes[..n], &mut out).is_err());
            assert!(out.is_empty());
        }
        serve(Short(&bytes), &mut out).unwrap();
        assert_eq!(out, [0, 1, 8, 0, 9, 0]);
        out.clear();
        bytes.push(0);
        assert!(serve(&bytes[..], &mut out).is_err());
        assert!(out.is_empty());
    }

    #[test]
    fn reject_oversized_before_reading_body() {
        let mut stream = Cursor::new(b"NVR1\x00\x01\x05\xebBODY");
        let mut out = Vec::new();
        assert_eq!(
            serve(&mut stream, &mut out).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(stream.position(), 8);
        assert!(out.is_empty());
        for count in [0u16, 4097, 65535] {
            let mut bytes = b"NVR1".to_vec();
            bytes.extend(count.to_be_bytes());
            bytes.extend([0, 0]);
            let mut input = Cursor::new(bytes);
            assert_eq!(
                serve(&mut input, &mut out).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
            assert_eq!(input.position(), 6);
            assert!(out.is_empty());
        }
    }

    #[test]
    fn read_error_is_not_a_clean_eof() {
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::ErrorKind::ConnectionReset.into())
            }
        }

        let bytes = sample();
        // Include the EOF probe after the final complete record.
        for n in 0..=bytes.len() {
            let mut out = Vec::new();
            let error = serve(bytes[..n].chain(Broken), &mut out).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::ConnectionReset, "offset={n}");
            assert!(out.is_empty(), "offset={n}");
        }
    }

    #[test]
    fn interrupted_end_check_retries_before_committing() {
        struct InterruptedOnce<'a>(&'a [u8], bool);
        impl Read for InterruptedOnce<'_> {
            fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
                if !self.1 {
                    self.1 = true;
                    return Err(io::ErrorKind::Interrupted.into());
                }
                self.0.read(dst)
            }
        }
        for suffix in [&[][..], &[1][..]] {
            let mut out = Vec::new();
            let batch = sample();
            let result = serve(
                batch.as_slice().chain(InterruptedOnce(suffix, false)),
                &mut out,
            );
            if suffix.is_empty() {
                result.unwrap();
                assert_eq!(out, [0, 1, 8, 0, 9, 0]);
            } else {
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
                assert!(out.is_empty());
            }
        }
    }

    #[test]
    fn incomplete_report_is_an_error() {
        let bytes = sample();
        for capacity in 0..6 {
            let mut sink = [0; 6];
            let error = serve(&bytes[..], &mut sink[..capacity]).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::WriteZero);
        }
    }
}
