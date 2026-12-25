//! Mosh datagrams: AES-128-OCB3 packets, fragments, compression and the protobuf messages.
//! Everything here reads network data, so every length is bounded and nothing can panic.
use aes::Aes128;
use anyhow::{ensure, Context, Result};
use flate2::{read::ZlibDecoder, write::ZlibEncoder, Compression};
use ocb3::{
    aead::{consts::U12, Aead, KeyInit},
    Nonce, Ocb3,
};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
};
use zeroize::Zeroizing;

/// Set in the nonce of every packet from the server.
const FROM_SERVER: u64 = 1 << 63;
const FINAL: u16 = 1 << 15;
/// The reference implementation never sends an instruction larger than this.
const MAX_MESSAGE: usize = 4 << 20;
/// Payload per datagram. This stays below the smallest IPv6 MTU, also inside a VPN.
pub const CHUNK: usize = 1000;
pub const VERSION: u64 = 2;
/// State number that announces and confirms the end of a session.
pub const SHUTDOWN: u64 = u64::MAX;

pub struct Crypt(Ocb3<Aes128, U12>);

impl Crypt {
    /// `key` is the text after MOSH CONNECT: 22 characters of base64 without padding.
    pub fn new(key: &str) -> Result<Self> {
        ensure!(key.len() == 22, "Invalid key length");
        let mut bytes = Zeroizing::new([0u8; 16]);
        let (mut bits, mut count, mut at) = (0u32, 0, 0);
        for c in key.bytes() {
            let value = match c {
                b'A'..=b'Z' => c - b'A',
                b'a'..=b'z' => c - b'a' + 26,
                b'0'..=b'9' => c - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => anyhow::bail!("Invalid key text"),
            };
            bits = bits << 6 | u32::from(value);
            count += 6;
            if count >= 8 {
                count -= 8;
                bytes[at] = (bits >> count) as u8;
                at += 1;
            }
        }
        ensure!(bits & 0xf == 0, "Invalid key text");
        Ok(Self(
            Ocb3::new_from_slice(&*bytes).map_err(|_| anyhow::anyhow!("Invalid key"))?,
        ))
    }
    fn nonce(value: u64) -> Nonce<U12> {
        let mut nonce = [0; 12];
        nonce[4..].copy_from_slice(&value.to_be_bytes());
        nonce.into()
    }
    /// Encrypt a packet to the server. A sequence number must never be used twice.
    pub fn seal(&self, seq: u64, text: &[u8]) -> Vec<u8> {
        self.encrypt(seq & !FROM_SERVER, text)
    }
    fn encrypt(&self, nonce: u64, text: &[u8]) -> Vec<u8> {
        let mut out = nonce.to_be_bytes().to_vec();
        // Encrypting fails only for messages of many gigabytes.
        out.extend(
            self.0
                .encrypt(&Self::nonce(nonce), text)
                .unwrap_or_default(),
        );
        out
    }
    /// Sequence number and content of an authentic packet from the server.
    pub fn open(&self, datagram: &[u8]) -> Option<(u64, Vec<u8>)> {
        let (nonce, text) = datagram.split_at_checked(8)?;
        let nonce = u64::from_be_bytes(nonce.try_into().ok()?);
        if nonce & FROM_SERVER == 0 {
            return None;
        }
        let text = self.0.decrypt(&Self::nonce(nonce), text).ok()?;
        Some((nonce & !FROM_SERVER, text))
    }
    #[cfg(test)]
    pub fn server_seal(&self, seq: u64, text: &[u8]) -> Vec<u8> {
        self.encrypt(seq | FROM_SERVER, text)
    }
    #[cfg(test)]
    pub fn server_open(&self, datagram: &[u8]) -> Option<(u64, Vec<u8>)> {
        let nonce = u64::from_be_bytes(datagram.get(..8)?.try_into().ok()?);
        let text = self.0.decrypt(&Self::nonce(nonce), &datagram[8..]).ok()?;
        (nonce & FROM_SERVER == 0).then_some((nonce, text))
    }
}

/// Two timestamps in front of each fragment.
pub fn stamps(packet: &[u8]) -> Option<(u16, u16, &[u8])> {
    let word = |i: usize| Some(u16::from_be_bytes(packet.get(i..i + 2)?.try_into().ok()?));
    Some((word(0)?, word(2)?, &packet[4..]))
}

/// Compress one instruction and cut it in fragments. `id` must be new for each call.
pub fn split(id: u64, message: &[u8]) -> Vec<Vec<u8>> {
    let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
    // Writing to memory cannot fail.
    let _ = z.write_all(message);
    let packed = z.finish().unwrap_or_default();
    let last = packed.len().div_ceil(CHUNK).saturating_sub(1);
    packed
        .chunks(CHUNK)
        .enumerate()
        .map(|(i, part)| {
            let mark = i as u16 | if i == last { FINAL } else { 0 };
            [&id.to_be_bytes()[..], &mark.to_be_bytes(), part].concat()
        })
        .collect()
}

/// Collects the fragments of the newest instruction.
#[derive(Default)]
pub struct Assembly {
    id: u64,
    parts: BTreeMap<u16, Vec<u8>>,
    size: usize,
    count: Option<u16>,
}
impl Assembly {
    /// Returns a whole instruction once all of its fragments have arrived.
    pub fn add(&mut self, fragment: &[u8]) -> Option<Vec<u8>> {
        let (head, part) = fragment.split_at_checked(10)?;
        let id = u64::from_be_bytes(head[..8].try_into().ok()?);
        let mark = u16::from_be_bytes(head[8..].try_into().ok()?);
        let (number, last) = (mark & !FINAL, mark & FINAL != 0);
        if number == 0 && last {
            return inflate(part);
        }
        // A delayed fragment must not throw away a newer instruction.
        if id < self.id {
            return None;
        }
        if id > self.id {
            *self = Self {
                id,
                ..Default::default()
            };
        }
        if self.size + part.len() > MAX_MESSAGE {
            return None;
        }
        if last {
            self.count = Some(number + 1);
        }
        if let std::collections::btree_map::Entry::Vacant(slot) = self.parts.entry(number) {
            self.size += part.len();
            slot.insert(part.to_vec());
        }
        let count = usize::from(self.count?);
        if self.parts.len() != count || self.parts.keys().next_back() != Some(&(count as u16 - 1)) {
            return None;
        }
        let whole: Vec<u8> = std::mem::take(&mut self.parts)
            .into_values()
            .flatten()
            .collect();
        self.size = 0;
        self.count = None;
        inflate(&whole)
    }
}
fn inflate(packed: &[u8]) -> Option<Vec<u8>> {
    let mut text = Vec::new();
    ZlibDecoder::new(packed)
        .take(MAX_MESSAGE as u64 + 1)
        .read_to_end(&mut text)
        .ok()?;
    (text.len() <= MAX_MESSAGE).then_some(text)
}

enum Value<'a> {
    Int(u64),
    Bytes(&'a [u8]),
}
fn varint(input: &mut &[u8]) -> Result<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = input.split_first().context("Truncated number")?;
        *input = rest;
        value |= u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            return Ok(value);
        }
    }
    anyhow::bail!("Number too long")
}
fn take<'a>(input: &mut &'a [u8], size: u64) -> Result<&'a [u8]> {
    let (part, rest) = usize::try_from(size)
        .ok()
        .and_then(|n| input.split_at_checked(n))
        .context("Truncated field")?;
    *input = rest;
    Ok(part)
}
/// Visit the fields of a protobuf message. Unknown types with a known length are skipped.
fn fields<'a>(
    mut input: &'a [u8],
    mut each: impl FnMut(u64, Value<'a>) -> Result<()>,
) -> Result<()> {
    while !input.is_empty() {
        let tag = varint(&mut input)?;
        let value = match tag & 7 {
            0 => Value::Int(varint(&mut input)?),
            2 => {
                let size = varint(&mut input)?;
                Value::Bytes(take(&mut input, size)?)
            }
            kind @ (1 | 5) => {
                take(&mut input, if kind == 1 { 8 } else { 4 })?;
                continue;
            }
            _ => anyhow::bail!("Unknown field type"),
        };
        each(tag >> 3, value)?;
    }
    Ok(())
}
fn put(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}
fn put_int(out: &mut Vec<u8>, field: u64, value: u64) {
    put(out, field << 3);
    put(out, value);
}
fn put_bytes(out: &mut Vec<u8>, field: u64, value: &[u8]) {
    put(out, field << 3 | 2);
    put(out, value.len() as u64);
    out.extend_from_slice(value);
}

/// Moves the receiver from state `old` to state `new`.
#[derive(Default, Debug, PartialEq, Clone)]
pub struct Instruction {
    pub version: u64,
    pub old: u64,
    pub new: u64,
    pub ack: u64,
    /// The receiver can forget all states before this one.
    pub throwaway: u64,
    pub diff: Vec<u8>,
}
impl Instruction {
    /// `chaff` hides the length of single key strokes.
    pub fn encode(&self, chaff: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.diff.len() + 64);
        for (field, value) in [
            (1, self.version),
            (2, self.old),
            (3, self.new),
            (4, self.ack),
            (5, self.throwaway),
        ] {
            put_int(&mut out, field, value);
        }
        put_bytes(&mut out, 6, &self.diff);
        put_bytes(&mut out, 7, chaff);
        out
    }
    pub fn decode(message: &[u8]) -> Result<Self> {
        let mut i = Self::default();
        fields(message, |field, value| {
            match (field, value) {
                (1, Value::Int(n)) => i.version = n,
                (2, Value::Int(n)) => i.old = n,
                (3, Value::Int(n)) => i.new = n,
                (4, Value::Int(n)) => i.ack = n,
                (5, Value::Int(n)) => i.throwaway = n,
                (6, Value::Bytes(b)) => i.diff = b.to_vec(),
                _ => {}
            }
            Ok(())
        })?;
        Ok(i)
    }
}

/// One user action, in the order it happened.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Keys(Vec<u8>),
    Resize { rows: u16, cols: u16 },
}
pub fn encode_actions<'a>(actions: impl IntoIterator<Item = &'a Action>) -> Vec<u8> {
    let mut out = Vec::new();
    for action in actions {
        let mut body = Vec::new();
        let field = match action {
            Action::Keys(keys) => {
                put_bytes(&mut body, 4, keys);
                2
            }
            Action::Resize { rows, cols } => {
                put_int(&mut body, 5, u64::from(*cols));
                put_int(&mut body, 6, u64::from(*rows));
                3
            }
        };
        let mut item = Vec::new();
        put_bytes(&mut item, field, &body);
        put_bytes(&mut out, 1, &item);
    }
    out
}

#[derive(Debug, PartialEq)]
pub enum Host {
    Output(Vec<u8>),
    Resize {
        rows: u16,
        cols: u16,
    },
    /// The screen shows the effect of the user's state with this number.
    Echo(u64),
}
pub fn decode_host(message: &[u8]) -> Result<Vec<Host>> {
    let mut list = Vec::new();
    fields(message, |field, value| {
        let (1, Value::Bytes(item)) = (field, value) else {
            return Ok(());
        };
        fields(item, |kind, value| {
            // A server sends three at most, and each one can copy the whole screen.
            ensure!(list.len() < 100, "Too many changes");
            let Value::Bytes(body) = value else {
                return Ok(());
            };
            let (mut output, mut a, mut b) = (None, None, None);
            fields(body, |field, value| {
                match (kind, field, value) {
                    (2, 4, Value::Bytes(text)) => output = Some(text.to_vec()),
                    (3, 5, Value::Int(n)) | (7, 8, Value::Int(n)) => a = Some(n),
                    (3, 6, Value::Int(n)) => b = Some(n),
                    _ => {}
                }
                Ok(())
            })?;
            match kind {
                2 => list.extend(output.map(Host::Output)),
                3 => {
                    let side = |n: Option<u64>| {
                        let n = n.context("Missing size")?;
                        ensure!((1..=1000).contains(&n), "Invalid screen size");
                        Ok(n as u16)
                    };
                    list.push(Host::Resize {
                        rows: side(b)?,
                        cols: side(a)?,
                    })
                }
                7 => list.extend(a.map(Host::Echo)),
                _ => {}
            }
            Ok(())
        })
    })?;
    Ok(list)
}

#[cfg(test)]
pub fn encode_host(list: &[Host]) -> Vec<u8> {
    let mut out = Vec::new();
    for host in list {
        let mut body = Vec::new();
        let kind = match host {
            Host::Output(text) => {
                put_bytes(&mut body, 4, text);
                2
            }
            Host::Resize { rows, cols } => {
                put_int(&mut body, 5, u64::from(*cols));
                put_int(&mut body, 6, u64::from(*rows));
                3
            }
            Host::Echo(n) => {
                put_int(&mut body, 8, *n);
                7
            }
        };
        let mut item = Vec::new();
        put_bytes(&mut item, kind, &body);
        put_bytes(&mut out, 1, &item);
    }
    out
}
#[cfg(test)]
pub fn decode_actions(message: &[u8]) -> Result<Vec<Action>> {
    let mut list = Vec::new();
    fields(message, |_, value| {
        let Value::Bytes(item) = value else {
            return Ok(());
        };
        fields(item, |kind, value| {
            let Value::Bytes(body) = value else {
                return Ok(());
            };
            let (mut keys, mut size) = (vec![], [0u16; 2]);
            fields(body, |field, value| {
                match (field, value) {
                    (4, Value::Bytes(b)) => keys = b.to_vec(),
                    (5, Value::Int(n)) => size[1] = n as u16,
                    (6, Value::Int(n)) => size[0] = n as u16,
                    _ => {}
                }
                Ok(())
            })?;
            list.push(match kind {
                2 => Action::Keys(keys),
                _ => Action::Resize {
                    rows: size[0],
                    cols: size[1],
                },
            });
            Ok(())
        })
    })?;
    Ok(list)
}
