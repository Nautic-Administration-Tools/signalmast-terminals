//! Reading requests and writing replies, errors and events in the byte order of the client.
//! Every length comes from a client that is not trusted, so reads past the end are errors.

pub const BAD_REQUEST: u8 = 1;
pub const BAD_VALUE: u8 = 2;
pub const BAD_WINDOW: u8 = 3;
pub const BAD_PIXMAP: u8 = 4;
pub const BAD_ATOM: u8 = 5;
pub const BAD_CURSOR: u8 = 6;
pub const BAD_FONT: u8 = 7;
pub const BAD_MATCH: u8 = 8;
pub const BAD_DRAWABLE: u8 = 9;
pub const BAD_ACCESS: u8 = 10;
pub const BAD_ALLOC: u8 = 11;
pub const BAD_COLORMAP: u8 = 12;
pub const BAD_GC: u8 = 13;
pub const BAD_ID: u8 = 14;
pub const BAD_NAME: u8 = 15;
pub const BAD_LENGTH: u8 = 16;

/// An X error code and the value or resource it is about.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fail(pub u8, pub u32);
pub type Done<T = ()> = Result<T, Fail>;

pub struct R<'a> {
    pub b: &'a [u8],
    pub p: usize,
    pub big: bool,
}
impl<'a> R<'a> {
    pub fn new(b: &'a [u8], big: bool) -> Self {
        Self { b, p: 0, big }
    }
    pub fn left(&self) -> usize {
        self.b.len() - self.p
    }
    pub fn bytes(&mut self, n: usize) -> Done<&'a [u8]> {
        if n > self.left() {
            return Err(Fail(BAD_LENGTH, 0));
        }
        let out = &self.b[self.p..self.p + n];
        self.p += n;
        Ok(out)
    }
    /// Bytes that are followed by padding to four bytes.
    pub fn padded(&mut self, n: usize) -> Done<&'a [u8]> {
        let out = self.bytes(n)?;
        self.p = (self.p + pad(n)).min(self.b.len());
        Ok(out)
    }
    pub fn skip(&mut self, n: usize) -> Done {
        self.bytes(n).map(|_| ())
    }
    pub fn rest(&mut self) -> &'a [u8] {
        let out = &self.b[self.p..];
        self.p = self.b.len();
        out
    }
    pub fn u8(&mut self) -> Done<u8> {
        Ok(self.bytes(1)?[0])
    }
    pub fn u16(&mut self) -> Done<u16> {
        let b = self.bytes(2)?;
        let b = [b[0], b[1]];
        Ok(if self.big {
            u16::from_be_bytes(b)
        } else {
            u16::from_le_bytes(b)
        })
    }
    pub fn u32(&mut self) -> Done<u32> {
        let b = self.bytes(4)?;
        let b = [b[0], b[1], b[2], b[3]];
        Ok(if self.big {
            u32::from_be_bytes(b)
        } else {
            u32::from_le_bytes(b)
        })
    }
    /// A signed 16-bit number, wide enough to calculate with.
    pub fn i16(&mut self) -> Done<i32> {
        Ok(self.u16()? as i16 as i32)
    }
    /// An unsigned 16-bit number, wide enough to calculate with.
    pub fn size(&mut self) -> Done<i32> {
        Ok(self.u16()? as i32)
    }
    pub fn i32(&mut self) -> Done<i32> {
        Ok(self.u32()? as i32)
    }
    /// X, Y, width and height.
    pub fn rect(&mut self) -> Done<(i32, i32, i32, i32)> {
        Ok((self.i16()?, self.i16()?, self.size()?, self.size()?))
    }
}
pub fn pad(n: usize) -> usize {
    n.wrapping_neg() & 3
}

pub struct W {
    pub b: Vec<u8>,
    pub big: bool,
}
impl W {
    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.b.push(v);
        self
    }
    pub fn u16(&mut self, v: u16) -> &mut Self {
        self.b.extend(if self.big {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        });
        self
    }
    pub fn i16(&mut self, v: i32) -> &mut Self {
        self.u16(v.clamp(-32768, 32767) as i16 as u16)
    }
    pub fn u32(&mut self, v: u32) -> &mut Self {
        self.b.extend(if self.big {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        });
        self
    }
    pub fn u64(&mut self, v: i64) -> &mut Self {
        self.u32((v >> 32) as u32).u32(v as u32)
    }
    pub fn bytes(&mut self, v: &[u8]) -> &mut Self {
        self.b.extend_from_slice(v);
        self
    }
    pub fn zero(&mut self, n: usize) -> &mut Self {
        self.b.resize(self.b.len() + n, 0);
        self
    }
    /// Bytes with padding to four bytes.
    pub fn padded(&mut self, v: &[u8]) -> &mut Self {
        self.bytes(v).zero(pad(v.len()))
    }
    pub fn set32(&mut self, at: usize, v: u32) {
        let b = if self.big {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        };
        self.b[at..at + 4].copy_from_slice(&b)
    }
    pub fn set16(&mut self, at: usize, v: u16) {
        let b = if self.big {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        };
        self.b[at..at + 2].copy_from_slice(&b)
    }
}

/// One field of an event.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum F {
    B(u8),
    S(u16),
    L(u32),
}
/// A signed coordinate field.
pub fn fx(v: i32) -> F {
    F::S(v.clamp(-32768, 32767) as i16 as u16)
}

/// An event without its sequence number, so one event can go to several clients.
#[derive(Clone, Debug, PartialEq)]
pub struct Ev {
    pub code: u8,
    pub detail: u8,
    pub f: Vec<F>,
}
impl Ev {
    pub fn new(code: u8, detail: u8, f: &[F]) -> Self {
        Self {
            code,
            detail,
            f: f.to_vec(),
        }
    }
    /// Events have 32 bytes. Generic events (code 35) carry their own length.
    pub fn write(&self, w: &mut W, sequence: u16) {
        let start = w.b.len();
        w.u8(self.code).u8(self.detail).u16(sequence);
        if self.code == 11 {
            // A keymap event has no sequence number.
            w.b.truncate(start + 1);
        }
        for f in &self.f {
            match *f {
                F::B(v) => w.u8(v),
                F::S(v) => w.u16(v),
                F::L(v) => w.u32(v),
            };
        }
        if self.code & 0x7f == 35 {
            while (w.b.len() - start) % 4 != 0 || w.b.len() - start < 32 {
                w.b.push(0);
            }
            let len = (w.b.len() - start - 32) / 4;
            w.set32(start + 4, len as u32);
        } else {
            w.b.resize(start + 32, 0);
        }
    }
    /// An event that a client sent with SendEvent, ready for a client of any byte order.
    pub fn sent(b: &[u8], big: bool) -> Self {
        let mut r = R::new(b, big);
        let code = b[0];
        // Field sizes after the sequence number, from the core protocol.
        let layout: &str = match code & 0x7f {
            2..=6 => "4444222221",
            7 | 8 => "4444222221",
            9 | 10 => "41",
            12 => "422222",
            13 => "42222221",
            14 => "4221",
            15 => "41",
            16 => "44222221",
            17 => "44",
            18 | 19 => "441",
            20 => "44",
            21 => "444221",
            22 => "444222221",
            23 => "444222222",
            24 => "4422",
            25 => "422",
            26 | 27 => "4441",
            28 => "4441",
            29 => "444",
            30 => "444444",
            31 => "44444",
            32 => "4411",
            33 => match b[1] {
                8 => "44",
                16 => "442222222222",
                _ => "4444444",
            },
            34 => "111",
            _ => "",
        };
        let mut f = Vec::with_capacity(12);
        let _ = r.skip(4);
        for c in layout.bytes() {
            let field = match c {
                b'1' => r.u8().map(F::B),
                b'2' => r.u16().map(F::S),
                b'4' => r.u32().map(F::L),
                _ => continue,
            };
            f.extend(field.ok());
        }
        f.extend(r.rest().iter().map(|&v| F::B(v)));
        Self {
            code: code | 0x80,
            detail: b[1],
            f,
        }
    }
}
