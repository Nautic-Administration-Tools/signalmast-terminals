//! Encrypted streams under the RFB protocol, and the key exchanges for RSA-AES and Apple.
use super::{
    decode::{bytes, u16, u32},
    lock,
};
use aes::{cipher::BlockEncrypt, Aes128, Aes256};
use anyhow::{anyhow, ensure, Context, Result};
use eax::{
    aead::{generic_array::GenericArray, AeadInPlace, KeyInit},
    Eax,
};
use md5::Md5;
use rsa::{
    rand_core::OsRng, traits::PublicKeyParts, BigUint, Pkcs1v15Encrypt, RsaPrivateKey, RsaPublicKey,
};
use rustls::ClientConnection;
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read, Write},
    sync::{Arc, Mutex},
};
use zeroize::Zeroizing;

pub type Input<'a> = Box<dyn Read + Send + 'a>;
pub type Output<'a> = Box<dyn Write + Send + 'a>;

fn invalid(e: impl std::fmt::Display) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("The encrypted connection is damaged: {e}"),
    )
}

/// Reader and writer run on different threads. The lock is never held during network calls,
/// so a server that stops reading cannot block the picture.
struct TlsReader<'a> {
    conn: Arc<Mutex<ClientConnection>>,
    r: Input<'a>,
    raw: Vec<u8>,
    at: usize,
    end: usize,
}
struct TlsWriter<'a> {
    conn: Arc<Mutex<ClientConnection>>,
    w: Output<'a>,
}
pub fn tls<'a>(conn: ClientConnection, r: Input<'a>, w: Output<'a>) -> (Input<'a>, Output<'a>) {
    let conn = Arc::new(Mutex::new(conn));
    let reader = TlsReader {
        conn: conn.clone(),
        r,
        raw: vec![0; 1 << 15],
        at: 0,
        end: 0,
    };
    (
        // Single bytes should not take the lock each time.
        Box::new(io::BufReader::with_capacity(1 << 15, reader)),
        Box::new(TlsWriter { conn, w }),
    )
}
impl Read for TlsReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            {
                let mut conn = lock(&self.conn);
                loop {
                    match conn.reader().read(buf) {
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                        done => return done,
                    }
                    if self.at == self.end {
                        break;
                    }
                    self.at += conn.read_tls(&mut &self.raw[self.at..self.end])?;
                    conn.process_new_packets().map_err(invalid)?;
                }
            }
            self.at = 0;
            self.end = 0;
            self.end = self.r.read(&mut self.raw)?;
            if self.end == 0 {
                return Ok(0);
            }
        }
    }
}
impl Write for TlsWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut records = Vec::new();
        let taken = {
            let mut conn = lock(&self.conn);
            let taken = conn.writer().write(buf)?;
            while conn.wants_write() {
                conn.write_tls(&mut records)?;
            }
            taken
        };
        self.w.write_all(&records)?;
        Ok(taken)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.w.flush()
    }
}

/// Both key sizes that RSA-AES uses. EAX authenticates every message.
enum Cipher {
    Small(Box<Eax<Aes128>>),
    Large(Box<Eax<Aes256>>),
}
impl Cipher {
    fn new(key: &[u8]) -> Self {
        if key.len() == 16 {
            Self::Small(Box::new(Eax::new(GenericArray::from_slice(key))))
        } else {
            Self::Large(Box::new(Eax::new(GenericArray::from_slice(key))))
        }
    }
    fn seal(&self, count: u128, len: [u8; 2], data: &mut [u8]) -> io::Result<[u8; 16]> {
        let nonce = count.to_le_bytes();
        let nonce = GenericArray::from_slice(&nonce);
        match self {
            Self::Small(c) => c.encrypt_in_place_detached(nonce, &len, data),
            Self::Large(c) => c.encrypt_in_place_detached(nonce, &len, data),
        }
        .map(Into::into)
        .map_err(|_| invalid("could not encrypt"))
    }
    fn open(&self, count: u128, len: [u8; 2], data: &mut [u8], tag: &[u8]) -> io::Result<()> {
        let nonce = count.to_le_bytes();
        let nonce = GenericArray::from_slice(&nonce);
        let tag = GenericArray::from_slice(tag);
        match self {
            Self::Small(c) => c.decrypt_in_place_detached(nonce, &len, data, tag),
            Self::Large(c) => c.decrypt_in_place_detached(nonce, &len, data, tag),
        }
        .map_err(|_| invalid("a message was changed on the way"))
    }
}

pub struct AesReader {
    cipher: Cipher,
    count: u128,
    data: Vec<u8>,
    at: usize,
}
impl AesReader {
    fn new(key: &[u8]) -> Self {
        Self {
            cipher: Cipher::new(key),
            count: 0,
            data: vec![],
            at: 0,
        }
    }
    fn read(&mut self, r: &mut dyn Read, buf: &mut [u8]) -> io::Result<usize> {
        while self.at == self.data.len() {
            let mut len = [0; 2];
            r.read_exact(&mut len)?;
            let size = u16::from_be_bytes(len) as usize;
            self.data.resize(size + 16, 0);
            self.at = 0;
            if let Err(e) = r.read_exact(&mut self.data) {
                self.data.clear();
                return Err(e);
            }
            let (data, tag) = self.data.split_at_mut(size);
            self.cipher.open(self.count, len, data, tag)?;
            self.count += 1;
            self.data.truncate(size);
        }
        let n = buf.len().min(self.data.len() - self.at);
        buf[..n].copy_from_slice(&self.data[self.at..][..n]);
        self.at += n;
        Ok(n)
    }
}
pub struct AesWriter {
    cipher: Cipher,
    count: u128,
}
impl AesWriter {
    fn new(key: &[u8]) -> Self {
        Self {
            cipher: Cipher::new(key),
            count: 0,
        }
    }
    fn write(&mut self, w: &mut dyn Write, buf: &[u8]) -> io::Result<usize> {
        let part = &buf[..buf.len().min(8192)];
        if part.is_empty() {
            return Ok(0);
        }
        let len = (part.len() as u16).to_be_bytes();
        let mut message = [&len[..], part].concat();
        let tag = self.cipher.seal(self.count, len, &mut message[2..])?;
        self.count += 1;
        message.extend(tag);
        w.write_all(&message)?;
        Ok(part.len())
    }
}
/// A stream with its cipher.
pub struct With<S, C>(pub S, pub C);
impl Read for With<Input<'_>, AesReader> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.1.read(&mut *self.0, buf)
    }
}
impl Write for With<Output<'_>, AesWriter> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.1.write(&mut *self.0, buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// The server's half of RSA-AES. `blob` is the key as it is sent, which both sides hash.
pub struct RsaServer {
    key: RsaPublicKey,
    pub blob: Vec<u8>,
}
const MIN_BITS: usize = 1024;
const MAX_BITS: usize = 8192;

pub fn rsa_server(r: &mut impl Read) -> Result<RsaServer> {
    let bits = u32(r)?;
    ensure!(
        (MIN_BITS..=MAX_BITS).contains(&(bits as usize)),
        "The server uses an RSA key of {bits} bits. Signalmast accepts 1024 to 8192 bits. Create a new key on the server."
    );
    let size = (bits as usize).div_ceil(8);
    let numbers = bytes(r, size * 2, MAX_BITS / 4)?;
    let number = |b| BigUint::from_bytes_be(b);
    let key = RsaPublicKey::new_with_max_size(
        number(&numbers[..size]),
        number(&numbers[size..]),
        MAX_BITS,
    )
    .context("The server sent an invalid RSA key")?;
    ensure!(
        key.size() == size,
        "The server sent an RSA key with a wrong length"
    );
    let blob = [&bits.to_be_bytes()[..], &numbers].concat();
    Ok(RsaServer { key, blob })
}
fn hash(large: bool, parts: [&[u8]; 2]) -> Zeroizing<Vec<u8>> {
    let data = Zeroizing::new(parts.concat());
    Zeroizing::new(if large {
        Sha256::digest(&*data).to_vec()
    } else {
        Sha1::digest(&*data).to_vec()
    })
}
fn padded(n: &BigUint, size: usize) -> Vec<u8> {
    let n = n.to_bytes_be();
    [vec![0; size.saturating_sub(n.len())], n].concat()
}

/// The RSA-AES key exchange. `large` selects AES-256 with SHA-256.
///
/// The `rsa` crate leaks timing during decryption (RUSTSEC-2023-0071). An attack needs very
/// many decryptions with one key. This key is new for every connection, decrypts one message
/// and is dropped, so there is nothing to measure twice.
pub fn rsa_exchange(
    r: &mut impl Read,
    w: &mut impl Write,
    server: &RsaServer,
    large: bool,
) -> Result<(AesReader, AesWriter)> {
    const BITS: usize = 2048;
    let own = RsaPrivateKey::new(&mut OsRng, BITS).context("Could not create an RSA key")?;
    let blob = [
        &(BITS as u32).to_be_bytes()[..],
        &padded(own.n(), BITS / 8),
        &padded(own.e(), BITS / 8),
    ]
    .concat();
    let size = if large { 32 } else { 16 };
    let mut random = Zeroizing::new(vec![0; size]);
    getrandom::fill(&mut random).map_err(|e| anyhow!("No random numbers: {e}"))?;
    let secret = server.key.encrypt(&mut OsRng, Pkcs1v15Encrypt, &random)?;
    w.write_all(&blob)?;
    w.write_all(&(secret.len() as u16).to_be_bytes())?;
    w.write_all(&secret)?;
    w.flush()?;

    let len = u16(r)? as usize;
    ensure!(len == BITS / 8, "The server sent an invalid RSA message");
    let secret = bytes(r, len, len)?;
    let theirs = own
        .decrypt_blinded(&mut OsRng, Pkcs1v15Encrypt, &secret)
        .map(Zeroizing::new)
        .ok()
        .filter(|b| b.len() == size)
        .context("The server sent an invalid RSA message")?;
    let mut reader = AesReader::new(&hash(large, [&random, &theirs])[..size]);
    let mut writer = AesWriter::new(&hash(large, [&theirs, &random])[..size]);

    // Each side proves that both saw the same two keys.
    let mine = hash(large, [&blob, &server.blob]);
    let mut done = 0;
    while done < mine.len() {
        done += writer.write(w, &mine[done..])?;
    }
    w.flush()?;
    let expected = hash(large, [&server.blob, &blob]);
    let mut got = vec![0; expected.len()];
    let mut done = 0;
    while done < got.len() {
        done += reader.read(r, &mut got[done..])?;
    }
    ensure!(
        bool::from(subtle::ConstantTimeEq::ct_eq(&got[..], &expected[..])),
        "The server's keys were changed on the way. Someone may be intercepting this connection."
    );
    Ok((reader, writer))
}

/// Apple Remote Desktop: Diffie-Hellman protects the login only.
pub fn apple(r: &mut impl Read, w: &mut impl Write, user: &str, password: &str) -> Result<()> {
    let generator = u16(r)?;
    let size = u16(r)? as usize;
    ensure!(
        (64..=1024).contains(&size),
        "The server sent an unsupported Apple key of {size} bytes"
    );
    let prime = BigUint::from_bytes_be(&bytes(r, size, size)?);
    let server = BigUint::from_bytes_be(&bytes(r, size, size)?);
    let one = BigUint::from(1u8);
    ensure!(
        prime.bits() > size * 8 - 8
            && &prime % 2u8 == one
            && server > one
            && server < &prime - &one
            && generator > 1,
        "The server sent an invalid Apple key"
    );
    let mut random = Zeroizing::new(vec![0; size]);
    getrandom::fill(&mut random).map_err(|e| anyhow!("No random numbers: {e}"))?;
    let secret = BigUint::from_bytes_be(&random);
    let public = BigUint::from(generator).modpow(&secret, &prime);
    let shared = Zeroizing::new(padded(&server.modpow(&secret, &prime), size));

    // Two fields of 64 bytes, each with a terminating zero. The rest stays random.
    let mut login = Zeroizing::new([0; 128]);
    getrandom::fill(&mut *login).map_err(|e| anyhow!("No random numbers: {e}"))?;
    for (field, text) in login.chunks_exact_mut(64).zip([user, password]) {
        ensure!(
            text.len() < 64 && !text.contains('\0'),
            "Apple servers accept at most 63 bytes for the user name and password"
        );
        field[..text.len()].copy_from_slice(text.as_bytes());
        field[text.len()] = 0;
    }
    let key = Zeroizing::new(<[u8; 16]>::from(Md5::digest(&*shared)));
    let cipher = <Aes128 as KeyInit>::new(GenericArray::from_slice(&*key));
    for block in login.chunks_exact_mut(16) {
        cipher.encrypt_block(GenericArray::from_mut_slice(block));
    }
    w.write_all(&login[..])?;
    w.write_all(&padded(&public, size))?;
    Ok(())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};

    /// A stream with separate ciphers for both directions, as the server sees it.
    pub struct Sealed<S>(S, AesReader, AesWriter);
    impl<S> Sealed<S> {
        pub fn into_inner(self) -> S {
            self.0
        }
    }
    impl<S: Read> Read for Sealed<S> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.1.read(&mut self.0, buf)
        }
    }
    impl<S: Write> Write for Sealed<S> {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.2.write(&mut self.0, buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.0.flush()
        }
    }

    /// The server side of RSA-AES. `None` when the client left, for example to ask the user.
    pub fn rsa_accept<S: Read + Write>(
        mut s: S,
        large: bool,
        user: bool,
        password: &str,
        name: &str,
    ) -> Option<Sealed<S>> {
        static KEY: std::sync::OnceLock<RsaPrivateKey> = std::sync::OnceLock::new();
        let own = KEY.get_or_init(|| RsaPrivateKey::new(&mut OsRng, 1024).unwrap());
        let blob = [
            &1024u32.to_be_bytes()[..],
            &padded(own.n(), 128),
            &padded(own.e(), 128),
        ]
        .concat();
        s.write_all(&blob).unwrap();
        let client = rsa_server(&mut s).ok()?;
        let size = if large { 32 } else { 16 };
        let mine = vec![9; size];
        let secret = client
            .key
            .encrypt(&mut OsRng, Pkcs1v15Encrypt, &mine)
            .unwrap();
        s.write_all(&(secret.len() as u16).to_be_bytes()).unwrap();
        s.write_all(&secret).unwrap();
        let mut len = [0; 2];
        s.read_exact(&mut len).unwrap();
        assert_eq!(u16::from_be_bytes(len), 128);
        let mut secret = [0; 128];
        s.read_exact(&mut secret).unwrap();
        let theirs = own.decrypt(Pkcs1v15Encrypt, &secret).unwrap();
        assert_eq!(theirs.len(), size);
        let reader = AesReader::new(&hash(large, [&mine, &theirs])[..size]);
        let writer = AesWriter::new(&hash(large, [&theirs, &mine])[..size]);
        let mut s = Sealed(s, reader, writer);
        s.write_all(&hash(large, [&blob, &client.blob])).unwrap();
        let expected = hash(large, [&client.blob, &blob]);
        let mut got = vec![0; expected.len()];
        s.read_exact(&mut got).unwrap();
        assert_eq!(got, *expected);
        s.write_all(&[if user { 1 } else { 2 }]).unwrap();
        let mut login = vec![0; 2 + name.len() + password.len()];
        s.read_exact(&mut login).unwrap();
        let mut expected = vec![name.len() as u8];
        expected.extend(name.as_bytes());
        expected.push(password.len() as u8);
        expected.extend(password.as_bytes());
        assert_eq!(login, expected);
        Some(s)
    }

    #[test]
    fn vnc_aes_messages_reject_any_change() {
        let key = [7; 16];
        let mut wire = Vec::new();
        let mut writer = AesWriter::new(&key);
        let text = vec![b'x'; 9000];
        let mut done = 0;
        while done < text.len() {
            done += writer.write(&mut wire, &text[done..]).unwrap();
        }
        assert_eq!(wire.len(), 9000 + 2 * 18, "two messages");
        let read = |wire: &[u8]| {
            let mut out = vec![0; 9000];
            let mut reader = AesReader::new(&key);
            let mut r = wire;
            let mut done = 0;
            while done < out.len() {
                done += reader.read(&mut r, &mut out[done..])?;
            }
            io::Result::Ok(out)
        };
        assert_eq!(read(&wire).unwrap(), text);
        for at in [2, 500, 8193, 8195] {
            let mut bad = wire.clone();
            bad[at] ^= 1;
            assert!(read(&bad).is_err(), "byte {at}");
        }
        // Messages in another order fail too, because each one has its number.
        let (one, two) = wire.split_at(8192 + 18);
        assert!(read(&[two, one].concat()).is_err());
    }

    #[test]
    fn vnc_rsa_refuses_weak_and_broken_keys() {
        for blob in [
            [&512u32.to_be_bytes()[..], &[0xff; 128]].concat(),
            [&u32::MAX.to_be_bytes()[..], &[0xff; 128]].concat(),
            // An even modulus, a short one, and an exponent of 1.
            [&1024u32.to_be_bytes()[..], &[0xfe; 128], &[0; 127], &[3]].concat(),
            [
                &1024u32.to_be_bytes()[..],
                &[0; 127],
                &[15],
                &[0; 127],
                &[3],
            ]
            .concat(),
            [&1024u32.to_be_bytes()[..], &[0xff; 128], &[0; 127], &[1]].concat(),
            [&1024u32.to_be_bytes()[..], &[0xff; 100]].concat(),
        ] {
            assert!(rsa_server(&mut &blob[..]).is_err(), "{:?}", &blob[..8]);
        }
    }

    #[test]
    fn vnc_rsa_notices_exchanged_keys() {
        // The client sees another blob than the one the server used for its proof.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                rsa_accept(s, true, false, "", "").is_some()
            }));
            assert!(ended.is_err() || !ended.unwrap());
        });
        let s = TcpStream::connect(address).unwrap();
        let mut key = rsa_server(&mut &s).unwrap();
        key.blob[200] ^= 1;
        let e = rsa_exchange(&mut &s, &mut &s, &key, true).err().unwrap();
        assert!(e.to_string().contains("changed on the way"), "{e}");
        drop(s);
        server.join().unwrap();
    }
}
