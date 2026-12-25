//! TFTP server (RFC 1350) with the options blksize, tsize, timeout and windowsize
//! (RFC 2347, 2348, 2349 and 7440). Every transfer has its own socket on the chosen address.
use super::{
    folder::{Folder, Problem, Upload},
    net::{self, lock, Running, Shared, Workers},
};
use std::{
    collections::{HashSet, VecDeque},
    fs::File,
    io::{self, BufReader, Read},
    net::{SocketAddr, UdpSocket},
    sync::{atomic::Ordering::Relaxed, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

const TRANSFERS: usize = 16;
const RETRIES: u32 = 5;
const WINDOW: u16 = 64;
const LONGEST: Duration = Duration::from_secs(3600);

const RRQ: u16 = 1;
const WRQ: u16 = 2;
const DATA: u16 = 3;
const ACK: u16 = 4;
const ERROR: u16 = 5;
const OACK: u16 = 6;

#[derive(Debug, PartialEq)]
struct Request {
    write: bool,
    name: String,
    text: bool,
    options: Vec<(String, String)>,
}

fn u16_at(p: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*p.get(i)?, *p.get(i + 1)?]))
}

/// Err holds the TFTP error code and text to send back. None is not a request at all.
fn request(p: &[u8]) -> Option<Result<Request, (u16, &'static str)>> {
    let write = match u16_at(p, 0)? {
        RRQ => false,
        WRQ => true,
        _ => return None,
    };
    let body = &p[2..];
    // Some clients leave out the last zero byte.
    let body = body.strip_suffix(&[0]).unwrap_or(body);
    let mut fields = body
        .split(|&b| b == 0)
        .map(|f| std::str::from_utf8(f).ok().map(str::to_owned));
    let (Some(Some(name)), Some(Some(mode))) = (fields.next(), fields.next()) else {
        return Some(Err((0, "Bad request")));
    };
    let text = match mode.to_ascii_lowercase().as_str() {
        "octet" | "binary" => false,
        "netascii" => true,
        _ => return Some(Err((4, "Use octet mode"))),
    };
    let mut options = Vec::new();
    while let (Some(Some(key)), Some(Some(value))) = (fields.next(), fields.next()) {
        if options.len() < 16 {
            options.push((key.to_ascii_lowercase(), value));
        }
    }
    Some(Ok(Request {
        write,
        name,
        text,
        options,
    }))
}

#[derive(Debug, PartialEq)]
struct Terms {
    block: usize,
    window: u16,
    timeout: Duration,
    /// The accepted options, to send back. Empty without options.
    reply: Vec<(&'static str, String)>,
}
/// Unknown options and values outside the standard are left out of the answer.
fn terms(r: &Request, size: Option<u64>) -> Terms {
    let mut t = Terms {
        block: 512,
        window: 1,
        timeout: Duration::from_secs(1),
        reply: Vec::new(),
    };
    for (key, value) in &r.options {
        let Ok(n) = value.parse::<u64>() else {
            continue;
        };
        let accepted = match key.as_str() {
            "blksize" if n >= 8 => {
                t.block = n.min(65464) as usize;
                ("blksize", t.block.to_string())
            }
            "windowsize" if (1..=65535).contains(&n) => {
                t.window = n.min(WINDOW.into()) as u16;
                ("windowsize", t.window.to_string())
            }
            "timeout" if (1..=255).contains(&n) => {
                t.timeout = Duration::from_secs(n);
                ("timeout", n.to_string())
            }
            "tsize" if r.write => ("tsize", n.to_string()),
            "tsize" => match size {
                Some(size) => ("tsize", size.to_string()),
                None => continue,
            },
            _ => continue,
        };
        if !t.reply.iter().any(|(k, _)| *k == accepted.0) {
            t.reply.push(accepted);
        }
    }
    t
}

fn error_packet(code: u16, text: &str) -> Vec<u8> {
    let mut p = ERROR.to_be_bytes().to_vec();
    p.extend(code.to_be_bytes());
    p.extend(text.as_bytes());
    p.push(0);
    p
}
fn problem_packet(p: &Problem) -> Vec<u8> {
    let code = match p {
        Problem::Missing => 1,
        Problem::ReadOnly => 2,
        Problem::TooLarge => 3,
        Problem::Exists => 6,
        Problem::Failed(_) => 0,
    };
    error_packet(code, &p.to_string())
}
fn ack(block: u64) -> Vec<u8> {
    let mut p = ACK.to_be_bytes().to_vec();
    p.extend((block as u16).to_be_bytes());
    p
}
fn oack(options: &[(&str, String)]) -> Vec<u8> {
    let mut p = OACK.to_be_bytes().to_vec();
    for (key, value) in options {
        p.extend(key.as_bytes());
        p.push(0);
        p.extend(value.as_bytes());
        p.push(0);
    }
    p
}

/// Netascii: a line end is CR LF and a lone CR is CR NUL.
struct ToNetascii<R> {
    from: R,
    next: Option<u8>,
}
impl<R: Read> Read for ToNetascii<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let mut n = 0;
        while n < out.len() {
            let mut b = [0];
            out[n] = if let Some(b) = self.next.take() {
                b
            } else if self.from.read(&mut b)? == 0 {
                break;
            } else {
                match b[0] {
                    b'\n' => {
                        self.next = Some(b'\n');
                        b'\r'
                    }
                    b'\r' => {
                        self.next = Some(0);
                        b'\r'
                    }
                    b => b,
                }
            };
            n += 1;
        }
        Ok(n)
    }
}
/// The reverse. `held` says that the last block ended with a CR.
fn from_netascii(data: &[u8], held: &mut bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    for &b in data {
        if std::mem::take(held) {
            match b {
                b'\n' => {
                    out.push(b'\n');
                    continue;
                }
                0 => {
                    out.push(b'\r');
                    continue;
                }
                _ => out.push(b'\r'),
            }
        }
        if b == b'\r' {
            *held = true
        } else {
            out.push(b)
        }
    }
    out
}

struct Transfer<'a> {
    socket: UdpSocket,
    shared: &'a Shared,
    terms: Terms,
    started: Instant,
    buffer: Vec<u8>,
}
type Outcome = Result<u64, String>;

impl Transfer<'_> {
    fn send(&self, packet: &[u8]) -> Result<(), String> {
        self.socket
            .send(packet)
            .map(|_| ())
            .map_err(|_| "the device stopped answering".into())
    }
    fn fail(&self, p: &Problem) -> String {
        let _ = self.send(&problem_packet(p));
        p.to_string()
    }
    /// The next packet before the deadline. None at the deadline.
    fn receive(&mut self, deadline: Instant) -> Result<Option<usize>, String> {
        loop {
            if self.shared.stopped() {
                let _ = self.send(&error_packet(0, "The server was stopped"));
                return Err("the server was stopped".into());
            }
            if self.started.elapsed() > LONGEST {
                let _ = self.send(&error_packet(0, "Took too long"));
                return Err("took too long".into());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            // At least a millisecond, because the system counts in those.
            let left = left.clamp(Duration::from_millis(1), net::TICK);
            if !crate::net::ready(&self.socket, false, left) {
                continue;
            }
            // The socket is connected, so packets from other senders never arrive here.
            match self.socket.recv(&mut self.buffer) {
                Ok(n) => {
                    if u16_at(&self.buffer[..n], 0) == Some(ERROR) {
                        let text = String::from_utf8_lossy(&self.buffer[4.min(n)..n]);
                        return Err(format!(
                            "the device stopped: {}",
                            text.trim_end_matches('\0')
                        ));
                    }
                    return Ok(Some(n));
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) => {}
                Err(e)
                    if e.kind() == io::ErrorKind::ConnectionReset
                        || e.kind() == io::ErrorKind::ConnectionRefused =>
                {
                    return Err("the device closed the transfer".into())
                }
                // For example a packet larger than the buffer. It is not ours.
                Err(_) => thread::sleep(Duration::from_millis(1)),
            }
        }
    }

    fn read(mut self, file: impl Read) -> Outcome {
        let mut file = file;
        if !self.terms.reply.is_empty() {
            let hello = oack(&self.terms.reply);
            let mut tries = 0;
            'hello: loop {
                self.send(&hello)?;
                let deadline = Instant::now() + self.terms.timeout;
                while let Some(n) = self.receive(deadline)? {
                    let p = &self.buffer[..n];
                    if u16_at(p, 0) == Some(ACK) && u16_at(p, 2) == Some(0) {
                        break 'hello;
                    }
                }
                tries += 1;
                if tries > RETRIES {
                    return Err("no answer".into());
                }
            }
        }
        // Blocks that were sent and not confirmed. The number of the first one is `base`.
        let mut window: VecDeque<Vec<u8>> = VecDeque::new();
        let mut base = 1u64;
        let mut all_read = false;
        let mut total = 0;
        let mut tries = 0;
        // Position in the window of the first block to send now.
        let mut from = 0;
        loop {
            while !all_read && window.len() < self.terms.window.into() {
                let number = base + window.len() as u64;
                let mut p = DATA.to_be_bytes().to_vec();
                p.extend((number as u16).to_be_bytes());
                let body = (&mut file)
                    .take(self.terms.block as u64)
                    .read_to_end(&mut p)
                    .map_err(|e| self.fail(&e.into()))?;
                all_read = body < self.terms.block;
                window.push_back(p);
            }
            for p in window.iter().skip(from) {
                self.send(p)?;
            }
            let deadline = Instant::now() + self.terms.timeout;
            from = loop {
                let Some(n) = self.receive(deadline)? else {
                    tries += 1;
                    if tries > RETRIES {
                        return Err("no answer".into());
                    }
                    break 0;
                };
                let p = &self.buffer[..n];
                if u16_at(p, 0) != Some(ACK) {
                    continue;
                }
                let Some(number) = u16_at(p, 2) else { continue };
                let confirmed = usize::from(number.wrapping_sub((base - 1) as u16));
                // A repeated confirmation never causes data to be sent again. Answering it
                // doubles every packet from then on: the sorcerer's apprentice bug.
                if confirmed == 0 || confirmed > window.len() {
                    continue;
                }
                for p in window.drain(..confirmed) {
                    total += p.len() as u64 - 4;
                    self.shared.sent.fetch_add(p.len() as u64 - 4, Relaxed);
                }
                base += confirmed as u64;
                tries = 0;
                // What is left was lost: the client confirms the last block before a gap.
                break 0;
            };
            if all_read && window.is_empty() {
                return Ok(total);
            }
        }
    }

    fn write(mut self, mut upload: Upload, text: bool) -> Outcome {
        let mut last = if self.terms.reply.is_empty() {
            ack(0)
        } else {
            oack(&self.terms.reply)
        };
        self.send(&last)?;
        let mut expected = 1u64;
        let mut unconfirmed = 0;
        let mut gap = false;
        let mut held = false;
        let mut tries = 0;
        let mut total = 0u64;
        loop {
            let deadline = Instant::now() + self.terms.timeout;
            let Some(n) = self.receive(deadline)? else {
                tries += 1;
                if tries > RETRIES {
                    return Err("no answer".into());
                }
                if expected > 1 {
                    last = ack(expected - 1);
                    unconfirmed = 0;
                }
                self.send(&last)?;
                continue;
            };
            let p = &self.buffer[..n];
            if u16_at(p, 0) != Some(DATA) || n < 4 || n - 4 > self.terms.block {
                continue;
            }
            let number = u16_at(p, 2).unwrap_or_default();
            if number != expected as u16 {
                if number == (expected - 1) as u16 && expected > 1 {
                    // The confirmation was lost.
                    self.send(&ack(expected - 1))?;
                    unconfirmed = 0;
                } else if number.wrapping_sub(expected as u16) < self.terms.window && !gap {
                    // A block was lost. One confirmation makes the client go back.
                    gap = true;
                    if expected > 1 {
                        self.send(&ack(expected - 1))?;
                        unconfirmed = 0;
                    }
                }
                continue;
            }
            let body = &p[4..];
            let end = body.len() < self.terms.block;
            let decoded;
            let body = if text {
                decoded = from_netascii(body, &mut held);
                &decoded
            } else {
                body
            };
            if let Err(p) = upload.write(body) {
                return Err(self.fail(&p));
            }
            total += body.len() as u64;
            self.shared.received.fetch_add(body.len() as u64, Relaxed);
            expected += 1;
            unconfirmed += 1;
            tries = 0;
            gap = false;
            if end {
                if held {
                    upload.write(b"\r").map_err(|p| self.fail(&p))?;
                }
                // Confirm only what is safely stored under its name.
                upload.finish().map_err(|p| self.fail(&p))?;
                let done = ack(expected - 1);
                self.send(&done)?;
                self.linger(&done, (expected - 1) as u16);
                return Ok(total);
            }
            if unconfirmed >= self.terms.window {
                self.send(&ack(expected - 1))?;
                unconfirmed = 0;
            }
        }
    }

    /// The last confirmation can get lost, so repeat it when the last block comes again.
    fn linger(&mut self, done: &[u8], number: u16) {
        let deadline = Instant::now() + (self.terms.timeout * 2).min(Duration::from_secs(5));
        while let Ok(Some(n)) = self.receive(deadline) {
            let p = &self.buffer[..n];
            if u16_at(p, 0) == Some(DATA) && u16_at(p, 2) == Some(number) {
                let _ = self.send(done);
            }
        }
    }
}

fn run(r: &Request, socket: UdpSocket, folder: &Folder, shared: &Shared) -> Outcome {
    // Network devices write paths in both styles, often with a slash in front.
    let name = r.name.replace('\\', "/");
    let parts: Vec<String> = name
        .trim_start_matches('/')
        .split('/')
        .map(Into::into)
        .collect();
    let refuse = |p: Problem| {
        let _ = socket.send(&problem_packet(&p));
        p.to_string()
    };
    let transfer = |socket, terms: Terms| Transfer {
        socket,
        shared,
        buffer: vec![0; terms.block + 5],
        terms,
        started: Instant::now(),
    };
    if r.write {
        let upload = folder.create(&parts).map_err(refuse)?;
        let terms = terms(r, None);
        let announced = r
            .options
            .iter()
            .find(|(k, _)| k == "tsize")
            .and_then(|(_, v)| v.parse::<u64>().ok());
        if announced.is_some_and(|n| n > folder.rules.largest) {
            return Err(refuse(Problem::TooLarge));
        }
        transfer(socket, terms).write(upload, r.text)
    } else {
        let (file, item): (File, _) = folder.open(&parts).map_err(refuse)?;
        let file = BufReader::with_capacity(64 << 10, file);
        // The size in netascii is not known in advance.
        let terms = terms(r, (!r.text).then_some(item.size));
        if r.text {
            transfer(socket, terms).read(ToNetascii {
                from: file,
                next: None,
            })
        } else {
            transfer(socket, terms).read(file)
        }
    }
}

pub fn start(socket: UdpSocket, folder: Arc<Folder>, shared: Arc<Shared>) -> io::Result<Running> {
    let address = socket.local_addr()?;
    socket.set_read_timeout(Some(Duration::from_millis(200)))?;
    let running = shared.clone();
    let thread = thread::spawn(move || {
        let mut workers = Workers::new();
        let busy: Arc<Mutex<HashSet<SocketAddr>>> = Default::default();
        let mut packet = vec![0; 2048];
        while !shared.stopped() {
            if !crate::net::ready(&socket, false, net::TICK) {
                continue;
            }
            // Windows reports the closed port of an earlier client as an error here.
            let Ok((n, peer)) = socket.recv_from(&mut packet) else {
                continue;
            };
            let r = match request(&packet[..n]) {
                None => continue,
                Some(Ok(r)) => r,
                Some(Err((code, text))) => {
                    let _ = socket.send_to(&error_packet(code, text), peer);
                    shared.log(format!("{}  bad request: {text}", peer.ip()));
                    continue;
                }
            };
            // An impatient client repeats its request while the transfer starts.
            if !lock(&busy).insert(peer) {
                continue;
            }
            let own = UdpSocket::bind((address.ip(), 0)).and_then(|s| {
                s.connect(peer)?;
                // Only a damaged packet can make a read wait after `ready`.
                s.set_read_timeout(Some(Duration::from_millis(200)))?;
                Ok(s)
            });
            let (Some(place), Ok(own)) = (shared.admit(TRANSFERS), own) else {
                lock(&busy).remove(&peer);
                let _ = socket.send_to(&error_packet(0, "Busy, try again later"), peer);
                shared.log(format!("{} refused: too many transfers", peer.ip()));
                continue;
            };
            let (folder, shared, busy) = (folder.clone(), shared.clone(), busy.clone());
            workers.spawn(move || {
                let result = run(&r, own, &folder, &shared);
                let what = if r.write { "receive" } else { "send" };
                let result = match result {
                    Ok(n) => format!("{n} bytes"),
                    Err(e) => e,
                };
                let name: String = r.name.chars().take(200).collect();
                shared.log(format!("{}  {what} {name}  {result}", peer.ip()));
                lock(&busy).remove(&peer);
                drop(place);
            });
        }
    });
    Ok(Running::new(running, address, thread))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_and_options() {
        let p = b"\0\x01dir\\a.bin\0OCTET\0blksize\x00100000\0TSIZE\x000\0windowsize\x00500\0timeout\x000\0x\0y\0";
        let r = request(p).unwrap().unwrap();
        assert_eq!(
            (r.write, r.text, r.name.as_str()),
            (false, false, "dir\\a.bin")
        );
        let t = terms(&r, Some(7));
        assert_eq!((t.block, t.window), (65464, 64));
        assert_eq!(
            t.reply,
            [
                ("blksize", "65464".to_owned()),
                ("tsize", "7".into()),
                ("windowsize", "64".into())
            ]
        );
        assert!(request(b"\0\x03\0\x01").is_none() && request(b"\0").is_none());
        assert!(request(b"\0\x01").unwrap().is_err());
        assert!(request(b"\0\x01a\0mail\0").unwrap().is_err());
        assert!(request(b"\0\x01\xff\0octet\0").unwrap().is_err());
    }

    #[test]
    fn netascii_round_trip() {
        let raw = b"a\nb\r\nc\r";
        let mut coded = Vec::new();
        let mut reader = ToNetascii {
            from: &raw[..],
            next: None,
        };
        reader.read_to_end(&mut coded).unwrap();
        assert_eq!(coded, b"a\r\nb\r\0\r\nc\r\0");
        let mut held = false;
        let mut back = Vec::new();
        for piece in coded.chunks(1) {
            back.extend(from_netascii(piece, &mut held));
        }
        assert_eq!(back, raw);
        assert!(!held);
    }
}
