//! Client of the X Display Manager Control Protocol, version 1. It asks a server for a login
//! screen. The server then connects back to a display that starts here for this session only.
use super::{model::*, server::*};
use anyhow::{bail, ensure, Context, Result};
use std::{
    net::{IpAddr, SocketAddr, TcpListener, ToSocketAddrs, UdpSocket},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const COOKIE: &[u8] = b"MIT-MAGIC-COOKIE-1";

/// Packets that the server sends.
#[derive(Debug, PartialEq)]
pub enum Packet {
    Willing {
        host: String,
        status: String,
    },
    Unwilling {
        status: String,
    },
    Accept {
        session: u32,
        name: Vec<u8>,
        cookie: Zeroizing<Vec<u8>>,
    },
    Decline {
        status: String,
    },
    Refuse {
        session: u32,
    },
    Failed {
        session: u32,
        status: String,
    },
    Alive {
        running: bool,
        session: u32,
    },
}
struct In<'a>(&'a [u8]);
impl<'a> In<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        ensure!(n <= self.0.len(), "short packet");
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok((self.u16()? as u32) << 16 | self.u16()? as u32)
    }
    fn array(&mut self) -> Result<&'a [u8]> {
        let n = self.u16()? as usize;
        self.take(n)
    }
    fn text(&mut self) -> Result<String> {
        let s = String::from_utf8_lossy(self.array()?).into_owned();
        Ok(s.chars().filter(|c| !c.is_control()).take(200).collect())
    }
}
pub fn parse(b: &[u8]) -> Result<Packet> {
    let mut r = In(b);
    ensure!(r.u16()? == 1, "other version");
    let (op, len) = (r.u16()?, r.u16()?);
    ensure!(len as usize == r.0.len(), "wrong length");
    let p = match op {
        5 => {
            r.array()?;
            Packet::Willing {
                host: r.text()?,
                status: r.text()?,
            }
        }
        6 => {
            r.array()?;
            Packet::Unwilling { status: r.text()? }
        }
        8 => {
            let session = r.u32()?;
            r.array()?;
            r.array()?;
            Packet::Accept {
                session,
                name: r.array()?.to_vec(),
                cookie: Zeroizing::new(r.array()?.to_vec()),
            }
        }
        9 => Packet::Decline { status: r.text()? },
        11 => Packet::Refuse { session: r.u32()? },
        12 => Packet::Failed {
            session: r.u32()?,
            status: r.text()?,
        },
        14 => Packet::Alive {
            running: r.u8()? != 0,
            session: r.u32()?,
        },
        _ => bail!("unknown packet"),
    };
    Ok(p)
}
fn packet(op: u16, body: &[u8]) -> Vec<u8> {
    let mut b = vec![0, 1];
    b.extend(op.to_be_bytes());
    b.extend((body.len() as u16).to_be_bytes());
    b.extend(body);
    b
}
fn array(b: &mut Vec<u8>, v: &[u8]) {
    b.extend((v.len() as u16).to_be_bytes());
    b.extend(v)
}
/// Query without authentication of the server, which hardly any server supports.
pub fn query() -> Vec<u8> {
    packet(2, &[0])
}
pub fn request(display: u16, address: IpAddr) -> Vec<u8> {
    let mut b = display.to_be_bytes().to_vec();
    let (kind, address) = match address {
        IpAddr::V4(a) => (0u16, a.octets().to_vec()),
        IpAddr::V6(a) => (6, a.octets().to_vec()),
    };
    b.push(1);
    b.extend(kind.to_be_bytes());
    b.push(1);
    array(&mut b, &address);
    array(&mut b, b"");
    array(&mut b, b"");
    b.push(1);
    array(&mut b, COOKIE);
    array(&mut b, b"");
    packet(7, &b)
}
pub fn manage(session: u32, display: u16) -> Vec<u8> {
    let mut b = session.to_be_bytes().to_vec();
    b.extend(display.to_be_bytes());
    array(&mut b, b"MIT-unspecified");
    packet(10, &b)
}
pub fn keep_alive(session: u32, display: u16) -> Vec<u8> {
    let mut b = display.to_be_bytes().to_vec();
    b.extend(session.to_be_bytes());
    packet(13, &b)
}

/// The address of this computer that packets to `to` come from.
pub fn local_address(to: SocketAddr) -> Result<IpAddr> {
    if to.ip().is_loopback() {
        return Ok(to.ip());
    }
    #[cfg(windows)]
    {
        use windows::Win32::{
            NetworkManagement::IpHelper::{GetBestRoute2, MIB_IPFORWARD_ROW2},
            Networking::WinSock::{AF_INET, SOCKADDR_INET},
        };
        let (mut row, mut from) = (MIB_IPFORWARD_ROW2::default(), SOCKADDR_INET::default());
        let dest: SOCKADDR_INET = match to {
            SocketAddr::V4(a) => a.into(),
            SocketAddr::V6(a) => a.into(),
        };
        unsafe {
            GetBestRoute2(None, 0, None, &dest, 0, &mut row, &mut from)
                .ok()
                .context("No network route to the server")?;
            Ok(if from.si_family == AF_INET {
                IpAddr::V4(from.Ipv4.sin_addr.into())
            } else {
                IpAddr::V6(from.Ipv6.sin6_addr.into())
            })
        }
    }
    #[cfg(not(windows))]
    {
        // Choosing a peer for a socket sends nothing, but it selects the local address.
        let any: SocketAddr = match to {
            SocketAddr::V4(_) => (std::net::Ipv4Addr::UNSPECIFIED, 0).into(),
            SocketAddr::V6(_) => (std::net::Ipv6Addr::UNSPECIFIED, 0).into(),
        };
        let s = UdpSocket::bind(any)?;
        s.connect(to).context("No network route to the server")?;
        Ok(s.local_addr()?.ip())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    /// What happens now, before the first window of the server.
    Starting(String),
    Running,
    Ended(String),
}
pub struct Shared {
    pub phase: Mutex<Phase>,
    pub run: Mutex<Option<Running>>,
    pub look: Mutex<Look>,
    /// Text that the server put on the clipboard, and when.
    pub copied: Mutex<Option<(Instant, String)>>,
    stop: AtomicBool,
    wake: Box<dyn Fn() + Send + Sync>,
}
impl Shared {
    fn set(&self, p: Phase) {
        *lock(&self.phase) = p;
        (self.wake)()
    }
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}
#[derive(Clone)]
pub struct Target {
    pub host: String,
    pub port: u16,
    pub size: (i32, i32),
    pub dpi: i32,
    pub ipv4_only: bool,
    pub primary: bool,
}
/// A session. Dropping it closes the display and with it the programs of the server.
pub struct Session(pub Arc<Shared>);
impl Drop for Session {
    fn drop(&mut self) {
        self.0.stop.store(true, Ordering::Relaxed);
        lock(&self.0.run).take();
    }
}
impl Session {
    pub fn start(t: Target, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let first = Phase::Starting(format!("Looking for {}", t.host));
        let shared = Arc::new(Shared {
            phase: Mutex::new(first),
            run: Default::default(),
            look: Mutex::new(Look::ARROW),
            copied: Default::default(),
            stop: Default::default(),
            wake: Box::new(wake),
        });
        let s = shared.clone();
        thread::spawn(move || {
            let end = match session(&t, &s) {
                Ok(()) => "The server ended the session".into(),
                Err(e) => format!("{e:#}"),
            };
            lock(&s.run).take();
            s.set(Phase::Ended(end))
        });
        Self(shared)
    }
}

/// Shows the screen in a tab, so there is little to do on this side.
struct Pane(Arc<Shared>);
impl Host for Pane {
    fn run(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Look(l) => *lock(&self.0.look) = l,
            Cmd::Clipboard(t) => *lock(&self.0.copied) = Some((Instant::now(), t)),
            Cmd::Dirty(_) | Cmd::Resized | Cmd::Changed => {}
            _ => return,
        }
        (self.0.wake)()
    }
}

/// How long to wait for an answer before the packet is sent again.
fn step(n: u32) -> Duration {
    let unit = if cfg!(test) { 100 } else { 1000 };
    Duration::from_millis(unit << n.min(3))
}
struct Line<'a> {
    socket: UdpSocket,
    shared: &'a Shared,
}
impl Line<'_> {
    /// Wait for one packet of the server.
    fn hear(&self, wait: Duration) -> Result<Option<Packet>> {
        let end = Instant::now() + wait;
        let mut b = [0; 8192];
        while Instant::now() < end {
            ensure!(!self.shared.stopped(), "Closed");
            match self.socket.recv(&mut b) {
                // Packets that make no sense count as noise.
                Ok(n) => {
                    if let Ok(p) = parse(&b[..n]) {
                        return Ok(Some(p));
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {
                    // Windows reports a closed port this way. A server may still start.
                    thread::sleep(Duration::from_millis(200))
                }
                Err(_) => {}
            }
        }
        Ok(None)
    }
    /// Send a packet until `want` accepts an answer.
    fn ask<T>(
        &self,
        packet: &[u8],
        tries: u32,
        mut want: impl FnMut(Packet) -> Result<Option<T>>,
    ) -> Result<Option<T>> {
        for n in 0..tries {
            self.socket.send(packet).context("Sending to the server")?;
            let end = Instant::now() + step(n);
            while let Some(left) = end.checked_duration_since(Instant::now()) {
                let Some(p) = self.hear(left)? else { break };
                if let Some(t) = want(p)? {
                    return Ok(Some(t));
                }
            }
        }
        Ok(None)
    }
}
fn reason(text: &str, status: &str) -> anyhow::Error {
    match status.trim() {
        "" => anyhow::anyhow!("{text}"),
        s => anyhow::anyhow!("{text}: {s}"),
    }
}

fn session(t: &Target, shared: &Arc<Shared>) -> Result<()> {
    let to = (&t.host[..], t.port)
        .to_socket_addrs()
        .with_context(|| format!("Finding {}", t.host))?
        .filter(|a| a.is_ipv4() || !t.ipv4_only)
        .min_by_key(|a| a.is_ipv6())
        .with_context(|| format!("{} has no usable address", t.host))?;
    let mine = local_address(to)?;
    let socket = UdpSocket::bind((mine, 0)).context("Opening a UDP port")?;
    socket.connect(to)?;
    socket.set_read_timeout(Some(Duration::from_millis(100)))?;
    let line = Line { socket, shared };
    let name = &t.host;

    let host = line.ask(&query(), 4, |p| match p {
        Packet::Willing { host, status } => Ok(Some((host, status))),
        Packet::Unwilling { status } => Err(reason("The server offers no login", &status)),
        _ => Ok(None),
    })?;
    let (host, _) = host.with_context(|| {
        format!(
            "{name} does not answer on UDP port {}. XDMCP is off on most servers and must be turned on in the display manager.",
            t.port
        )
    })?;
    shared.set(Phase::Starting(format!(
        "{} answers. Asking for a login screen",
        if host.is_empty() { name } else { &host }
    )));

    // Only the address that the server uses, and only from now until the tab closes.
    let (listener, display) = (1..100)
        .find_map(|n| Some((TcpListener::bind((mine, 6000 + n)).ok()?, n)))
        .context("No free display between 1 and 99")?;
    let accept = line.ask(&request(display, mine), 4, |p| match p {
        Packet::Accept {
            session,
            name,
            cookie,
        } => Ok(Some((session, name, cookie))),
        Packet::Decline { status } => Err(reason("The server refused the display", &status)),
        _ => Ok(None),
    })?;
    let (id, kind, cookie) = accept.context("The server stopped answering")?;
    // Without a cookie everyone on the server could watch this screen and its keys.
    ensure!(
        kind == COOKIE && (8..=256).contains(&cookie.len()),
        "The server does not protect the screen with a cookie, so Signalmast Terminals does not connect"
    );
    let run = start(
        listener,
        Config {
            cookie: cookie.to_vec(),
            peer: to.ip(),
            rooted: true,
            size: t.size,
            dpi: t.dpi,
            monitors: vec![],
            primary: t.primary,
        },
        mpsc::channel(),
        {
            let pane = Pane(shared.clone());
            move || Box::new(pane)
        },
    )?;
    let status = run.status.clone();
    *lock(&shared.run) = Some(run);
    let port = 6000 + display;
    shared.set(Phase::Starting("Waiting for the login screen".into()));

    let failed = |p: &Packet| match p {
        Packet::Failed { session, status } if *session == id => {
            Some(reason("The server could not open the display", status))
        }
        Packet::Refuse { session } if *session == id => {
            Some(anyhow::anyhow!("The server refused the session"))
        }
        _ => None,
    };
    let begun = Instant::now();
    let mut sent = 0;
    while lock(&status).clients == 0 {
        ensure!(!lock(&status).ended, "The display stopped");
        if begun.elapsed() > Duration::from_secs(45) {
            bail!("{name} accepted, but cannot reach this computer. Allow Signalmast Terminals in the firewall: the server connects to {mine}, TCP port {port}.")
        }
        if begun.elapsed().as_secs() / 8 >= sent {
            line.socket.send(&manage(id, display))?;
            sent += 1;
            if sent == 2 {
                shared.set(Phase::Starting(format!("Waiting for the login screen. {name} must be able to reach this computer on TCP port {port}, so check the firewall.")))
            }
        }
        if let Some(e) = line
            .hear(Duration::from_millis(300))?
            .as_ref()
            .and_then(failed)
        {
            return Err(e);
        }
    }
    shared.set(Phase::Running);

    let mut last = Instant::now();
    let mut empty: Option<Instant> = None;
    loop {
        ensure!(!lock(&status).ended, "The display stopped");
        if let Some(e) = line
            .hear(Duration::from_millis(500))?
            .as_ref()
            .and_then(failed)
        {
            return Err(e);
        }
        // The login screen closes just before the desktop starts, so wait a moment.
        let gone = lock(&status).clients == 0;
        let since = *empty.get_or_insert_with(Instant::now);
        if !gone {
            empty = None
        }
        let check = gone && since.elapsed() > Duration::from_secs(3);
        if gone && since.elapsed() > Duration::from_secs(30) {
            return Ok(());
        }
        let pause = if check { 3 } else { 60 };
        if last.elapsed() > Duration::from_secs(pause) {
            last = Instant::now();
            let alive = line.ask(&keep_alive(id, display), 4, |p| match p {
                Packet::Alive { running, session } => Ok(Some(running && session == id)),
                p => match failed(&p) {
                    Some(e) => Err(e),
                    None => Ok(None),
                },
            })?;
            match alive {
                Some(true) => {}
                Some(false) => return Ok(()),
                None => bail!("{name} stopped answering"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn xdmcp_packets_have_the_layout_of_the_standard() {
        assert_eq!(query(), [0, 1, 0, 2, 0, 1, 0]);
        let r = request(5, IpAddr::from([10, 0, 0, 7]));
        assert_eq!(r[..6], [0, 1, 0, 7, 0, r.len() as u8 - 6]);
        assert_eq!(r[6..19], [0, 5, 1, 0, 0, 1, 0, 4, 10, 0, 0, 7, 0]);
        assert_eq!(keep_alive(0x01020304, 9)[6..], [0, 9, 1, 2, 3, 4]);
        let m = manage(1, 2);
        assert_eq!(m[6..14], [0, 0, 0, 1, 0, 2, 0, 15]);
        let mut b = vec![0, 0, 0, 9, 0, 0, 0, 0];
        array(&mut b, COOKIE);
        array(&mut b, &[7; 16]);
        assert_eq!(
            parse(&packet(8, &b)).unwrap(),
            Packet::Accept {
                session: 9,
                name: COOKIE.to_vec(),
                cookie: Zeroizing::new(vec![7; 16]),
            }
        );
    }
    #[test]
    fn xdmcp_ignores_broken_packets() {
        let mut b = vec![0, 0, 0, 9, 0, 0, 0, 0];
        array(&mut b, COOKIE);
        array(&mut b, &[7; 16]);
        let good = packet(8, &b);
        for n in 0..good.len() {
            assert!(parse(&good[..n]).is_err(), "{n}");
        }
        for op in 0..20 {
            for fill in [0u8, 1, 0xff] {
                let _ = parse(&packet(op, &[fill; 40]));
            }
        }
        let mut long = good.clone();
        long.push(0);
        assert!(parse(&long).is_err());
    }
    #[test]
    fn xdmcp_uses_the_address_of_the_route() {
        let lo: SocketAddr = "127.0.0.1:177".parse().unwrap();
        assert_eq!(local_address(lo).unwrap(), lo.ip());
        // An address for documentation. Nothing is sent to it.
        if let Ok(a) = local_address("192.0.2.1:177".parse().unwrap()) {
            assert!(!a.is_unspecified() && a.is_ipv4());
        }
    }
}
