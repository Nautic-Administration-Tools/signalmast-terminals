//! Built-in rsh and rlogin client (RFC 1282).
//! Without a startup command the session is an rlogin shell on port 513.
//! With one, the command runs through rsh on port 514.
use crate::{
    link::{Link, Worker, BREAK},
    net::{self, clean},
    protocol::Profile,
    stream::{self, Flow, Session, Wire},
};
use anyhow::{anyhow, bail, ensure, Result};
use socket2::{Domain, Protocol, SockRef, Socket, Type};
use std::{
    io::{ErrorKind, Read, Write},
    mem::MaybeUninit,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::Duration,
};

/// Servers only trust clients that connect from these ports.
const PRIVILEGED: std::ops::RangeInclusive<u16> = 512..=1023;

pub fn connect(p: &Profile) -> Link {
    let p = p.clone();
    Link::spawn(move |w| {
        let ports: Vec<u16> = PRIVILEGED.rev().collect();
        run(w, &p, &ports)
    })
}

struct Login {
    command: Option<String>,
    port: u16,
    local: String,
    remote: String,
}

fn login(p: &Profile) -> Result<Login> {
    let local = ["USERNAME", "USER", "LOGNAME"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|v| !v.is_empty())
        .unwrap_or_else(|| "signalmast".into());
    let remote = match p.user.trim() {
        "" => local.clone(),
        user => user.to_owned(),
    };
    for name in [&local, &remote] {
        ensure!(
            name.len() <= 255 && !name.chars().any(char::is_control),
            "Invalid user name. Edit the session and enter a plain user name."
        );
    }
    let command = Some(p.startup.trim())
        .filter(|c| !c.is_empty())
        .map(str::to_owned);
    ensure!(
        command
            .as_ref()
            .is_none_or(|c| c.len() <= 4096 && !c.contains('\0')),
        "The startup command is too long or contains a NUL character."
    );
    // The profile default for Rsh is 514, which means "rlogin" when there is no command.
    let port = match (p.port, &command) {
        (0 | 514, None) => 513,
        (0 | 513, Some(_)) => 514,
        (port, _) => port,
    };
    Ok(Login {
        command,
        port,
        local,
        remote,
    })
}

/// Connect from one of `sources`. `Ok(None)` means none of them could be used.
fn from_port(
    address: SocketAddr,
    sources: &[u16],
    timeout: Duration,
) -> std::io::Result<Option<TcpStream>> {
    for &source in sources {
        let socket = Socket::new(
            Domain::for_address(address),
            Type::STREAM,
            Some(Protocol::TCP),
        )?;
        let local: SocketAddr = if address.is_ipv4() {
            (Ipv4Addr::UNSPECIFIED, source).into()
        } else {
            (Ipv6Addr::UNSPECIFIED, source).into()
        };
        if socket.bind(&local.into()).is_err() {
            continue;
        }
        match net::reach(&socket, &address, timeout) {
            Ok(()) => return Ok(Some(socket.into())),
            // The same address pair may still be in TIME_WAIT: take the next port.
            Err(e) if e.kind() == ErrorKind::AddrInUse => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(None)
}

/// Returns the connection and whether it uses one of `sources`.
fn dial(w: &Worker, p: &Profile, port: u16, sources: &[u16]) -> Result<(TcpStream, bool)> {
    let host = net::host(p)?;
    let timeout = net::timeout(p);
    let mut failure = None;
    for address in net::addresses(host, port, p.ipv4_only)? {
        let why = match from_port(address, sources, timeout) {
            Ok(Some(stream)) => return Ok((stream, true)),
            Ok(None) => "no privileged source port (512-1023) is available".to_owned(),
            // A refusal does not depend on the source port.
            Err(e) if e.kind() == ErrorKind::ConnectionRefused => {
                failure = Some(e);
                continue;
            }
            Err(e) => format!("the connection from a privileged source port failed ({e})"),
        };
        match TcpStream::connect_timeout(&address, timeout) {
            Ok(stream) => {
                w.print(&format!(
                    "Using an ordinary source port because {why}. The server may reject the login.\r\n"
                ));
                return Ok((stream, false));
            }
            Err(e) => failure = Some(e),
        }
    }
    Err(net::connect_error(failure, host, port, timeout))
}

/// Send the user names and wait for the server's zero byte.
fn handshake(stream: &mut TcpStream, login: &Login, timeout: Duration) -> Result<()> {
    let hello = match &login.command {
        // The empty first field asks for no separate error channel.
        Some(command) => format!("\0{}\0{}\0{command}\0", login.local, login.remote),
        None => format!(
            "\0{}\0{}\0xterm-256color/38400\0",
            login.local, login.remote
        ),
    };
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    stream.write_all(hello.as_bytes())?;
    let mut first = [0];
    match stream.read(&mut first) {
        Ok(1) if first[0] == 0 => Ok(()),
        Ok(1) => {
            let mut message = if first[0] == 1 { vec![] } else { first.to_vec() };
            let mut byte = [0];
            while message.len() < 512
                && matches!(stream.read(&mut byte), Ok(1))
                && byte[0] != b'\n'
            {
                message.push(byte[0]);
            }
            bail!(
                "The server rejected the login: {}",
                clean(String::from_utf8_lossy(&message).trim())
            )
        }
        Ok(_) => bail!("The server closed the connection during login. Check that it allows this computer and user (.rhosts or hosts.equiv)."),
        Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => Err(anyhow!(
            "The server did not answer the login within {} s. Check that the port runs {}.",
            timeout.as_secs(),
            if login.command.is_some() { "rsh" } else { "rlogin" }
        )),
        Err(e) => Err(anyhow!("Connection lost during login: {e}")),
    }
}

struct Rlogin {
    size: (u16, u16),
    /// Set once the server asked for window size updates.
    window: bool,
}

impl Rlogin {
    fn size_message(&self) -> Vec<u8> {
        let mut message = vec![0xFF, 0xFF, b's', b's'];
        for value in [self.size.0, self.size.1, 0, 0] {
            message.extend(value.to_be_bytes());
        }
        message
    }
}

impl Session for Rlogin {
    fn receive(&mut self, bytes: &[u8], show: &mut Vec<u8>, _: &mut Vec<u8>) {
        show.extend(bytes);
    }
    fn input(&mut self, bytes: &[u8], _: &mut Vec<u8>, send: &mut Vec<u8>) -> Flow {
        if bytes != BREAK.as_bytes() {
            send.extend(bytes);
        }
        Flow::Go
    }
    fn resize(&mut self, rows: u16, cols: u16, send: &mut Vec<u8>) {
        if self.size != (rows, cols) {
            self.size = (rows, cols);
            if self.window {
                send.extend(self.size_message());
            }
        }
    }
}

/// A command has no remote terminal, so echo and newline translation happen here.
struct Command {
    last: u8,
}

impl Session for Command {
    fn receive(&mut self, bytes: &[u8], show: &mut Vec<u8>, _: &mut Vec<u8>) {
        for &b in bytes {
            if b == b'\n' && self.last != b'\r' {
                show.push(b'\r');
            }
            show.push(b);
            self.last = b;
        }
    }
    fn input(&mut self, bytes: &[u8], show: &mut Vec<u8>, send: &mut Vec<u8>) -> Flow {
        if bytes.starts_with(b"\x1b") {
            return Flow::Go;
        }
        for &b in bytes {
            match b {
                3 => return Flow::Close,
                4 => return Flow::EndInput,
                b'\r' => {
                    send.push(b'\n');
                    show.extend(b"\r\n");
                }
                _ => {
                    send.push(b);
                    show.push(b);
                }
            }
        }
        Flow::Go
    }
    fn resize(&mut self, _: u16, _: u16, _: &mut Vec<u8>) {}
}

/// rlogin control bytes arrive as TCP urgent data, outside the normal stream.
fn watch_urgent(
    socket: TcpStream,
    wire: Arc<Mutex<Wire<Rlogin>>>,
    stop: Arc<AtomicBool>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let socket = SockRef::from(&socket);
        let mut byte = [MaybeUninit::new(0u8)];
        while !stop.load(Ordering::Relaxed) {
            match socket.recv_out_of_band(&mut byte) {
                Ok(0) => break,
                Ok(_) => {
                    // SAFETY: the buffer was initialized above and recv only overwrites it.
                    let control = unsafe { byte[0].assume_init() };
                    if control & 0x80 != 0 {
                        let mut wire = stream::lock(&wire);
                        wire.session.window = true;
                        let message = wire.session.size_message();
                        if wire.write(&message).is_err() {
                            break;
                        }
                    }
                }
                // Windows waits up to the read timeout; Unix fails at once when nothing is urgent.
                Err(_) => thread::sleep(Duration::from_millis(100)),
            }
        }
    })
}

fn run(w: &Worker, p: &Profile, sources: &[u16]) -> Result<()> {
    let login = login(p)?;
    let name = if login.command.is_some() {
        "rsh"
    } else {
        "rlogin"
    };
    w.print(&format!(
        "Warning: {name} is not encrypted. Others on the network can read your data.\r\nConnecting to {} port {}...\r\n",
        clean(net::host(p)?),
        login.port
    ));
    let (mut stream, privileged) = dial(w, p, login.port, sources)?;
    if let Err(e) = handshake(&mut stream, &login, net::timeout(p)) {
        if privileged {
            return Err(e);
        }
        bail!("{e:#}\r\nThe server probably requires a privileged source port. On Linux and macOS this needs administrator rights; SSH is the better choice.");
    }
    let stop = Arc::new(AtomicBool::new(false));
    if login.command.is_some() {
        let wire = stream::wire(stream, p, Command { last: 0 })?;
        return stream::pump(w, &wire, &stop);
    }
    let urgent = stream.try_clone()?;
    let session = Rlogin {
        size: (30, 100),
        window: false,
    };
    let wire = stream::wire(stream, p, session)?;
    let watcher = watch_urgent(urgent, wire.clone(), stop.clone());
    let result = stream::pump(w, &wire, &stop);
    let _ = watcher.join();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        link::Input,
        telnet::tests::{accept, expect, server, shown},
    };

    fn start(p: &Profile, sources: Vec<u16>) -> Link {
        let p = p.clone();
        Link::spawn(move |w| run(w, &p, &sources))
    }

    fn field(socket: &mut TcpStream) -> String {
        let mut text = vec![];
        let mut byte = [0];
        loop {
            socket.read_exact(&mut byte).unwrap();
            if byte[0] == 0 {
                return String::from_utf8(text).unwrap();
            }
            text.push(byte[0]);
        }
    }

    #[test]
    fn rlogin_handshake_window_size_and_close() {
        let (listener, mut p) = server();
        p.user = "root".into();
        let link = start(&p, vec![]);
        let mut socket = accept(&listener);
        assert_eq!(field(&mut socket), "");
        assert!(!field(&mut socket).is_empty());
        assert_eq!(field(&mut socket), "root");
        assert_eq!(field(&mut socket), "xterm-256color/38400");
        socket.write_all(b"\0$ ").unwrap();
        assert!(shown(&link, "$ ").contains("ordinary source port"));
        SockRef::from(&socket).send_out_of_band(&[0x80]).unwrap();
        expect(&mut socket, b"\xff\xffss\x00\x1e\x00\x64\x00\x00\x00\x00");
        link.input
            .send(Input::Resize { rows: 40, cols: 90 })
            .unwrap();
        expect(&mut socket, b"\xff\xffss\x00\x28\x00\x5a\x00\x00\x00\x00");
        link.input.send(Input::Data(b"ls\r".to_vec())).unwrap();
        expect(&mut socket, b"ls\r");
        drop(link);
        assert_eq!(socket.read(&mut [0; 16]).unwrap(), 0);
    }

    #[test]
    fn rsh_runs_the_command_from_the_first_free_source_port() {
        let (listener, mut p) = server();
        p.startup = "uname -a".into();
        // Take the ports without listening: a public listener makes the Windows firewall ask
        // the user about every new test program.
        let reserve = || {
            let socket = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP)).unwrap();
            let any = SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0));
            socket.bind(&any.into()).unwrap();
            let port = socket.local_addr().unwrap().as_socket().unwrap().port();
            (socket, port)
        };
        let (_taken, busy) = reserve();
        // Several, because another program can take a free one at any time.
        let free: Vec<_> = (0..5).map(|_| reserve()).map(|(_, port)| port).collect();
        let mut sources = vec![busy];
        sources.extend(&free);
        let link = start(&p, sources);
        let (mut socket, peer) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(60)))
            .unwrap();
        assert!(free.contains(&peer.port()));
        assert_eq!(field(&mut socket), "");
        let local = field(&mut socket);
        assert_eq!(field(&mut socket), local);
        assert_eq!(field(&mut socket), "uname -a");
        socket.write_all(b"\0one\ntwo\r\n").unwrap();
        shown(&link, "one\r\ntwo\r\n");
        link.input.send(Input::Data(b"y\r\x04".to_vec())).unwrap();
        expect(&mut socket, b"y\n");
        assert_eq!(socket.read(&mut [0; 16]).unwrap(), 0);
        drop(socket);
        shown(&link, "Connection closed by remote host.");
    }

    #[test]
    fn rsh_shows_the_rejection_with_advice() {
        let (listener, mut p) = server();
        p.startup = "id".into();
        let link = start(&p, vec![]);
        let mut socket = accept(&listener);
        for _ in 0..4 {
            field(&mut socket);
        }
        socket.write_all(b"\x01Permission\x1b denied.\n").unwrap();
        let text = shown(&link, "privileged source port. On");
        assert!(text.contains("Permission\\u{1b} denied."), "{text}");
    }

    /// NetKit rlogind from Cygwin. It trusts this computer through /etc/hosts.equiv of that
    /// Cygwin, which must contain the line 127.0.0.1.
    #[test]
    #[ignore = "requires SIGNALMAST_CYGWIN"]
    fn live_rlogind() {
        let (_server, port) = crate::cygwin::inetd(&["/usr/sbin/rlogind"]);
        let p = Profile {
            host: "127.0.0.1".into(),
            port,
            ..Default::default()
        };
        // Without a privileged source port the server refuses.
        crate::cygwin::shown(&start(&p, vec![]), "Permission denied");
        let link = start(&p, PRIVILEGED.rev().collect());
        crate::cygwin::shown(&link, "$ ");
        crate::cygwin::shell(&link);
    }

    #[test]
    fn rsh_follows_the_steps_of_the_server() {
        // The reference is the protocol in rshd(8): port, user, user, command, then a zero
        // byte. Output continues after the client has no more input.
        let (listener, mut p) = server();
        p.user = "root".into();
        p.startup = "sort | tee 'a b'".into();
        let link = start(&p, vec![]);
        let mut socket = accept(&listener);
        // An empty port: the server must not call back for the error output.
        assert_eq!(field(&mut socket), "");
        assert!(!field(&mut socket).is_empty());
        assert_eq!(field(&mut socket), "root");
        assert_eq!(field(&mut socket), "sort | tee 'a b'");
        socket.write_all(b"\0").unwrap();
        link.input.send(Input::Data(b"b\ra\r".to_vec())).unwrap();
        expect(&mut socket, b"b\na\n");
        link.input.send(Input::Data(vec![4])).unwrap();
        assert_eq!(socket.read(&mut [0; 4]).unwrap(), 0);
        for part in [&b"a\n"[..], b"b\r", b"\n", b"n\xc3", b"\xa9\n"] {
            socket.write_all(part).unwrap();
            thread::sleep(Duration::from_millis(5));
        }
        drop(socket);
        let mut bytes = vec![];
        while let Ok(b) = link.output.recv_timeout(Duration::from_secs(5)) {
            bytes.extend(b);
        }
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("a\r\nb\r\nn\u{e9}\r\n"), "{text:?}");
        assert!(text.contains("closed by remote host"));
    }

    #[test]
    fn rsh_explains_a_server_that_leaves_without_a_word() {
        let (listener, mut p) = server();
        p.startup = "id".into();
        let link = start(&p, vec![]);
        let mut socket = accept(&listener);
        for _ in 0..4 {
            field(&mut socket);
        }
        drop(socket);
        let text = shown(&link, "SSH is the better choice");
        assert!(text.contains(".rhosts"), "{text}");
    }

    #[test]
    fn rsh_picks_protocol_and_port_from_the_profile() {
        let mut p = Profile::default();
        for port in [0, 514] {
            p.port = port;
            assert_eq!(login(&p).unwrap().port, 513);
        }
        p.startup = "date".into();
        p.port = 0;
        assert_eq!(login(&p).unwrap().port, 514);
        p.port = 2000;
        assert_eq!(login(&p).unwrap().port, 2000);
        p.user = "a\0b".into();
        assert!(login(&p).is_err());
    }
}
