//! Built-in Telnet client (RFC 854, 855 and the option rules of RFC 1143).
use crate::{
    link::{Link, Worker, BREAK},
    net::{addresses, clean, connect_error, host, reach, timeout},
    protocol::Profile,
    stream::{pump, wire, Flow, Session},
};
use anyhow::Result;
use std::{
    net::{SocketAddr, TcpStream},
    sync::Arc,
    time::Duration,
};

const SE: u8 = 240;
const BRK: u8 = 243;
const IP: u8 = 244;
const AYT: u8 = 246;
const SB: u8 = 250;
const WILL: u8 = 251;
const WONT: u8 = 252;
const DO: u8 = 253;
const DONT: u8 = 254;
const IAC: u8 = 255;

const BINARY: u8 = 0;
const ECHO: u8 = 1;
const SGA: u8 = 3;
const TTYPE: u8 = 24;
const NAWS: u8 = 31;
const NEW_ENVIRON: u8 = 39;

const MAX_SUB: usize = 512;
const MAX_LINE: usize = 4096;

pub fn connect(p: &Profile) -> Link {
    let p = p.clone();
    Link::spawn(move |w| run(w, &p))
}

fn run(w: &Worker, p: &Profile) -> Result<()> {
    let port = if p.port == 0 { 23 } else { p.port };
    let host = host(p)?;
    w.print(&format!(
        "Warning: Telnet is not encrypted. Others on the network can read passwords and data.\r\nConnecting to {} port {port}...\r\n",
        clean(host)
    ));
    let timeout = timeout(p);
    let mut failure = None;
    let mut stream = None;
    for address in addresses(host, port, p.ipv4_only)? {
        match dial(&address, timeout) {
            Ok(s) => {
                stream = Some(s);
                break;
            }
            Err(e) => failure = Some(e),
        }
    }
    let Some(stream) = stream else {
        return Err(connect_error(failure, host, port, timeout));
    };
    let wire = wire(stream, p, Telnet::new(&p.user))?;
    pump(w, &wire, &Arc::default())
}

/// Servers send the end of a Synch as urgent data. Outside the stream, that byte would be lost and
/// the next character would be taken for the command. Set this before connecting, because the
/// server can send at once.
fn dial(address: &SocketAddr, timeout: Duration) -> std::io::Result<TcpStream> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(
        Domain::for_address(*address),
        Type::STREAM,
        Some(Protocol::TCP),
    )?;
    let _ = socket.set_out_of_band_inline(true);
    reach(&socket, address, timeout)?;
    Ok(socket.into())
}
#[derive(Clone, Copy, Default, PartialEq)]
enum Side {
    #[default]
    No,
    Yes,
    /// Refused once. Repeated requests get no further answer, so nothing can loop.
    Refused,
}

#[derive(Default)]
enum State {
    #[default]
    Data,
    Iac,
    Option(u8),
    Sub,
    SubIac,
}

struct Telnet {
    state: State,
    /// Options the server performs.
    server: [Side; 256],
    /// Options we perform.
    client: [Side; 256],
    sub: Vec<u8>,
    overflow: bool,
    line: Vec<u8>,
    /// The last text from the server was a carriage return.
    cr: bool,
    size: (u16, u16),
    user: String,
}

impl Telnet {
    fn new(user: &str) -> Self {
        let user = user.trim();
        Self {
            state: State::Data,
            server: [Side::No; 256],
            client: [Side::No; 256],
            sub: vec![],
            overflow: false,
            line: vec![],
            cr: false,
            size: (30, 100),
            user: if user.len() > 128 || user.chars().any(char::is_control) {
                String::new()
            } else {
                user.to_owned()
            },
        }
    }

    fn binary(&self) -> bool {
        self.client[BINARY as usize] == Side::Yes
    }

    /// Data as typed, with IAC doubled and CR made into a network newline.
    fn encode(&self, data: &[u8], send: &mut Vec<u8>) {
        let mut bytes = data.iter().peekable();
        while let Some(&b) = bytes.next() {
            send.push(b);
            if b == IAC {
                send.push(IAC);
            } else if b == b'\r' && !self.binary() && bytes.peek() != Some(&&b'\n') {
                send.push(0);
            }
        }
    }

    fn end_line(&mut self, send: &mut Vec<u8>) {
        let line = std::mem::take(&mut self.line);
        self.encode(&line, send);
    }

    fn negotiate(&mut self, verb: u8, option: u8, reply: &mut Vec<u8>) {
        let i = option as usize;
        match verb {
            WILL => match self.server[i] {
                Side::No if matches!(option, BINARY | ECHO | SGA) => {
                    self.server[i] = Side::Yes;
                    reply.extend([IAC, DO, option]);
                    if option == ECHO {
                        // The server echoes from here on: hand over what was typed locally.
                        self.end_line(reply);
                    }
                }
                Side::No => {
                    self.server[i] = Side::Refused;
                    reply.extend([IAC, DONT, option]);
                }
                _ => {}
            },
            DO => match self.client[i] {
                Side::No
                    if matches!(option, BINARY | SGA | TTYPE | NAWS)
                        || (option == NEW_ENVIRON && !self.user.is_empty()) =>
                {
                    self.client[i] = Side::Yes;
                    reply.extend([IAC, WILL, option]);
                    if option == NAWS {
                        self.window(reply);
                    }
                }
                Side::No => {
                    self.client[i] = Side::Refused;
                    reply.extend([IAC, WONT, option]);
                }
                _ => {}
            },
            WONT => {
                if self.server[i] == Side::Yes {
                    reply.extend([IAC, DONT, option]);
                }
                self.server[i] = Side::No;
            }
            _ => {
                if self.client[i] == Side::Yes {
                    reply.extend([IAC, WONT, option]);
                }
                self.client[i] = Side::No;
            }
        }
    }

    fn window(&self, send: &mut Vec<u8>) {
        send.extend([IAC, SB, NAWS]);
        for b in [self.size.1, self.size.0]
            .into_iter()
            .flat_map(u16::to_be_bytes)
        {
            send.push(b);
            if b == IAC {
                send.push(IAC);
            }
        }
        send.extend([IAC, SE]);
    }

    fn subnegotiation(&mut self, reply: &mut Vec<u8>) {
        const IS: u8 = 0;
        const SEND: u8 = 1;
        let [option, SEND, request @ ..] = self.sub.as_slice() else {
            return;
        };
        if self.client[*option as usize] != Side::Yes {
            return;
        }
        match *option {
            TTYPE => {
                reply.extend([IAC, SB, TTYPE, IS]);
                reply.extend(b"xterm-256color");
                reply.extend([IAC, SE]);
            }
            NEW_ENVIRON => {
                // An empty request asks for everything; otherwise look for VAR USER.
                let wanted = request.is_empty() || {
                    let mut kind = None;
                    let mut name = vec![];
                    let mut found = false;
                    // VAR (0) and USERVAR (3) start a name; the extra VAR ends the last one.
                    for &b in request.iter().chain([&0]) {
                        if b == 0 || b == 3 {
                            found |= kind == Some(0) && (name.is_empty() || name == b"USER");
                            kind = Some(b);
                            name.clear();
                        } else {
                            name.push(b);
                        }
                    }
                    found
                };
                reply.extend([IAC, SB, NEW_ENVIRON, IS]);
                if wanted {
                    reply.push(0);
                    reply.extend(b"USER");
                    reply.push(1);
                    reply.extend(self.user.as_bytes());
                }
                reply.extend([IAC, SE]);
            }
            _ => {}
        }
    }

    fn collect(&mut self, b: u8) {
        if self.sub.len() < MAX_SUB {
            self.sub.push(b);
        } else {
            self.overflow = true;
        }
    }

    fn command(&mut self, b: u8, show: &mut Vec<u8>, reply: &mut Vec<u8>) {
        self.state = State::Data;
        match b {
            IAC => {
                self.cr = false;
                show.push(IAC);
            }
            WILL | WONT | DO | DONT => self.state = State::Option(b),
            SB => {
                self.sub.clear();
                self.overflow = false;
                self.state = State::Sub;
            }
            AYT => reply.extend(b"\r\n[Yes]\r\n"),
            _ => {}
        }
    }

    fn erase(&mut self, show: &mut Vec<u8>) {
        if self.line.is_empty() {
            return;
        }
        // Remove one whole UTF-8 character.
        while self.line.pop().is_some_and(|b| b & 0xC0 == 0x80) {}
        show.extend(b"\x08 \x08");
    }

    /// Line editing for servers that leave echo to the client.
    fn edit(&mut self, data: &[u8], show: &mut Vec<u8>, send: &mut Vec<u8>) {
        // Cursor and function keys have no meaning in a locally edited line.
        if data.starts_with(b"\x1b") {
            return;
        }
        let mut after_cr = false;
        for &b in data {
            let skip = after_cr && b == b'\n';
            after_cr = b == b'\r';
            if skip {
                continue;
            }
            match b {
                b'\r' | b'\n' => {
                    self.end_line(send);
                    send.push(b'\r');
                    if !self.binary() {
                        send.push(b'\n');
                    }
                    show.extend(b"\r\n");
                }
                8 | 127 => self.erase(show),
                21 => {
                    while !self.line.is_empty() {
                        self.erase(show);
                    }
                }
                3 => {
                    self.line.clear();
                    send.extend([IAC, IP]);
                    show.extend(b"^C\r\n");
                }
                b'\t' | 32.. => {
                    self.line.push(b);
                    show.push(b);
                    if self.line.len() >= MAX_LINE {
                        self.end_line(send);
                    }
                }
                _ => {
                    self.end_line(send);
                    send.push(b);
                }
            }
        }
    }
}

impl Session for Telnet {
    fn receive(&mut self, bytes: &[u8], show: &mut Vec<u8>, reply: &mut Vec<u8>) {
        for &b in bytes {
            match self.state {
                State::Data if b == IAC => self.state = State::Iac,
                State::Data => {
                    // A carriage return without a newline travels as CR NUL.
                    let filler = b == 0 && self.cr && self.server[BINARY as usize] != Side::Yes;
                    self.cr = b == b'\r';
                    if !filler {
                        show.push(b);
                    }
                }
                State::Iac => self.command(b, show, reply),
                State::Option(verb) => {
                    self.state = State::Data;
                    self.negotiate(verb, b, reply);
                }
                State::Sub if b == IAC => self.state = State::SubIac,
                State::Sub => self.collect(b),
                State::SubIac => match b {
                    SE => {
                        self.state = State::Data;
                        if !self.overflow {
                            self.subnegotiation(reply);
                        }
                    }
                    IAC => {
                        self.collect(IAC);
                        self.state = State::Sub;
                    }
                    // Broken subnegotiation: drop it and read this as a normal command.
                    _ => self.command(b, show, reply),
                },
            }
        }
    }

    fn input(&mut self, bytes: &[u8], show: &mut Vec<u8>, send: &mut Vec<u8>) -> Flow {
        if bytes == BREAK.as_bytes() {
            send.extend([IAC, BRK]);
        } else if self.server[ECHO as usize] == Side::Yes {
            self.encode(bytes, send);
        } else {
            self.edit(bytes, show, send);
        }
        Flow::Go
    }

    fn resize(&mut self, rows: u16, cols: u16, send: &mut Vec<u8>) {
        if self.size == (rows, cols) {
            return;
        }
        self.size = (rows, cols);
        if self.client[NAWS as usize] == Side::Yes {
            self.window(send);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::link::Input;
    use std::{
        io::{ErrorKind, Read, Write},
        net::TcpListener,
        sync::mpsc::RecvTimeoutError,
        thread,
        time::Instant,
    };

    fn feed(t: &mut Telnet, bytes: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let (mut show, mut reply) = (vec![], vec![]);
        t.receive(bytes, &mut show, &mut reply);
        (show, reply)
    }

    fn typed(t: &mut Telnet, bytes: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let (mut show, mut send) = (vec![], vec![]);
        t.input(bytes, &mut show, &mut send);
        (show, send)
    }

    #[test]
    fn telnet_negotiates_once_even_when_split_or_repeated() {
        let mut t = Telnet::new("alex");
        let hello = [
            IAC, WILL, ECHO, IAC, DO, TTYPE, b'h', IAC, IAC, IAC, DO, 1, IAC, SB, TTYPE, 1, IAC,
            SE, b'i',
        ];
        let (mut show, mut reply) = (vec![], vec![]);
        for b in hello {
            t.receive(&[b], &mut show, &mut reply);
        }
        assert_eq!(show, [b'h', IAC, b'i']);
        let mut expected = vec![IAC, DO, ECHO, IAC, WILL, TTYPE, IAC, WONT, 1];
        expected.extend([IAC, SB, TTYPE, 0]);
        expected.extend(b"xterm-256color");
        expected.extend([IAC, SE]);
        assert_eq!(reply, expected);
        for _ in 0..50 {
            assert_eq!(
                feed(&mut t, &[IAC, WILL, ECHO, IAC, DO, TTYPE, IAC, DO, 1]).1,
                [0u8; 0]
            );
        }
        // A real state change is acknowledged.
        assert_eq!(feed(&mut t, &[IAC, WONT, ECHO]).1, [IAC, DONT, ECHO]);
        assert_eq!(feed(&mut t, &[IAC, WONT, ECHO]).1, [0u8; 0]);
        assert_eq!(feed(&mut t, &[IAC, AYT]).1, b"\r\n[Yes]\r\n");
    }

    #[test]
    fn telnet_removes_the_filler_after_a_carriage_return() {
        let mut t = Telnet::new("");
        let mut shown = feed(&mut t, b"50%\r").0;
        shown.extend(feed(&mut t, b"\0100%\r\n\0x\r\0\0").0);
        assert_eq!(shown, b"50%\r100%\r\n\0x\r\0");
        feed(&mut t, &[IAC, WILL, BINARY]);
        assert_eq!(feed(&mut t, b"\r\0").0, b"\r\0");
    }

    #[test]
    fn telnet_bounds_subnegotiation_and_recovers() {
        let mut t = Telnet::new("");
        feed(&mut t, &[IAC, DO, TTYPE, IAC, SB, TTYPE, 1]);
        for _ in 0..100 {
            feed(&mut t, &[0; 4096]);
        }
        assert!(t.sub.len() <= MAX_SUB);
        assert_eq!(feed(&mut t, &[IAC, SE, b'x']), (b"x".to_vec(), vec![]));
        // No user name means NEW-ENVIRON is refused.
        assert_eq!(
            feed(&mut t, &[IAC, DO, NEW_ENVIRON]).1,
            [IAC, WONT, NEW_ENVIRON]
        );
    }

    #[test]
    fn telnet_sends_user_only_when_asked() {
        for (request, sends) in [
            (&[][..], true),
            (b"\x00USER", true),
            (b"\x00", true),
            (b"\x00DISPLAY", false),
            (b"\x03USER", false),
        ] {
            let mut t = Telnet::new("alex");
            assert_eq!(
                feed(&mut t, &[IAC, DO, NEW_ENVIRON]).1,
                [IAC, WILL, NEW_ENVIRON]
            );
            let mut ask = vec![IAC, SB, NEW_ENVIRON, 1];
            ask.extend(request);
            ask.extend([IAC, SE]);
            let reply = feed(&mut t, &ask).1;
            assert_eq!(
                reply.windows(9).any(|w| w == b"USER\x01alex"),
                sends,
                "{request:?}"
            );
        }
    }

    #[test]
    fn telnet_edits_lines_until_the_server_echoes() {
        let mut t = Telnet::new("");
        assert_eq!(typed(&mut t, "lé".as_bytes()).1, [0u8; 0]);
        assert_eq!(typed(&mut t, b"\x7f").0, b"\x08 \x08");
        assert_eq!(
            typed(&mut t, b"s\x1b"),
            (b"s\x1b"[..1].to_vec(), b"ls\x1b".to_vec())
        );
        assert_eq!(typed(&mut t, b"\x1b[A"), (vec![], vec![]));
        assert_eq!(typed(&mut t, b"ab\r").1, b"ab\r\n");
        typed(&mut t, b"pw");
        // Echo turning on flushes the pending text and switches to character mode.
        assert_eq!(
            feed(&mut t, &[IAC, WILL, ECHO]).1,
            [IAC, DO, ECHO, b'p', b'w']
        );
        assert_eq!(
            typed(&mut t, b"a\r\xff"),
            (vec![], vec![b'a', b'\r', 0, IAC, IAC])
        );
        feed(&mut t, &[IAC, DO, BINARY]);
        assert_eq!(typed(&mut t, b"\r").1, b"\r");
        assert_eq!(typed(&mut t, BREAK.as_bytes()).1, [IAC, BRK]);
    }

    /// Collect terminal output until it contains `needle`.
    pub(crate) fn shown(link: &Link, needle: &str) -> String {
        let mut text = String::new();
        // Only a hang takes this long. A busy computer needs more than a few seconds.
        let end = Instant::now() + Duration::from_secs(60);
        while !text.contains(needle) {
            let left = end.saturating_duration_since(Instant::now());
            match link.output.recv_timeout(left) {
                Ok(b) => text.push_str(&String::from_utf8_lossy(&b)),
                Err(e) => panic!("{e}: waiting for {needle:?}, got {text:?}"),
            }
        }
        text
    }

    pub(crate) fn expect(socket: &mut TcpStream, bytes: &[u8]) {
        let mut got = vec![0; bytes.len()];
        socket.read_exact(&mut got).unwrap();
        assert_eq!(got, bytes);
    }

    pub(crate) fn server() -> (TcpListener, Profile) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let profile = Profile {
            host: "127.0.0.1".into(),
            port: listener.local_addr().unwrap().port(),
            ..Default::default()
        };
        (listener, profile)
    }

    pub(crate) fn accept(listener: &TcpListener) -> TcpStream {
        let socket = listener.accept().unwrap().0;
        socket
            .set_read_timeout(Some(Duration::from_secs(60)))
            .unwrap();
        socket
    }

    #[test]
    fn telnet_session_resizes_and_closes_the_socket_with_the_tab() {
        let (listener, p) = server();
        let link = connect(&p);
        let mut socket = accept(&listener);
        socket.write_all(&[IAC, DO, NAWS]).unwrap();
        expect(&mut socket, &[IAC, WILL, NAWS]);
        expect(&mut socket, &[IAC, SB, NAWS, 0, 100, 0, 30, IAC, SE]);
        link.input
            .send(Input::Resize {
                rows: 255,
                cols: 511,
            })
            .unwrap();
        expect(
            &mut socket,
            &[IAC, SB, NAWS, 1, IAC, IAC, 0, IAC, IAC, IAC, SE],
        );
        socket.write_all(b"login: ").unwrap();
        assert!(shown(&link, "login: ").contains("not encrypted"));
        link.input.send(Input::Data(b"bo\r".to_vec())).unwrap();
        expect(&mut socket, b"bo\r\n");
        drop(link);
        // Windows sometimes ends the connection with a reset under load.
        match socket.read(&mut [0; 16]) {
            Ok(n) => assert_eq!(n, 0),
            Err(e) => assert_eq!(e.kind(), ErrorKind::ConnectionReset),
        }
    }

    #[test]
    fn telnet_reports_remote_close_and_refusal() {
        let (listener, p) = server();
        // Often gone before the client looks at its new connection.
        let gone = thread::spawn(move || {
            for _ in 0..20 {
                drop(listener.accept().unwrap());
            }
            listener
        });
        for _ in 0..19 {
            shown(&connect(&p), "Connection closed by remote host.");
        }
        let link = connect(&p);
        let listener = gone.join().unwrap();
        shown(&link, "Connection closed by remote host.");
        // The worker ends although the tab is still open.
        assert_eq!(
            link.output.recv_timeout(Duration::from_secs(60)),
            Err(RecvTimeoutError::Disconnected)
        );
        drop(listener);
        shown(&connect(&p), "Connection refused");
    }

    #[test]
    fn telnet_synch_as_urgent_data_loses_no_text() {
        let (listener, p) = server();
        // The server may send before the client does anything else with the connection.
        let early = dial(&listener.local_addr().unwrap(), Duration::from_secs(60)).unwrap();
        assert!(socket2::SockRef::from(&early).out_of_band_inline().unwrap());
        drop((early, accept(&listener)));
        let link = connect(&p);
        let mut socket = accept(&listener);
        socket.write_all(b"one ").unwrap();
        // What telnetd does after Ctrl+C: IAC, then the data mark as the urgent byte.
        socket2::SockRef::from(&socket)
            .send_out_of_band(&[IAC, 242])
            .unwrap();
        socket.write_all(b"two").unwrap();
        shown(&link, "one two");
    }

    #[test]
    fn telnet_loses_nothing_that_arrives_when_a_wait_ends() {
        let lines: Vec<_> = (0..24u64)
            .map(|n| {
                let (listener, p) = server();
                let link = connect(&p);
                thread::spawn(move || {
                    let mut socket = accept(&listener);
                    socket.set_nodelay(true).unwrap();
                    for i in 0..8u8 {
                        // The reader looks up every 200 ms.
                        thread::sleep(Duration::from_micros(199_000 + n * 120));
                        socket.write_all(&[b'a' + i]).unwrap();
                    }
                    shown(&link, "abcdefgh");
                })
            })
            .collect();
        for line in lines {
            line.join().unwrap();
        }
    }

    /// GNU telnetd from Cygwin. It asks for TERM, speed, display and variables.
    #[test]
    #[ignore = "requires SIGNALMAST_CYGWIN"]
    fn live_telnetd() {
        let folder = tempfile::tempdir().unwrap();
        let login = folder.path().join("login.sh");
        std::fs::write(
            &login,
            "#!/bin/bash\nprintf 'login: '; read name; stty -echo; printf 'Password: '; read secret; stty echo\necho; echo \"hello $name ${#secret} [$USER]\"\nPS1='$ ' exec /bin/bash --norc --noprofile -i\n",
        )
        .unwrap();
        let (_server, port) = crate::cygwin::inetd(&[
            "/usr/sbin/telnetd",
            "-h",
            "-E",
            &crate::cygwin::path(&login),
        ]);
        let link = connect(&Profile {
            host: "127.0.0.1".into(),
            port,
            user: "alex".into(),
            ..Default::default()
        });
        crate::cygwin::shown(&link, "login: ");
        crate::cygwin::send(&link, "bob\r");
        assert!(crate::cygwin::shown(&link, "Password: ").contains("bob"));
        crate::cygwin::send(&link, "top-secret\r");
        let text = crate::cygwin::shown(&link, "hello bob 10");
        assert!(!text.contains("top-secret"), "the password is echoed");
        crate::cygwin::shell(&link);
    }

    #[test]
    fn telnet_explains_bad_hosts() {
        let p = Profile {
            host: "no such\x1b host.invalid".into(),
            ..Default::default()
        };
        let text = shown(&connect(&p), "was not found");
        assert!(text.contains("no such\\u{1b} host.invalid"));
        assert!(host(&Profile::default()).is_err());
    }
}
