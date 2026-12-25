//! FTP file server (RFC 959, 2389, 2428, 3659). Data connections go only to and from the
//! address of the client. Files are always sent as they are, also in ASCII mode, because a
//! changed line end would damage firmware.
use super::{
    folder::{Folder, Item, Problem},
    net::{self, Running, Shared, LONGEST, MONTHS, STALL},
    Login,
};
use std::{
    io::{self, Read, Seek, SeekFrom, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    sync::{atomic::Ordering::Relaxed, Arc},
    time::{Duration, Instant},
};

const CLIENTS: usize = 16;
const MAX_LINE: usize = 4096;
const LOGIN_TIME: Duration = Duration::from_secs(60);
const IDLE: Duration = Duration::from_secs(300);
const DATA_WAIT: Duration = Duration::from_secs(15);
const TRIES: u32 = 3;

pub struct Options {
    pub login: Login,
    pub anonymous: bool,
}

enum Data {
    None,
    Passive(TcpListener),
    Active(SocketAddr),
}

struct Session<'a> {
    stream: TcpStream,
    peer: IpAddr,
    local: IpAddr,
    shared: &'a Arc<Shared>,
    folder: &'a Folder,
    options: &'a Options,
    pending: Vec<u8>,
    user: Option<String>,
    inside: bool,
    failures: u32,
    here: Vec<String>,
    data: Data,
    /// EPSV ALL: the client promised to use nothing else.
    only_extended: bool,
    restart: u64,
}

fn unmapped(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        v4 => v4,
    }
}

/// "h1,h2,h3,h4,p1,p2"
fn port_argument(text: &str) -> Option<SocketAddr> {
    let n: Vec<u8> = text
        .split(',')
        .map(|s| s.trim().parse().ok())
        .collect::<Option<_>>()?;
    let [a, b, c, d, high, low] = n[..] else {
        return None;
    };
    Some((Ipv4Addr::new(a, b, c, d), u16::from_be_bytes([high, low])).into())
}
/// "|1|132.235.1.2|6275|"
fn extended_argument(text: &str) -> Option<SocketAddr> {
    let mark = text.chars().next().filter(|c| c.is_ascii_graphic())?;
    let fields: Vec<_> = text.split(mark).collect();
    let ["", family, ip, port, ""] = fields[..] else {
        return None;
    };
    let ip: IpAddr = ip.parse().ok()?;
    let right = matches!((family, ip), ("1", IpAddr::V4(_)) | ("2", IpAddr::V6(_)));
    right.then_some((ip, port.parse().ok()?).into())
}

fn stamp(item: &Item) -> String {
    let (y, mo, d, h, mi, s) = net::utc(item.modified);
    format!("{y:04}{mo:02}{d:02}{h:02}{mi:02}{s:02}")
}

impl Session<'_> {
    fn say(&mut self, text: &str) -> io::Result<()> {
        self.stream.write_all(format!("{text}\r\n").as_bytes())
    }
    fn problem(&mut self, p: &Problem) -> io::Result<()> {
        let code = match p {
            Problem::TooLarge => 552,
            Problem::Failed(_) => 451,
            _ => 550,
        };
        self.say(&format!("{code} {p}"))
    }

    /// None when the client is gone.
    fn line(&mut self) -> io::Result<Option<String>> {
        let start = Instant::now();
        let most = if self.inside { IDLE } else { LOGIN_TIME };
        loop {
            if let Some(end) = self.pending.iter().position(|&b| b == b'\n') {
                let mut line: Vec<u8> = self.pending.drain(..=end).collect();
                while line.last().is_some_and(|b| b"\r\n".contains(b)) {
                    line.pop();
                }
                // Telnet signals come before ABOR. Byte 255 is never part of UTF-8.
                while let Some(i) = line.iter().position(|&b| b == 255) {
                    line.drain(i..(i + 2).min(line.len()));
                }
                return match String::from_utf8(line) {
                    Ok(line) => Ok(Some(line)),
                    Err(_) => Ok(Some("X-NOT-UTF8".into())),
                };
            }
            let left = most.checked_sub(start.elapsed()).unwrap_or_default();
            if self.pending.len() > MAX_LINE || left.is_zero() {
                let _ = self.say("421 Closing the connection");
                return Ok(None);
            }
            let mut chunk = [0; 1024];
            match net::receive(&mut self.stream, &mut chunk, left, self.shared) {
                Ok(0) => return Ok(None),
                Ok(n) => self.pending.extend(&chunk[..n]),
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) => {}
                Err(e) => return Err(e),
            }
        }
    }

    /// Relative names start in the current folder. ".." never leaves the shared folder.
    fn path(&self, text: &str) -> Vec<String> {
        let mut parts = if text.starts_with('/') {
            Vec::new()
        } else {
            self.here.clone()
        };
        for part in text.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                name => parts.push(name.into()),
            }
        }
        parts
    }

    fn connect(&mut self) -> io::Result<TcpStream> {
        let stream = match std::mem::replace(&mut self.data, Data::None) {
            Data::None => return Err(io::ErrorKind::NotConnected.into()),
            Data::Passive(listener) => {
                net::accept_from(&listener, self.peer, DATA_WAIT, self.shared)?
            }
            Data::Active(address) => TcpStream::connect_timeout(&address, Duration::from_secs(10))?,
        };
        net::widen(&stream);
        stream.set_write_timeout(Some(STALL))?;
        Ok(stream)
    }

    /// Announce, connect and run a transfer, then report the result.
    fn transfer(
        &mut self,
        what: &str,
        work: impl FnOnce(&Shared, &mut TcpStream) -> Result<u64, Problem>,
    ) -> io::Result<()> {
        if matches!(self.data, Data::None) {
            return self.say("425 Use PASV, EPSV, PORT or EPRT first");
        }
        self.say("150 Opening the data connection")?;
        let mut stream = match self.connect() {
            Ok(s) => s,
            Err(_) => {
                self.shared.log(format!(
                    "{}  {what}  no data connection. A firewall can cause this",
                    self.peer
                ));
                return self.say("425 No data connection");
            }
        };
        let tracked = self.shared.track(&stream)?;
        let result = work(self.shared, &mut stream);
        drop((stream, tracked));
        match result {
            Ok(n) => {
                self.shared.log(format!("{}  {what}  {n} bytes", self.peer));
                self.say("226 Done")
            }
            Err(p) => {
                self.shared
                    .log(format!("{}  {what}  failed: {p}", self.peer));
                match p {
                    Problem::Failed(_) => self.say("426 The transfer stopped before the end"),
                    p => self.problem(&p),
                }
            }
        }
    }

    fn send_text(&mut self, what: &str, text: String) -> io::Result<()> {
        self.transfer(what, |shared, stream| {
            net::send(stream, text.as_bytes(), shared)?;
            shared.sent.fetch_add(text.len() as u64, Relaxed);
            Ok(text.len() as u64)
        })
    }

    fn list(&mut self, command: &str, argument: &str) -> io::Result<()> {
        // Clients pass options meant for the ls program.
        let argument = if command == "MLSD" {
            argument
        } else {
            let mut rest = argument.trim_start();
            while rest.starts_with('-') {
                rest = rest.split_once(' ').map_or("", |(_, r)| r).trim_start();
            }
            rest
        };
        let parts = self.path(argument);
        let items = match self.folder.info(&parts) {
            Ok(i) if i.folder => self.folder.list(&parts),
            Ok(i) if command != "MLSD" => Ok(vec![i]),
            Ok(_) => return self.say("501 Not a folder"),
            Err(p) => Err(p),
        };
        let items = match items {
            Ok(items) => items,
            Err(p) => return self.problem(&p),
        };
        let mut text = String::new();
        for i in &items {
            text += &match command {
                "NLST" => i.name.clone(),
                "MLSD" => self.facts(i),
                _ => {
                    let (y, mo, d, h, mi, _) = net::utc(i.modified);
                    let recent = i
                        .modified
                        .elapsed()
                        .is_ok_and(|age| age < Duration::from_secs(180 * 86400));
                    let when = if recent {
                        format!("{h:02}:{mi:02}")
                    } else {
                        format!(" {y}")
                    };
                    format!(
                        "{} 1 ftp ftp {:>12} {} {d:02} {when} {}",
                        if i.folder { "drwxr-xr-x" } else { "-rw-r--r--" },
                        i.size,
                        MONTHS[mo.clamp(1, 12) as usize - 1],
                        i.name
                    )
                }
            };
            text += "\r\n";
        }
        self.send_text(&format!("{command} /{}", parts.join("/")), text)
    }

    fn facts(&self, i: &Item) -> String {
        let uploads = self.folder.rules.uploads;
        let (kind, perm) = match (i.folder, uploads) {
            (true, false) => ("dir", "el"),
            (true, true) => ("dir", "elcm"),
            (false, true) if self.folder.rules.replace => ("file", "rw"),
            (false, _) => ("file", "r"),
        };
        let size = if i.folder {
            String::new()
        } else {
            format!("size={};", i.size)
        };
        format!(
            "type={kind};{size}modify={};perm={perm}; {}",
            stamp(i),
            i.name
        )
    }

    fn retrieve(&mut self, argument: &str, restart: u64) -> io::Result<()> {
        let parts = self.path(argument);
        let (mut file, item) = match self.folder.open(&parts) {
            Ok(found) => found,
            Err(p) => {
                self.shared
                    .log(format!("{}  RETR /{}  {p}", self.peer, parts.join("/")));
                return self.problem(&p);
            }
        };
        if restart > item.size {
            return self.say("554 The restart position is outside the file");
        }
        file.seek(SeekFrom::Start(restart))?;
        self.transfer(&format!("RETR /{}", parts.join("/")), |shared, stream| {
            copy(
                shared,
                |b| file.read(b),
                |b| {
                    net::send(stream, b, shared)?;
                    shared.sent.fetch_add(b.len() as u64, Relaxed);
                    Ok(())
                },
            )
        })
    }

    fn store(&mut self, argument: &str, restart: u64) -> io::Result<()> {
        if restart != 0 {
            return self.say("554 Uploads start at the beginning");
        }
        let parts = self.path(argument);
        let mut upload = match self.folder.create(&parts) {
            Ok(u) => u,
            Err(p) => {
                self.shared
                    .log(format!("{}  STOR /{}  {p}", self.peer, parts.join("/")));
                return self.problem(&p);
            }
        };
        self.transfer(&format!("STOR /{}", parts.join("/")), |shared, stream| {
            copy(
                shared,
                |b| net::receive(stream, b, STALL, shared),
                |b| {
                    upload.write(b)?;
                    shared.received.fetch_add(b.len() as u64, Relaxed);
                    Ok(())
                },
            )?;
            upload.finish()
        })
    }

    /// A data connection to any other address or to a system port could attack a third party.
    fn active(&mut self, address: Option<SocketAddr>) -> io::Result<()> {
        self.data = Data::None;
        match address {
            _ if self.only_extended => self.say("501 Only EPSV after EPSV ALL"),
            Some(a) if a.ip() == self.peer && a.port() >= 1024 => {
                self.data = Data::Active(a);
                self.say("200 OK")
            }
            Some(_) => self.say("504 Data connections go only to your own address"),
            None => self.say("501 Bad address"),
        }
    }

    fn passive(&mut self) -> io::Result<Option<u16>> {
        self.data = Data::None;
        match TcpListener::bind((self.local, 0)) {
            Ok(listener) => {
                let port = listener.local_addr()?.port();
                self.data = Data::Passive(listener);
                Ok(Some(port))
            }
            Err(_) => {
                self.say("425 No data port is available")?;
                Ok(None)
            }
        }
    }

    fn password(&mut self, password: &str) -> io::Result<bool> {
        let Some(user) = self.user.take() else {
            self.say("503 Send USER first")?;
            return Ok(true);
        };
        let guest = user.eq_ignore_ascii_case("anonymous") || user.eq_ignore_ascii_case("ftp");
        if self.options.login.matches(&user, password) || guest && self.options.anonymous {
            self.inside = true;
            let who = if guest {
                "anonymous"
            } else {
                "the Signalmast user"
            };
            self.shared
                .log(format!("{}  signed in as {who}", self.peer));
            self.say("230 Welcome")?;
            return Ok(true);
        }
        self.failures += 1;
        self.shared
            .log(format!("{}  wrong user or password", self.peer));
        std::thread::sleep(Duration::from_secs(1));
        self.say("530 Wrong user or password")?;
        Ok(self.failures < TRIES)
    }

    /// Returns false to end the session.
    fn command(&mut self, line: &str) -> io::Result<bool> {
        let (name, argument) = line.split_once(' ').unwrap_or((line, ""));
        let name = name.to_ascii_uppercase();
        // Clients open the data connection between REST and the transfer.
        let restart = match name.as_str() {
            "PASV" | "EPSV" | "PORT" | "EPRT" | "TYPE" | "NOOP" => self.restart,
            _ => std::mem::take(&mut self.restart),
        };
        let open = [
            "USER", "PASS", "QUIT", "FEAT", "SYST", "NOOP", "OPTS", "AUTH", "HELP",
        ];
        if !self.inside && !open.contains(&name.as_str()) {
            self.say("530 Sign in first")?;
            return Ok(true);
        }
        match name.as_str() {
            "USER" => {
                self.inside = false;
                self.here.clear();
                self.data = Data::None;
                self.user = Some(argument.into());
                self.say("331 Send the password")?
            }
            "PASS" => return self.password(argument),
            "QUIT" => {
                self.say("221 Goodbye")?;
                return Ok(false);
            }
            "SYST" => self.say("215 UNIX Type: L8")?,
            "FEAT" => self.say(
                "211-Features\r\n UTF8\r\n SIZE\r\n MDTM\r\n REST STREAM\r\n EPSV\r\n EPRT\r\n PASV\r\n TVFS\r\n MLST type*;size*;modify*;perm*;\r\n211 End",
            )?,
            "OPTS" if argument.to_ascii_uppercase().starts_with("UTF8") => self.say("200 UTF-8 is always on")?,
            "OPTS" if argument.to_ascii_uppercase().starts_with("MLST") => {
                self.say("200 MLST OPTS type;size;modify;perm;")?
            }
            "NOOP" | "ALLO" => self.say("200 OK")?,
            "HELP" => self.say("214 See the FTP standard, RFC 959")?,
            "PWD" | "XPWD" => {
                let here = self.here.join("/");
                self.say(&format!("257 \"/{here}\" is the current folder"))?
            }
            "CWD" | "XCWD" | "CDUP" | "XCUP" => {
                let up = name.ends_with("UP");
                let parts = self.path(if up { ".." } else { argument });
                match self.folder.info(&parts) {
                    Ok(i) if i.folder => {
                        self.here = parts;
                        self.say("250 OK")?
                    }
                    Ok(_) => self.say("550 Not a folder")?,
                    Err(p) => self.problem(&p)?,
                }
            }
            "TYPE" => match argument.to_ascii_uppercase().as_str() {
                "I" | "L 8" | "A" | "A N" => self.say("200 OK, files are sent unchanged")?,
                _ => self.say("504 Use TYPE I")?,
            },
            "MODE" if argument.eq_ignore_ascii_case("S") => self.say("200 OK")?,
            "STRU" if argument.eq_ignore_ascii_case("F") => self.say("200 OK")?,
            "MODE" | "STRU" => self.say("504 Not supported")?,
            "PASV" if self.only_extended => self.say("501 Only EPSV after EPSV ALL")?,
            "PASV" => match self.local {
                IpAddr::V6(_) => self.say("425 Use EPSV")?,
                IpAddr::V4(ip) => {
                    if let Some(port) = self.passive()? {
                        let [a, b, c, d] = ip.octets();
                        let [high, low] = port.to_be_bytes();
                        self.say(&format!("227 Entering Passive Mode ({a},{b},{c},{d},{high},{low})"))?
                    }
                }
            },
            "EPSV" => {
                let own = if self.local.is_ipv4() { "1" } else { "2" };
                if argument.eq_ignore_ascii_case("ALL") {
                    self.only_extended = true;
                    self.say("200 OK")?
                } else if !argument.is_empty() && argument != own {
                    self.say(&format!("522 Use protocol ({own})"))?
                } else if let Some(port) = self.passive()? {
                    self.say(&format!("229 Entering Extended Passive Mode (|||{port}|)"))?
                }
            }
            "PORT" => self.active(port_argument(argument))?,
            "EPRT" => self.active(extended_argument(argument))?,
            "LIST" | "NLST" | "MLSD" => self.list(&name, argument)?,
            "MLST" => {
                let parts = self.path(argument);
                match self.folder.info(&parts) {
                    Ok(mut i) => {
                        i.name = format!("/{}", parts.join("/"));
                        let facts = self.facts(&i);
                        self.say(&format!("250-Listing\r\n {facts}\r\n250 End"))?
                    }
                    Err(p) => self.problem(&p)?,
                }
            }
            "SIZE" | "MDTM" => match self.folder.info(&self.path(argument)) {
                Ok(i) if i.folder => self.say("550 Not a file")?,
                Ok(i) if name == "SIZE" => self.say(&format!("213 {}", i.size))?,
                Ok(i) => self.say(&format!("213 {}", stamp(&i)))?,
                Err(p) => self.problem(&p)?,
            },
            "REST" => match argument.trim().parse() {
                Ok(n) => {
                    self.restart = n;
                    self.say(&format!("350 Restarting at {n}"))?
                }
                Err(_) => self.say("501 Bad position")?,
            },
            "RETR" => self.retrieve(argument, restart)?,
            "STOR" => self.store(argument, restart)?,
            "MKD" | "XMKD" => {
                let parts = self.path(argument);
                match self.folder.make_folder(&parts) {
                    Ok(()) => {
                        let path = parts.join("/");
                        self.shared.log(format!("{}  MKD /{path}", self.peer));
                        self.say(&format!("257 \"/{path}\" created"))?
                    }
                    Err(p) => self.problem(&p)?,
                }
            }
            "ABOR" => {
                self.data = Data::None;
                self.say("226 Nothing is running")?
            }
            "DELE" | "RMD" | "XRMD" | "RNFR" | "RNTO" | "APPE" | "SITE" => {
                self.say("550 This server does not delete, rename or change files")?
            }
            "X-NOT-UTF8" => self.say("501 Names must be UTF-8")?,
            _ => self.say("502 Not supported")?,
        }
        Ok(true)
    }
}

impl From<Problem> for io::Error {
    fn from(p: Problem) -> Self {
        io::Error::other(p.to_string())
    }
}

fn copy(
    shared: &Shared,
    mut read: impl FnMut(&mut [u8]) -> io::Result<usize>,
    mut write: impl FnMut(&[u8]) -> Result<(), Problem>,
) -> Result<u64, Problem> {
    let mut buffer = vec![0; 64 << 10];
    let mut total = 0;
    let start = Instant::now();
    loop {
        if start.elapsed() > LONGEST {
            return Err(Problem::Failed("Took too long".into()));
        }
        let n = read(&mut buffer)?;
        if shared.stopped() {
            return Err(Problem::Failed("The server was stopped".into()));
        }
        if n == 0 {
            return Ok(total);
        }
        write(&buffer[..n])?;
        total += n as u64;
    }
}

fn client(stream: TcpStream, peer: SocketAddr, folder: &Folder, o: &Options, shared: &Arc<Shared>) {
    let Ok(local) = stream.local_addr() else {
        return;
    };
    let peer = unmapped(peer.ip());
    shared.log(format!("{peer}  connected"));
    let mut s = Session {
        stream,
        peer,
        local: unmapped(local.ip()),
        shared,
        folder,
        options: o,
        pending: Vec::new(),
        user: None,
        inside: false,
        failures: 0,
        here: Vec::new(),
        data: Data::None,
        only_extended: false,
        restart: 0,
    };
    if s.say("220 Signalmast file server").is_ok() {
        while let Ok(Some(line)) = s.line() {
            if !matches!(s.command(&line), Ok(true)) {
                break;
            }
        }
    }
    shared.log(format!("{peer}  disconnected"));
}

pub fn start(
    listener: TcpListener,
    folder: Arc<Folder>,
    options: Options,
    shared: Arc<Shared>,
) -> io::Result<Running> {
    let s = shared.clone();
    net::serve(listener, shared, CLIENTS, move |stream, peer| {
        client(stream, peer, &folder, &options, &s)
    })
}

#[test]
fn data_addresses_are_parsed_strictly() {
    let want: SocketAddr = "10.1.2.3:1027".parse().unwrap();
    assert_eq!(port_argument("10,1,2,3,4,3"), Some(want));
    for bad in [
        "",
        "1,2,3,4,5",
        "1,2,3,4,5,6,7",
        "256,1,1,1,1,1",
        "a,1,1,1,1,1",
    ] {
        assert!(port_argument(bad).is_none(), "{bad}");
    }
    assert_eq!(extended_argument("|1|10.1.2.3|1027|"), Some(want));
    assert_eq!(
        extended_argument("|2|::1|5|"),
        Some("[::1]:5".parse().unwrap())
    );
    for bad in [
        "",
        "|1|::1|5|",
        "|2|10.0.0.1|5|",
        "|1|10.0.0.1|70000|",
        "|1|10.0.0.1|5",
    ] {
        assert!(extended_argument(bad).is_none(), "{bad}");
    }
}
