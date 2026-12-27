//! A synchronous virtual Ethernet port. No OS networking or implicit replies.
pub type Mac = [u8; 6];
pub const MIN: usize = 60;
pub const MAX: usize = 1514;
pub const HEADER: usize = 14;
pub const SLOTS: usize = 64;
pub const EXPERIMENT: u16 = 0x88b5;

#[derive(Debug, PartialEq, Eq)]
pub enum Reject {
    Length,
    NotEthernetII,
    Tagged,
    Destination,
    Source,
    Protocol,
    Full,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Frame<'a> {
    pub dst: Mac,
    pub src: Mac,
    pub protocol: u16,
    /// Includes Ethernet padding. Do not infer an application message length.
    pub data: &'a [u8],
}

pub fn parse(raw: &[u8]) -> Result<Frame<'_>, Reject> {
    if !(MIN..=MAX).contains(&raw.len()) {
        return Err(Reject::Length);
    }
    let protocol = u16::from_be_bytes([raw[12], raw[13]]);
    match protocol {
        0..=1535 => return Err(Reject::NotEthernetII),
        0x8100 | 0x88a8 | 0x9100 => return Err(Reject::Tagged),
        _ => {}
    }
    Ok(Frame {
        dst: raw[..6].try_into().expect("checked header"),
        src: raw[6..12].try_into().expect("checked header"),
        protocol,
        data: &raw[HEADER..],
    })
}

fn unicast(mac: Mac) -> bool {
    mac != [0; 6] && mac[0] & 1 == 0
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    pub accepted: u64,
    pub malformed: u64,
    pub denied: u64,
    pub full: u64,
    pub emitted_bytes: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum TxError {
    NoPermit,
    Destination,
    Protocol,
    Budget,
    Busy,
}

struct Permit {
    dst: Mac,
    wire_limit: usize,
}

#[derive(Clone)]
struct Slot {
    bytes: [u8; MAX],
    len: usize,
}
impl Slot {
    const EMPTY: Self = Self {
        bytes: [0; MAX],
        len: 0,
    };
}

/// Trusted owner. Never pass this handle to an application.
pub struct Port {
    local: Mac,
    peer: Option<Mac>,
    slots: Box<[Slot]>,
    head: usize,
    count: usize,
    stats: Stats,
    permit: Option<Permit>,
    out: Slot,
}

impl Port {
    pub fn new(local: Mac) -> Option<Self> {
        unicast(local).then(|| Self {
            local,
            peer: None,
            slots: vec![Slot::EMPTY; SLOTS].into_boxed_slice(),
            head: 0,
            count: 0,
            stats: Stats::default(),
            permit: None,
            out: Slot::EMPTY,
        })
    }

    /// Restrict both ingress and permits to the same peer. Address filtering
    /// does not authenticate a peer or detect replay.
    pub fn paired(local: Mac, peer: Mac) -> Option<Self> {
        if !unicast(peer) || peer == local {
            return None;
        }
        let mut port = Self::new(local)?;
        port.peer = Some(peer);
        Some(port)
    }

    pub fn stats(&self) -> Stats {
        self.stats
    }
    pub fn queued(&self) -> usize {
        self.count
    }

    pub fn inject(&mut self, raw: &[u8]) -> Result<(), Reject> {
        let result = self.admit(raw);
        let counter = match result {
            Ok(()) => &mut self.stats.accepted,
            Err(Reject::Length | Reject::NotEthernetII | Reject::Tagged) => {
                &mut self.stats.malformed
            }
            Err(Reject::Full) => &mut self.stats.full,
            Err(_) => &mut self.stats.denied,
        };
        *counter = counter.saturating_add(1);
        result
    }

    fn admit(&mut self, raw: &[u8]) -> Result<(), Reject> {
        let frame = parse(raw)?;
        if frame.dst != self.local {
            return Err(Reject::Destination);
        }
        if !unicast(frame.src) || frame.src == self.local {
            return Err(Reject::Source);
        }
        if self.peer.is_some_and(|peer| frame.src != peer) {
            return Err(Reject::Source);
        }
        if frame.protocol != EXPERIMENT {
            return Err(Reject::Protocol);
        }
        if self.count == SLOTS {
            return Err(Reject::Full);
        }
        let slot = &mut self.slots[(self.head + self.count) % SLOTS];
        slot.bytes[..raw.len()].copy_from_slice(raw);
        slot.len = raw.len();
        self.count += 1;
        Ok(())
    }

    /// No transmit authority, even if a different task previously had a permit.
    pub fn receiver(&mut self) -> Receiver<'_> {
        Receiver(self)
    }

    /// Authorize exactly one attempt. A rejected replacement revokes old authority.
    /// Budget includes the header and padding, excluding FCS.
    pub fn authorize(&mut self, dst: Mac, wire_limit: usize) -> Result<(), TxError> {
        self.revoke();
        if !unicast(dst) || dst == self.local || self.peer.is_some_and(|peer| dst != peer) {
            return Err(TxError::Destination);
        }
        if !(MIN..=MAX).contains(&wire_limit) {
            return Err(TxError::Budget);
        }
        self.permit = Some(Permit { dst, wire_limit });
        Ok(())
    }

    pub fn revoke(&mut self) {
        self.permit = None;
    }
    pub fn sender(&mut self) -> Sender<'_> {
        // Transfer on handoff, not on first use. Even forgetting this handle
        // cannot leave authority behind for the next caller.
        let permit = self.permit.take();
        Sender { port: self, permit }
    }

    /// One-slot virtual wire. Only the trusted driver may drain it.
    pub fn take_output(&mut self) -> Option<&[u8]> {
        let len = std::mem::take(&mut self.out.len);
        (len != 0).then_some(&self.out.bytes[..len])
    }
}

/// Read-only view with no way to construct a sender.
/// ```compile_fail,E0599
/// use nova_frame::Receiver;
/// fn escalate(rx: &mut Receiver<'_>) { rx.sender(); }
/// ```
pub struct Receiver<'a>(&'a mut Port);
impl Receiver<'_> {
    pub fn pop(&mut self) -> Option<&[u8]> {
        let p = &mut self.0;
        if p.count == 0 {
            return None;
        }
        let slot = &p.slots[p.head];
        p.head = (p.head + 1) % SLOTS;
        p.count -= 1;
        Some(&slot.bytes[..slot.len])
    }
}

/// This handle can request transmission but cannot grant itself a permit.
/// ```compile_fail,E0599
/// use nova_frame::Sender;
/// fn escalate(tx: &mut Sender<'_>) { tx.authorize([2; 6], 60); }
/// ```
pub struct Sender<'a> {
    port: &'a mut Port,
    permit: Option<Permit>,
}
impl Sender<'_> {
    pub fn send(&mut self, dst: Mac, protocol: u16, data: &[u8]) -> Result<usize, TxError> {
        let grant = self.permit.take().ok_or(TxError::NoPermit)?;
        let p = &mut self.port;
        if dst != grant.dst {
            return Err(TxError::Destination);
        }
        if protocol != EXPERIMENT {
            return Err(TxError::Protocol);
        }
        if data.len() > grant.wire_limit - HEADER {
            return Err(TxError::Budget);
        }
        if p.out.len != 0 {
            return Err(TxError::Busy);
        }
        let end = HEADER + data.len();
        let len = end.max(MIN);
        let bytes = &mut p.out.bytes;
        bytes[..6].copy_from_slice(&dst);
        bytes[6..12].copy_from_slice(&p.local);
        bytes[12..14].copy_from_slice(&protocol.to_be_bytes());
        bytes[HEADER..end].copy_from_slice(data);
        bytes[end..len].fill(0);
        p.out.len = len;
        p.stats.emitted_bytes = p.stats.emitted_bytes.saturating_add(len as u64);
        Ok(len)
    }
}
