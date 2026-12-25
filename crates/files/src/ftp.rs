//! Built-in FTP client with explicit and implicit TLS for the file browser.
mod list;
use crate::{
    protocol::Profile,
    remote::{Ask, Connector, Entry, Features, Inside, Login, Presence, Progress, Remote},
    stage::{self, Move},
    time::{civil_time, now},
    trust,
};
use anyhow::{anyhow, bail, ensure, Context, Result};
use list::{fact, is_windows, link_name, parse_facts, parse_list, timestamp, unix_row};
use rustls::{pki_types::ServerName, ClientConfig, ClientConnection, StreamOwned};
use std::{
    collections::{HashMap, HashSet},
    fmt,
    io::{self, BufRead, BufReader, Read, Write},
    net::{IpAddr, Shutdown, SocketAddr, TcpStream, ToSocketAddrs},
    sync::{atomic::Ordering, Arc},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

/// Without a time limit in the session.
const CONNECT: Duration = Duration::from_secs(15);
const IO: Duration = Duration::from_secs(30);
/// Quiet time after which the control connection is probed with NOOP.
const IDLE: Duration = Duration::from_secs(30);
const MAX_LINE: usize = 4096;
const MAX_REPLY: usize = 64 * 1024;
const MAX_LISTING: usize = 64 * 1024 * 1024;
const MAX_ENTRIES: usize = 500_000;
const MAX_LINKS: usize = 100;
/// How long a folder listing tells links from folders.
const RECENT: Duration = Duration::from_secs(10);
pub use crate::protocol::FTP_IMPLICIT_PORT as IMPLICIT_PORT;

/// The login has no password unless the vault supplied one.
/// A shared catalog can turn encryption off. Ask once before a password from the vault goes out
/// in plain text, and again when earlier connections to this server were encrypted.
fn protected(known: &std::path::Path, key: &str, tls: bool, ask: &dyn Ask) -> Result<()> {
    let seen = if tls {
        trust::Identity::Authority
    } else {
        trust::Identity::Open {
            why: "Others on the network can read your user name, password and files. Turn on encryption in the session settings if the server supports it.".into(),
        }
    };
    let e = match trust::check(known, key, &seen) {
        Err(e) => e,
        Ok(()) => return Ok(()),
    };
    let question = e.downcast::<trust::Question>()?;
    let answer = ask.ask(&format!("{question} Continue anyway (yes/no)?"), false)?;
    ensure!(
        answer.trim().eq_ignore_ascii_case("yes"),
        "Canceled. The password was not sent"
    );
    question.accept(known)
}
pub fn connector(p: &Profile, login: Login) -> Connector {
    let p = p.clone();
    Box::new(move |ask| {
        let tls = (p.ftp_tls || p.ftp_implicit).then(web_tls).transpose()?;
        Ok(Box::new(Ftp::connect(&p, login, tls, ask)?))
    })
}

/// Shared by the control and data connections so that TLS sessions can be resumed.
pub(crate) fn web_tls() -> Result<Arc<ClientConfig>> {
    #[allow(unused_mut)]
    let mut roots = rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    // The live tests use a server with its own certificate authority.
    #[cfg(any(test, feature = "testing"))]
    if let Some(path) = signalmast_core::testing::var("SIGNALMAST_TEST_CA") {
        use rustls::pki_types::pem::PemObject;
        roots.add(rustls::pki_types::CertificateDer::from_pem_file(path)?)?;
    }
    // Ring is the only provider this build includes.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    Ok(Arc::new(
        ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth(),
    ))
}

/// A negative or unexpected server reply. The control connection stays usable.
#[derive(Debug)]
struct Rejected {
    code: u16,
    text: String,
}
impl fmt::Display for Rejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Server replied {} {}", self.code, self.text)
    }
}
impl std::error::Error for Rejected {}

/// Signalmast itself declined the operation. The control connection stays usable.
#[derive(Debug)]
struct Declined(String);
impl fmt::Display for Declined {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Declined {}

/// The server refused the login, so another password may work.
#[derive(Debug)]
struct Denied(String);
impl fmt::Display for Denied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Login failed: {}", self.0)
    }
}
impl std::error::Error for Denied {}

#[derive(Debug)]
struct Reply {
    code: u16,
    /// Lines without the status code prefix.
    lines: Vec<String>,
}
impl Reply {
    fn text(&self) -> String {
        clean(self.lines.first().map_or("", String::as_str), 200)
    }
    fn rejected(&self) -> anyhow::Error {
        Rejected {
            code: self.code,
            text: self.text(),
        }
        .into()
    }
    fn expect(self, class: u16) -> Result<Self> {
        if self.code / 100 == class {
            Ok(self)
        } else {
            Err(self.rejected())
        }
    }
}

/// Server text shown to the user: no control characters, bounded length.
fn clean(s: &str, max: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(max).collect()
}

fn read_line(r: &mut impl BufRead) -> Result<String> {
    let mut line = Vec::new();
    r.take(MAX_LINE as u64 + 1)
        .read_until(b'\n', &mut line)
        .context("The server did not answer")?;
    ensure!(!line.is_empty(), "The server closed the connection");
    ensure!(line.ends_with(b"\n"), "The server reply is too long or cut");
    line.pop();
    if line.ends_with(b"\r") {
        line.pop();
    }
    Ok(String::from_utf8_lossy(&line).into_owned())
}

fn read_reply(r: &mut impl BufRead) -> Result<Reply> {
    let first = read_line(r)?;
    let b = first.as_bytes();
    ensure!(
        b.len() >= 3
            && (b'1'..=b'5').contains(&b[0])
            && b[1].is_ascii_digit()
            && b[2].is_ascii_digit()
            && matches!(b.get(3), None | Some(b' ' | b'-')),
        "Invalid FTP reply. Check that this is an FTP port"
    );
    let code = first[..3].parse::<u16>()?;
    let mut lines = vec![first.get(4..).unwrap_or("").to_string()];
    if b.get(3) == Some(&b'-') {
        let end = format!("{code} ");
        let mut total = first.len();
        loop {
            let line = read_line(r)?;
            total += line.len() + 1;
            ensure!(
                total <= MAX_REPLY && lines.len() < 1000,
                "The server reply is too long"
            );
            if let Some(rest) = line.strip_prefix(&end) {
                lines.push(rest.into());
                break;
            }
            lines.push(line);
        }
    }
    Ok(Reply { code, lines })
}

enum Stream {
    Plain(TcpStream),
    Tls(Box<StreamOwned<ClientConnection, TcpStream>>),
}
impl Stream {
    fn tcp(&self) -> &TcpStream {
        match self {
            Self::Plain(s) => s,
            Self::Tls(s) => &s.sock,
        }
    }
}
impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain(s) => s.read(buf),
            Self::Tls(s) => s.read(buf),
        }
    }
}
impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Plain(s) => s.write(buf),
            Self::Tls(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Plain(s) => s.flush(),
            Self::Tls(s) => s.flush(),
        }
    }
}

fn wrap(mut tcp: TcpStream, tls: &Arc<ClientConfig>, host: &str) -> Result<Stream> {
    let name = ServerName::try_from(host.to_string())
        .map_err(|_| anyhow!("Enter a valid host name for TLS"))?;
    let mut conn = ClientConnection::new(tls.clone(), name)?;
    while conn.is_handshaking() {
        conn.complete_io(&mut tcp).map_err(|e| {
            anyhow!(
                "TLS with {host} failed: {e}. The server certificate must be valid for this \
                 host name; nothing was sent unencrypted"
            )
        })?;
    }
    Ok(Stream::Tls(Box::new(StreamOwned::new(conn, tcp))))
}

fn tcp_connect(addr: &SocketAddr, limit: Duration) -> io::Result<TcpStream> {
    let tcp = TcpStream::connect_timeout(addr, limit)?;
    tcp.set_read_timeout(Some(IO))?;
    tcp.set_write_timeout(Some(IO))?;
    Ok(tcp)
}

struct Settings {
    host: String,
    port: u16,
    user: String,
    login: Login,
    tls: Option<Arc<ClientConfig>>,
    /// Start with TLS instead of asking for it.
    implicit: bool,
    /// Time to reach the server.
    limit: Duration,
    ipv4_only: bool,
}

#[derive(Clone, Copy, Default)]
struct Caps {
    mlsd: bool,
    size: bool,
    utf8: bool,
    mdtm: bool,
    mfmt: bool,
    unique: bool,
    auth_tls: bool,
    chmod: bool,
}
/// The kind of an item in a listing that looks like `ls -l`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Shown {
    Folder,
    Link,
}
struct Listing {
    dir: String,
    entries: Vec<Entry>,
    /// Output of LIST, empty when MLSD was used.
    raw: Vec<u8>,
    /// The listing has content, so it tells which names are missing. Servers also send an empty
    /// listing for a folder that they may not read.
    proof: bool,
}

struct Conn {
    ctrl: BufReader<Stream>,
    peer: IpAddr,
    host: String,
    tls: Option<Arc<ClientConfig>>,
    caps: Caps,
    epsv: bool,
    limit: Duration,
    used: Instant,
    /// Names in folders that the server shows. A folder outside this map may hide files.
    names: HashMap<String, HashSet<String>>,
    /// What LIST said about items, for servers whose MLSD shows a link as a folder.
    shown: HashMap<String, Shown>,
    looked: Option<(String, Instant)>,
    /// LIST can add which items are links.
    links: bool,
    /// MLSD marks links itself, so a folder there is a folder.
    marked: bool,
    /// The files of one folder, as a recent listing showed them. Unlike `names`, this tells
    /// links from files.
    rows: Option<(String, Instant, HashMap<String, Entry>)>,
}

impl Conn {
    /// Connect and secure the control channel. No credentials are sent yet.
    fn open(s: &Settings) -> Result<Self> {
        let addrs = (s.host.as_str(), s.port)
            .to_socket_addrs()
            .with_context(|| format!("Unknown host {}. Check the host name", s.host))?;
        let mut last = None;
        let mut tcp = None;
        for addr in addrs.filter(|a| !s.ipv4_only || a.is_ipv4()).take(4) {
            match tcp_connect(&addr, s.limit) {
                Ok(t) => {
                    tcp = Some(t);
                    break;
                }
                Err(e) => last = Some(e),
            }
        }
        let Some(tcp) = tcp else {
            bail!(
                "Cannot connect to {}:{}: {}",
                s.host,
                s.port,
                last.map_or_else(
                    || if s.ipv4_only {
                        "no IPv4 address"
                    } else {
                        "no address"
                    }
                    .into(),
                    |e| e.to_string()
                )
            )
        };
        let peer = tcp.peer_addr()?.ip();
        let mut c = Self {
            ctrl: BufReader::new(Stream::Plain(tcp)),
            peer,
            host: s.host.clone(),
            tls: None,
            caps: Caps::default(),
            epsv: true,
            limit: s.limit,
            used: Instant::now(),
            names: HashMap::new(),
            shown: HashMap::new(),
            looked: None,
            links: true,
            marked: false,
            rows: None,
        };
        if let Some(tls) = s.tls.as_ref().filter(|_| s.implicit) {
            c = c.secure(tls).map_err(|e| {
                if e.to_string().contains("invalid peer certificate") {
                    return e;
                }
                e.context(
                    "The server may expect explicit TLS. Change the encryption in the session \
                     settings",
                )
            })?;
        }
        let mut hello = c.reply().with_context(|| {
            if s.implicit || s.port != IMPLICIT_PORT {
                format!("No FTP greeting from {}", s.host)
            } else {
                "Port 990 expects implicit TLS. Choose it in the session settings".into()
            }
        })?;
        if hello.code == 120 {
            hello = c.reply()?;
        }
        hello.expect(2)?;
        if let Some(tls) = s.tls.as_ref().filter(|_| !s.implicit) {
            let r = c.command("AUTH TLS")?;
            ensure!(
                r.code == 234,
                "The server refused TLS ({} {}). Turn off TLS only if you accept an \
                 unencrypted connection",
                r.code,
                r.text()
            );
            // Plain text queued behind the reply must not be read as if it were protected.
            ensure!(
                c.ctrl.buffer().is_empty(),
                "Unexpected data before the TLS handshake"
            );
            c = c.secure(tls)?;
        }
        Ok(c)
    }
    fn secure(self, tls: &Arc<ClientConfig>) -> Result<Self> {
        let Stream::Plain(tcp) = self.ctrl.into_inner() else {
            bail!("TLS is already active")
        };
        Ok(Self {
            ctrl: BufReader::new(wrap(tcp, tls, &self.host)?),
            tls: Some(tls.clone()),
            ..self
        })
    }

    fn login(&mut self, user: &str, password: &str) -> Result<()> {
        safe(user)?;
        ensure!(
            !password.contains(['\r', '\n', '\0']),
            "The password contains a line break"
        );
        let mut r = self.command(&format!("USER {user}"))?;
        if r.code == 331 {
            let line = Zeroizing::new(format!("PASS {password}"));
            r = self.command(&line)?;
        }
        if r.code / 100 != 2 {
            let mut text = format!("{} {}", r.code, r.text());
            if self.tls.is_none() && self.features()?.auth_tls {
                text.push_str(". The server supports TLS; turn it on in the session settings");
            }
            if matches!(r.code, 430 | 530) {
                return Err(Denied(text).into());
            }
            bail!("Login failed: {text}")
        }
        if self.tls.is_some() {
            self.command("PBSZ 0")?.expect(2)?;
            self.command("PROT P")?.expect(2)?;
        }
        self.caps = self.features()?;
        if self.caps.utf8 {
            self.command("OPTS UTF8 ON")?;
        }
        if self.caps.unique {
            // Only names what the server offers. A refusal changes nothing.
            self.command("OPTS MLST type;size;modify;perm;unique;unix.mode;")?;
        }
        self.command("TYPE I")?.expect(2)?;
        let help = self.command("SITE HELP")?;
        self.caps.chmod = help.code / 100 == 2
            && help
                .lines
                .iter()
                .any(|l| l.to_ascii_uppercase().contains("CHMOD"));
        Ok(())
    }

    fn features(&mut self) -> Result<Caps> {
        let r = self.command("FEAT")?;
        let mut caps = Caps::default();
        if r.code != 211 {
            return Ok(caps);
        }
        for line in &r.lines {
            let line = line.trim().to_ascii_uppercase();
            let (name, rest) = line.split_once(' ').unwrap_or((&line, ""));
            match name {
                "MLST" | "MLSD" => {
                    caps.mlsd = true;
                    caps.unique |= rest.contains("UNIQUE");
                }
                "MFMT" => caps.mfmt = true,
                "SIZE" => caps.size = true,
                "UTF8" => caps.utf8 = true,
                "MDTM" => caps.mdtm = true,
                "AUTH" => caps.auth_tls |= rest.contains("TLS"),
                _ => {}
            }
        }
        Ok(caps)
    }

    fn reply(&mut self) -> Result<Reply> {
        let r = read_reply(&mut self.ctrl)?;
        self.used = Instant::now();
        // The server is closing the connection.
        ensure!(r.code != 421, "Server replied 421 {}", r.text());
        Ok(r)
    }

    fn command(&mut self, line: &str) -> Result<Reply> {
        safe(line)?;
        let mut bytes = Zeroizing::new(Vec::with_capacity(line.len() + 2));
        bytes.extend_from_slice(line.as_bytes());
        bytes.extend_from_slice(b"\r\n");
        let out = self.ctrl.get_mut();
        out.write_all(&bytes)
            .and_then(|()| out.flush())
            .context("The connection was lost")?;
        self.reply()
    }

    /// False when the server has closed or abandoned the idle control connection.
    fn alive(&mut self) -> bool {
        if !self.ctrl.buffer().is_empty() {
            return false;
        }
        let tcp = self.ctrl.get_ref().tcp();
        if tcp.set_nonblocking(true).is_err() {
            return false;
        }
        // Nothing may be waiting: a closed socket or a 421 notice both mean reconnect.
        let quiet = matches!(tcp.peek(&mut [0]),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock);
        if tcp.set_nonblocking(false).is_err() || !quiet {
            return false;
        }
        self.used.elapsed() < IDLE || self.command("NOOP").is_ok_and(|r| r.code / 100 == 2)
    }

    /// Always dial the control peer: the address in a PASV reply is ignored,
    /// so a hostile server cannot make us connect to another machine.
    fn passive(&mut self) -> Result<TcpStream> {
        let mut port = None;
        if self.epsv {
            let r = self.command("EPSV")?;
            if r.code == 229 {
                port = Some(epsv_port(&r.text()).context("Invalid EPSV reply")?);
            } else {
                self.epsv = false;
            }
        }
        let port = match port {
            Some(port) => port,
            None => {
                let r = self.command("PASV")?;
                if r.code != 227 {
                    return Err(r.rejected());
                }
                pasv_port(&r.text()).context("Invalid PASV reply")?
            }
        };
        tcp_connect(&SocketAddr::new(self.peer, port), self.limit)
            .context("Cannot open the data connection. Check the firewall")
    }

    /// Open a data connection for `command`. Call `finish` after closing it.
    fn start(&mut self, command: &str) -> Result<Stream> {
        self.start_noting(command, &mut false)
    }
    /// `begun` tells, also after an error, that the server may have acted on the command.
    fn start_noting(&mut self, command: &str, begun: &mut bool) -> Result<Stream> {
        let tcp = self.passive()?;
        *begun = true;
        let r = self.command(command)?;
        if r.code / 100 != 1 {
            *begun = false;
            return Err(r.rejected());
        }
        match &self.tls {
            Some(tls) => wrap(tcp, tls, &self.host),
            None => Ok(Stream::Plain(tcp)),
        }
    }

    fn finish(&mut self) -> Result<()> {
        self.reply()?.expect(2)?;
        Ok(())
    }

    fn size(&mut self, path: &str) -> Result<Option<u64>> {
        let r = self.command(&format!("SIZE {path}"))?;
        Ok((r.code == 213)
            .then(|| r.text().trim().parse().ok())
            .flatten())
    }

    fn lines(&mut self, command: &str) -> Result<Vec<u8>> {
        let mut data = self.start(command)?;
        let mut out = Vec::new();
        let mut buf = [0; 16384];
        loop {
            match data.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => out.extend_from_slice(&buf[..n]),
                // Some servers skip the TLS shutdown; the final 226 confirms the listing.
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
                Err(e) => return Err(e).context("The listing was interrupted"),
            }
            ensure!(out.len() <= MAX_LISTING, "The folder listing is too large");
        }
        drop(data);
        self.finish()?;
        Ok(out)
    }

    /// Change to `path` and list it.
    fn list(&mut self, path: &str) -> Result<Listing> {
        self.command(&format!("CWD {path}"))?.expect(2)?;
        let dir = self.pwd().unwrap_or_else(|_| path.into());
        let mlsd = self.caps.mlsd;
        let bytes = if mlsd {
            self.lines("MLSD")?
        } else {
            self.plain_list()?
        };
        let now = now();
        let (mut entries, mut proof) = (Vec::new(), false);
        for line in String::from_utf8_lossy(&bytes).lines() {
            let entry = if mlsd {
                let parsed = parse_facts(line);
                proof |= parsed.is_some();
                parsed.and_then(|(e, child)| child.then_some(e))
            } else {
                let parsed = parse_list(line, now);
                proof |= parsed.is_some();
                parsed
            };
            if let Some(e) = entry.filter(|e| good_name(&e.name)) {
                ensure!(entries.len() < MAX_ENTRIES, "The folder has too many files");
                self.marked |= mlsd && e.link;
                entries.push(e);
            }
        }
        if !mlsd {
            // LIST does not tell what is behind a link. Each question costs a round trip.
            for e in entries.iter_mut().filter(|e| e.link).take(MAX_LINKS) {
                let r = self.command(&format!("CWD {}", join(&dir, &e.name)))?;
                e.folder = r.code / 100 == 2;
            }
        }
        Ok(Listing {
            dir,
            entries,
            raw: if mlsd { Vec::new() } else { bytes },
            proof,
        })
    }
    /// LIST for the current folder.
    fn plain_list(&mut self) -> Result<Vec<u8>> {
        match self.lines("LIST -a") {
            Err(e) if e.downcast_ref::<Rejected>().is_some() => self.lines("LIST"),
            other => other,
        }
    }
    /// Remember which items of `dir` are links. Returns the links with their whole text,
    /// `name -> target`.
    fn note(&mut self, dir: &str, raw: &[u8]) -> Vec<(String, Entry)> {
        if self.shown.len() > MAX_ENTRIES {
            self.shown.clear()
        }
        self.looked = Some((dir.into(), Instant::now()));
        let now = now();
        let mut links = Vec::new();
        for line in String::from_utf8_lossy(raw).lines() {
            let Some((text, mut entry)) = unix_row(line, now) else {
                // The Windows format does not tell links from folders.
                self.links &= !is_windows(line);
                continue;
            };
            if entry.link {
                entry.name = link_name(&text).into();
                links.push((text, entry));
            } else if entry.folder && good_name(&entry.name) {
                self.shown.insert(join(dir, &entry.name), Shown::Folder);
            }
        }
        links
    }
    /// List a folder for recursive work, with links marked.
    fn walk(&mut self, path: &str) -> Result<Listing> {
        let mut listing = self.list(path)?;
        let raw = if !self.caps.mlsd {
            std::mem::take(&mut listing.raw)
        } else if self.links && !self.marked {
            // Still in this folder. MLSD of some servers shows a link to a folder as a folder.
            match self.plain_list() {
                Ok(raw) => raw,
                Err(e) if e.downcast_ref::<Rejected>().is_some() => {
                    self.links = false;
                    return Ok(listing);
                }
                Err(e) => return Err(e),
            }
        } else {
            return Ok(listing);
        };
        let dir = listing.dir.clone();
        let mut at = HashMap::new();
        for (i, e) in listing.entries.iter().enumerate() {
            at.insert(e.name.clone(), i);
        }
        for (text, link) in self.note(&dir, &raw) {
            // A name can contain an arrow, so prefer one that the other listing has too.
            let known = text
                .match_indices(" -> ")
                .find_map(|(i, _)| at.get(&text[..i]).copied());
            let name = match known {
                Some(i) => {
                    listing.entries[i].link = true;
                    listing.entries[i].name.clone()
                }
                // MLSD leaves out links without a target.
                None if good_name(&link.name) => {
                    let name = link.name.clone();
                    listing.entries.push(link);
                    name
                }
                None => continue,
            };
            self.shown.insert(join(&dir, &name), Shown::Link);
        }
        Ok(listing)
    }
    /// What a recent LIST of the parent folder says about `path`.
    fn look(&mut self, path: &str) -> Result<Option<Shown>> {
        let (parent, _) = parts(path);
        let recent = self
            .looked
            .as_ref()
            .is_some_and(|(dir, at)| dir == parent && at.elapsed() < RECENT);
        if !recent && self.links && !self.marked {
            self.shown.remove(path);
            match self.walk(parent) {
                Err(e) if e.downcast_ref::<Rejected>().is_none() => return Err(e),
                _ => {}
            }
        }
        Ok(self.shown.get(path).copied())
    }
    /// Prove that `path` is a folder and not a link to one, see `Remote::enter`.
    fn enter(&mut self, path: &str) -> Result<Inside> {
        // The walk that found this folder has looked already.
        let shown = match self.shown.get(path) {
            Some(shown) => Some(*shown),
            None => self.look(path)?,
        };
        if shown == Some(Shown::Link) {
            return self.unlink(path);
        }
        // Deletes an empty folder. Windows servers also delete a link this way. Neither touches
        // what is behind it, and the reason for a refusal tells a folder from a link.
        let r = self.command(&format!("RMD {path}"))?;
        if r.code / 100 == 2 {
            return Ok(Inside::Removed);
        }
        let why = r.lines.join(" ").to_ascii_lowercase();
        self.command(&format!("CWD {path}"))?.expect(2)?;
        // Many servers name the place behind the link.
        let elsewhere = self
            .pwd()
            .is_ok_and(|dir| dir.trim_end_matches('/') != path.trim_end_matches('/'));
        // The folder to delete must not be the current one.
        let (parent, _) = parts(path);
        self.command(&format!("CWD {parent}"))?;
        if elsewhere || why.contains("not a directory") {
            return self.unlink(path);
        }
        if why.contains("not empty") {
            return Ok(Inside::Folder);
        }
        // Deletes a link. Servers refuse it for a folder.
        if self.command(&format!("DELE {path}"))?.code / 100 == 2 {
            return Ok(Inside::Removed);
        }
        if shown == Some(Shown::Folder) || self.marked {
            return Ok(Inside::Folder);
        }
        Err(Declined(
            "The server does not tell whether this is a folder or a link to another folder, so \
             Signalmast did not delete what is inside. Open it, check the files and delete them there"
                .into(),
        )
        .into())
    }
    fn unlink(&mut self, path: &str) -> Result<Inside> {
        let refusal = self.command(&format!("DELE {path}"))?;
        // Windows servers delete a link to a folder like a folder.
        if refusal.code / 100 == 2 || self.command(&format!("RMD {path}"))?.code / 100 == 2 {
            return Ok(Inside::Removed);
        }
        Err(Declined(format!(
            "This is a link and the server does not delete it ({} {}). Nothing behind the link \
             was deleted",
            refusal.code,
            refusal.text()
        ))
        .into())
    }

    fn pwd(&mut self) -> Result<String> {
        let r = self.command("PWD")?.expect(2)?;
        let line = r.lines.first().map_or("", String::as_str);
        let quoted = line
            .split_once('"')
            .and_then(|(_, rest)| rest.rsplit_once('"'))
            .context("Invalid PWD reply")?
            .0
            .replace("\"\"", "\"");
        safe(&quoted)?;
        Ok(quoted)
    }

    fn presence(&mut self, path: &str) -> Result<Presence> {
        let trimmed = path.trim_end_matches('/');
        if trimmed.is_empty() {
            return Ok(Presence::Found(Entry {
                name: "/".into(),
                folder: true,
                ..Default::default()
            }));
        }
        let (parent, name) = parts(trimmed);
        let found = |mut entry: Entry| {
            entry.name = name.into();
            Ok(Presence::Found(entry))
        };
        // Servers answer 550 for a missing file and also for one that they may not show.
        let mut denied = false;
        if self.caps.mlsd {
            let r = self.command(&format!("MLST {path}"))?;
            if r.code == 250 {
                let entry = r
                    .lines
                    .iter()
                    .find_map(|l| l.strip_prefix(' '))
                    .and_then(|l| parse_facts(l).map(|(e, _)| e))
                    .context("Invalid MLST reply")?;
                return found(entry);
            }
            denied = r.code == 550;
        }
        if self.caps.size || !self.caps.mlsd {
            if let Some(size) = self.size(path)? {
                return found(Entry {
                    size: Some(size),
                    modified: self.mdtm(path)?,
                    ..Default::default()
                });
            }
            denied |= self.caps.size;
        }
        // Enough when the folder itself is known to be readable. This avoids a listing per file.
        if let Some(names) = self.names.get(parent).filter(|_| denied) {
            if !names.contains(name) {
                return Ok(Presence::Missing);
            }
            let folder = self.command(&format!("CWD {path}"))?.code / 100 == 2;
            return found(Entry {
                folder,
                ..Default::default()
            });
        }
        let listing = match self.list(parent) {
            Err(e) if e.downcast_ref::<Rejected>().is_some() => None,
            other => Some(other?),
        };
        if let Some(listing) = listing {
            if let Some(e) = listing.entries.iter().find(|e| e.name == name) {
                return found(e.clone());
            }
            let similar = |e: &Entry| e.name.to_lowercase() == name.to_lowercase();
            let other_case = !denied && listing.entries.iter().any(similar);
            if !other_case && (listing.proof || self.readable(parent)?) {
                if self.names.len() > 200 {
                    self.names.clear()
                }
                let names = listing.entries.into_iter().map(|e| e.name).collect();
                self.names.insert(parent.into(), names);
                return Ok(Presence::Missing);
            }
        }
        // A folder can be open for uploads only.
        if self.command(&format!("CWD {path}"))?.code / 100 == 2 {
            return found(Entry {
                folder: true,
                ..Default::default()
            });
        }
        Ok(Presence::Unknown)
    }
    /// The server says that this user may list the folder.
    fn readable(&mut self, path: &str) -> Result<bool> {
        if !self.caps.mlsd {
            return Ok(false);
        }
        let r = self.command(&format!("MLST {path}"))?;
        let perm = r.lines.iter().find_map(|l| fact(l.trim_start(), "perm"));
        Ok(r.code == 250 && perm.is_some_and(|p| p.to_ascii_lowercase().contains('l')))
    }
    /// The file at `path`, when a listing shows it and tells whether it is a link.
    fn look_at(&mut self, path: &str) -> Result<Option<Entry>> {
        let (parent, name) = parts(path);
        let recent = |r: &&(String, Instant, _)| r.0 == parent && r.1.elapsed() < RECENT;
        if let Some((_, _, rows)) = self.rows.as_ref().filter(recent) {
            if let Some(e) = rows.get(name) {
                return Ok(Some(e.clone()));
            }
        }
        self.rows = None;
        let refused = |e: &anyhow::Error| e.downcast_ref::<Rejected>().is_some();
        let listing = match self.list(parent) {
            Err(e) if refused(&e) => return Ok(None),
            other => other?,
        };
        let mut rows = HashMap::new();
        if self.marked {
            rows.extend(listing.entries.into_iter().map(|e| (e.name.clone(), e)))
        } else {
            let raw = if self.caps.mlsd {
                match self.plain_list() {
                    Err(e) if refused(&e) => return Ok(None),
                    other => other?,
                }
            } else {
                listing.raw
            };
            let now = now();
            for line in String::from_utf8_lossy(&raw).lines() {
                if let Some(e) = parse_list(line, now) {
                    rows.insert(e.name.clone(), e);
                }
            }
        }
        let found = rows.get(name).cloned();
        self.rows = Some((parent.into(), Instant::now(), rows));
        Ok(found)
    }
    fn mdtm(&mut self, path: &str) -> Result<Option<i64>> {
        if !self.caps.mdtm {
            return Ok(None);
        }
        let r = self.command(&format!("MDTM {path}"))?;
        Ok((r.code == 213)
            .then(|| timestamp(r.text().trim()))
            .flatten())
    }
    /// Keep the list of names right after a change by this program.
    fn renamed(&mut self, from: Option<&str>, to: Option<&str>) {
        for (path, new) in [(from, false), (to, true)] {
            let Some(path) = path else { continue };
            let (parent, name) = parts(path);
            if let Some(names) = self.names.get_mut(parent) {
                if new {
                    names.insert(name.into());
                } else {
                    names.remove(name);
                }
            }
            self.names.remove(path);
            self.shown.remove(path);
            if let Some((_, _, rows)) = self.rows.as_mut().filter(|r| r.0 == parent) {
                rows.remove(name);
            }
        }
    }

    fn download(&mut self, path: &str, to: &mut dyn Write, progress: &Progress) -> Result<u64> {
        let mut data = self.start(&format!("RETR {path}"))?;
        let mut buf = vec![0; 64 * 1024];
        let mut total = 0u64;
        let mut unclean = false;
        loop {
            ensure!(!progress.cancel.load(Ordering::Relaxed), "Canceled");
            match data.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    to.write_all(&buf[..n])
                        .context("Cannot write the local file")?;
                    total += n as u64;
                    progress.add(n)?;
                }
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                    unclean = true;
                    break;
                }
                Err(e) => return Err(e).context("The download was interrupted"),
            }
        }
        drop(data);
        self.finish()?;
        // Without a TLS shutdown the data could have been cut by someone in between.
        if unclean {
            ensure!(
                self.size(path)? == Some(total),
                "The download may be incomplete. Try again"
            );
        }
        to.flush().context("Cannot write the local file")?;
        Ok(total)
    }

    fn upload(
        &mut self,
        path: &str,
        from: &mut dyn Read,
        size: u64,
        progress: &Progress,
        started: &mut bool,
    ) -> Result<u64> {
        let mut data = self.start_noting(&format!("STOR {path}"), started)?;
        self.renamed(None, Some(path));
        let mut buf = vec![0; 64 * 1024];
        let mut total = 0u64;
        while total < size {
            ensure!(!progress.cancel.load(Ordering::Relaxed), "Canceled");
            let want = (size - total).min(buf.len() as u64) as usize;
            let n = from
                .read(&mut buf[..want])
                .context("Cannot read the local file")?;
            ensure!(n > 0, "The local file became shorter during the upload");
            data.write_all(&buf[..n])
                .context("The upload was interrupted")?;
            total += n as u64;
            progress.add(n)?;
        }
        if let Stream::Tls(s) = &mut data {
            s.conn.send_close_notify();
        }
        data.flush().context("The upload was interrupted")?;
        // Closing with unread input (TLS tickets) would reset the connection and lose data.
        let _ = data.tcp().shutdown(Shutdown::Write);
        let mut sink = [0; 4096];
        let mut tcp = data.tcp();
        for _ in 0..64 {
            if !matches!(tcp.read(&mut sink), Ok(n) if n > 0) {
                break;
            }
        }
        drop(data);
        self.finish()?;
        Ok(total)
    }
}

fn epsv_port(text: &str) -> Option<u16> {
    let inner = text.split_once('(')?.1.split_once(')')?.0;
    let delimiter = inner.chars().next()?;
    let parts: Vec<_> = inner.split(delimiter).collect();
    match parts.as_slice() {
        ["", _, _, port, ""] => port.parse().ok().filter(|&p| p > 0),
        _ => None,
    }
}

fn pasv_port(text: &str) -> Option<u16> {
    let numbers: Vec<u8> = text
        .split(|c: char| !c.is_ascii_digit() && c != ',')
        .find(|s| s.matches(',').count() == 5)?
        .split(',')
        .map(|n| n.parse().ok())
        .collect::<Option<_>>()?;
    let port = u16::from(numbers[4]) << 8 | u16::from(numbers[5]);
    (port > 0).then_some(port)
}

/// Reject anything that could end the command line and start another one.
fn safe(text: &str) -> Result<()> {
    ensure!(
        !text.contains(['\r', '\n', '\0']),
        "Names and paths cannot contain line breaks"
    );
    Ok(())
}

fn join(dir: &str, name: &str) -> String {
    format!("{}/{name}", dir.trim_end_matches('/'))
}
/// The parent folder and the name.
fn parts(path: &str) -> (&str, &str) {
    let path = path.trim_end_matches('/');
    match path.rsplit_once('/') {
        Some(("", name)) => ("/", name),
        Some(p) => p,
        None => (".", path),
    }
}
fn good_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\r', '\n', '\0'])
}

/// Whether an encrypted connection to this server was made before.
fn was_encrypted(known: &std::path::Path, key: &str) -> Result<bool> {
    let open = trust::Identity::Open { why: String::new() };
    match trust::check(known, key, &open) {
        Ok(()) => Ok(false),
        Err(e) => Ok(e.downcast::<trust::Question>()?.changed),
    }
}
/// Ask before a password from the vault goes to `host` in plain text.
fn may_send(
    known: &std::path::Path,
    host: &str,
    port: u16,
    tls: bool,
    ask: &dyn Ask,
) -> Result<()> {
    let key = format!("ftp {host}:{port}");
    let local = host.eq_ignore_ascii_case("localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    // Nobody else reads what stays on this computer. Encryption that is gone is still a sign
    // that another program took the port.
    if local && !tls && !was_encrypted(known, &key)? {
        return Ok(());
    }
    protected(known, &key, tls, ask)
}

struct Ftp {
    settings: Settings,
    conn: Option<Conn>,
    home: String,
    chmod: bool,
    /// The server refused to replace a file through a temporary one.
    direct: bool,
}

impl Ftp {
    fn connect(
        p: &Profile,
        login: Login,
        tls: Option<Arc<ClientConfig>>,
        ask: &dyn Ask,
    ) -> Result<Self> {
        let host = crate::net::bare_host(&p.host);
        ensure!(!host.is_empty(), "Enter the FTP host name");
        let anonymous = p.user.is_empty() || p.user.eq_ignore_ascii_case("anonymous");
        // A login that worked before in this tab.
        let (typed, mut password) = login.get();
        let mut settings = Settings {
            host: host.into(),
            port: p.effective_port(),
            user: if !typed.is_empty() {
                typed
            } else if anonymous {
                "anonymous".into()
            } else {
                p.user.clone()
            },
            login,
            tls,
            implicit: p.ftp_implicit,
            limit: match p.connect_timeout {
                0 => CONNECT,
                n => Duration::from_secs(n.into()),
            },
            ipv4_only: p.ipv4_only,
        };
        if settings.login.from_vault() && !password.is_empty() {
            let known = crate::store::file("known_servers.json");
            let tls = settings.tls.is_some();
            may_send(&known, &settings.host, settings.port, tls, ask)?
        }
        let mut attempt = 0;
        let conn = loop {
            attempt += 1;
            if attempt > 1 || password.is_empty() {
                if anonymous && attempt == 1 {
                    password = Zeroizing::new("anonymous@".into());
                } else {
                    // Anonymous access was refused and no user name was configured.
                    if p.user.is_empty() && settings.user == "anonymous" {
                        let q = format!("User name for {}", settings.host);
                        settings.user = ask.ask(&q, false)?.trim().to_string();
                    }
                    let q = format!("Password for {} on {}", settings.user, settings.host);
                    password = ask.ask(&q, true)?;
                }
            }
            let mut conn = Conn::open(&settings)?;
            match conn.login(&settings.user, &password) {
                Ok(()) => {
                    settings.login.offer(&settings.user, &password);
                    settings.login.prove();
                    break conn;
                }
                // An anonymous refusal does not count against the three password tries.
                Err(e)
                    if e.downcast_ref::<Denied>().is_some()
                        && attempt < if anonymous { 4 } else { 3 } => {}
                Err(e) => return Err(e),
            }
        };
        let mut ftp = Self {
            settings,
            chmod: conn.caps.chmod,
            conn: Some(conn),
            home: String::new(),
            direct: false,
        };
        ftp.home = ftp.run(Conn::pwd).unwrap_or_else(|_| "/".into());
        Ok(ftp)
    }

    /// Run one operation, reconnecting first if the server dropped the idle connection.
    /// Any failure other than a plain refusal discards the connection.
    fn run<T>(&mut self, op: impl FnOnce(&mut Conn) -> Result<T>) -> Result<T> {
        let conn = match self.conn.take().and_then(|mut c| c.alive().then_some(c)) {
            Some(c) => c,
            None => {
                if self.settings.login.gone() {
                    // This kind ends the connection, and the browser then offers Reconnect.
                    let text = "The idle connection was closed and the vault is locked. Reconnect";
                    return Err(io::Error::new(io::ErrorKind::NotConnected, text).into());
                }
                let mut c = Conn::open(&self.settings)?;
                c.login(&self.settings.user, &self.settings.login.get().1)?;
                c
            }
        };
        let conn = self.conn.insert(conn);
        let result = op(conn);
        let usable = |e: &anyhow::Error| {
            e.downcast_ref::<Rejected>().is_some() || e.downcast_ref::<Declined>().is_some()
        };
        if matches!(&result, Err(e) if !usable(e)) {
            self.conn = None;
        }
        result
    }

    fn absolute(&self, path: &str) -> Result<String> {
        safe(path)?;
        Ok(match path {
            "" | "." => self.home.clone(),
            p if p.starts_with('/') => p.into(),
            p => format!("{}/{p}", self.home.trim_end_matches('/')),
        })
    }

    fn simple(&mut self, command: String) -> Result<()> {
        self.run(|c| c.command(&command)?.expect(2).map(drop))
    }

    /// Upload to a temporary file and let it replace `path`. None means that the server does not
    /// take such a file, and that nothing was read from `from`.
    fn replace(
        &mut self,
        path: &str,
        mode: Option<u32>,
        from: &mut dyn Read,
        size: u64,
        progress: &Progress,
    ) -> Result<Option<u64>> {
        let special = mode.filter(|m| m & 0o7777 != 0o644);
        if special.is_some() && !self.chmod {
            // The new file would get other permissions: a private file would become public, and
            // a program would no longer start.
            return Ok(None);
        }
        let temp = stage::temporary(path)?;
        let (mut begun, mut reading) = (false, false);
        let result = (|| {
            if let Some(mode) = special {
                // Set this before the contents arrive.
                let none = Progress::default();
                self.run(|c| c.upload(&temp, &mut io::empty(), 0, &none, &mut begun))?;
                self.chmod(&temp, mode)?;
            }
            let n = self.run(|c| c.upload(&temp, from, size, progress, &mut reading))?;
            if let Some(mode) = mode.filter(|_| self.chmod) {
                match self.chmod(&temp, mode) {
                    Err(e) if e.downcast_ref::<Rejected>().is_none() => return Err(e),
                    _ => {}
                }
            }
            let stored = match self.run(|c| c.presence(&temp))? {
                Presence::Found(e) => e.size,
                _ => None,
            };
            if let Some(stored) = stored.filter(|s| *s != size) {
                bail!("The server has {stored} of {size} bytes. The old file is unchanged")
            }
            // The last moment to cancel.
            progress.add(0)?;
            Ok((n, stored.is_some()))
        })();
        let (n, verified) = match result {
            Ok(done) => done,
            Err(e) => {
                let refused = !reading && e.downcast_ref::<Rejected>().is_some();
                let e = if begun || reading {
                    stage::discard(self, &temp, e)
                } else {
                    e
                };
                return if refused { Ok(None) } else { Err(e) };
            }
        };
        if let Err(e) = stage::settle(self, &temp, path, verified) {
            self.direct |= e.downcast_ref::<stage::Refused>().is_some();
            return Err(e);
        }
        Ok(Some(n))
    }
}

impl stage::Stage for Ftp {
    fn move_to(&mut self, from: &str, to: &str) -> Result<Move> {
        self.run(|c| {
            let r = c.command(&format!("RNFR {from}"))?;
            if r.code / 100 != 3 {
                return Ok(Move::NoSource(r.rejected()));
            }
            let r = c.command(&format!("RNTO {to}"))?;
            if r.code / 100 != 2 {
                return Ok(Move::NoTarget(r.rejected()));
            }
            // What the listing said about a replaced file still holds.
            c.renamed(Some(from), None);
            let (parent, name) = parts(to);
            if let Some(names) = c.names.get_mut(parent) {
                names.insert(name.into());
            }
            Ok(Move::Done)
        })
    }
    fn delete(&mut self, path: &str) -> Result<bool> {
        self.run(|c| {
            let gone = c.command(&format!("DELE {path}"))?.code / 100 == 2;
            if gone {
                c.renamed(Some(path), None);
            }
            Ok(gone)
        })
    }
}

impl Remote for Ftp {
    fn features(&self) -> Features {
        Features {
            mkdir: true,
            rename: true,
            remove: true,
            chmod: self.chmod,
        }
    }
    fn list(&mut self, path: &str) -> Result<(String, Vec<Entry>)> {
        let path = self.absolute(path)?;
        self.run(|c| c.list(&path)).map(|l| (l.dir, l.entries))
    }
    fn walk(&mut self, path: &str) -> Result<(String, Vec<Entry>)> {
        let path = self.absolute(path)?;
        self.run(|c| c.walk(&path)).map(|l| (l.dir, l.entries))
    }
    fn stat(&mut self, path: &str) -> Result<Entry> {
        match self.presence(path)? {
            Presence::Found(e) => Ok(e),
            Presence::Missing => bail!("Not found: {path}"),
            Presence::Unknown => {
                bail!(
                    "Signalmast cannot see whether {path} exists, because the server does not tell"
                )
            }
        }
    }
    fn presence(&mut self, path: &str) -> Result<Presence> {
        let path = self.absolute(path)?;
        self.run(|c| c.presence(&path))
    }
    fn is_link(&mut self, path: &str) -> Result<bool> {
        let path = self.absolute(path)?;
        self.run(|c| Ok(c.look(&path)? == Some(Shown::Link)))
    }
    fn enter(&mut self, path: &str) -> Result<Inside> {
        let path = self.absolute(path)?;
        self.run(|c| c.enter(&path))
    }
    fn modified(&mut self, path: &str) -> Option<i64> {
        let path = self.absolute(path).ok()?;
        // LIST has no seconds and does not name its time zone. MLSD is exact.
        self.run(|c| if c.caps.mlsd { Ok(None) } else { c.mdtm(&path) })
            .ok()
            .flatten()
    }
    fn set_modified(&mut self, path: &str, time: i64) -> Result<()> {
        let path = self.absolute(path)?;
        let (y, mo, d, h, mi, s) = civil_time(time);
        let date = format!("{y:04}{mo:02}{d:02}{h:02}{mi:02}{s:02}");
        self.run(|c| {
            if !c.caps.mfmt {
                return Ok(());
            }
            c.command(&format!("MFMT {date} {path}"))?.expect(2)?;
            Ok(())
        })
    }
    fn download(&mut self, path: &str, to: &mut dyn Write, progress: &Progress) -> Result<u64> {
        let path = self.absolute(path)?;
        self.run(|c| c.download(&path, to, progress))
    }
    fn upload(
        &mut self,
        path: &str,
        from: &mut dyn Read,
        size: u64,
        overwrite: bool,
        progress: &Progress,
    ) -> Result<u64> {
        let path = self.absolute(path)?;
        // FTP has no atomic "create only": another client can still create the file
        // between this check and STOR.
        if !overwrite {
            match self.run(|c| c.presence(&path))? {
                Presence::Found(_) => bail!("The file already exists"),
                Presence::Missing => {}
                Presence::Unknown => bail!(
                    "Signalmast cannot see whether this file already exists on the server, so it \
                     was not uploaded"
                ),
            }
        }
        if overwrite && !self.direct {
            // A link must stay, so the upload goes through it. A file that no listing shows can
            // be one.
            if let Some(old) = self.run(|c| c.look_at(&path))?.filter(|e| !e.link) {
                ensure!(!old.folder, "A folder with this name exists");
                if let Some(n) = self.replace(&path, old.mode, from, size, progress)? {
                    return Ok(n);
                }
            }
        }
        let mut started = false;
        let result = self.run(|c| c.upload(&path, from, size, progress, &mut started));
        result.map_err(|e| match (started, overwrite) {
            (false, _) => e,
            (true, true) => stage::damaged(&path, e),
            // Remove the partial file that this upload created.
            (true, false) => stage::discard(self, &path, e),
        })
    }
    fn mkdir(&mut self, path: &str) -> Result<()> {
        let path = self.absolute(path)?;
        self.simple(format!("MKD {path}"))?;
        if let Some(c) = &mut self.conn {
            c.renamed(None, Some(&path));
            // Nothing can be hidden in a new folder.
            c.names.insert(path, HashSet::new());
        }
        Ok(())
    }
    fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        let (from, to) = (self.absolute(from)?, self.absolute(to)?);
        self.run(|c| {
            // Most servers replace the target silently, so check first.
            match c.presence(&to)? {
                Presence::Found(_) => {
                    return Err(Declined("The target name already exists".into()).into())
                }
                Presence::Missing => {}
                Presence::Unknown => {
                    let text = "Signalmast cannot see whether the target name is free";
                    return Err(Declined(text.into()).into());
                }
            }
            c.command(&format!("RNFR {from}"))?.expect(3)?;
            c.command(&format!("RNTO {to}"))?.expect(2)?;
            c.renamed(Some(&from), Some(&to));
            Ok(())
        })
    }
    fn remove(&mut self, path: &str, folder: bool) -> Result<()> {
        let path = self.absolute(path)?;
        self.run(|c| {
            if !folder && c.shown.get(&path) == Some(&Shown::Link) {
                c.unlink(&path)?;
            } else {
                let verb = if folder { "RMD" } else { "DELE" };
                c.command(&format!("{verb} {path}"))?.expect(2)?;
            }
            c.renamed(Some(&path), None);
            Ok(())
        })
    }
    fn chmod(&mut self, path: &str, mode: u32) -> Result<()> {
        ensure!(self.chmod, "This server cannot change permissions");
        let path = self.absolute(path)?;
        self.simple(format!("SITE CHMOD {:o} {path}", mode & 0o7777))
    }
}

#[cfg(test)]
mod tests;
