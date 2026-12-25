//! An FTP server in this process and tests that use it.
use super::{list::*, *};
use crate::{
    test_tls::{client_tls, server_tls},
    time::unix_time,
};
use std::{
    collections::{BTreeMap, VecDeque},
    net::TcpListener,
    sync::Mutex,
    thread,
};

#[derive(Default)]
struct State {
    files: BTreeMap<String, Vec<u8>>,
    log: Vec<String>,
    sockets: Vec<TcpStream>,
    data_resumed: Vec<bool>,
}
#[derive(Clone, Copy)]
struct Options {
    mlsd: bool,
    epsv: bool,
    tls: bool,
}
const PLAIN: Options = Options {
    mlsd: true,
    epsv: true,
    tls: false,
};
struct Server {
    port: u16,
    state: Arc<Mutex<State>>,
}

trait Io: Read + Write + Send {}
impl<T: Read + Write + Send> Io for T {}

fn accept_tls(
    mut tcp: TcpStream,
    config: &Arc<rustls::ServerConfig>,
) -> Option<(Box<dyn Io>, bool)> {
    let mut conn = rustls::ServerConnection::new(config.clone()).ok()?;
    while conn.is_handshaking() {
        conn.complete_io(&mut tcp).ok()?;
    }
    let resumed = conn.handshake_kind() == Some(rustls::HandshakeKind::Resumed);
    Some((Box::new(StreamOwned::new(conn, tcp)), resumed))
}

fn server(options: Options) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let state = Arc::new(Mutex::new(State::default()));
    state
        .lock()
        .unwrap()
        .files
        .insert("/home/hello.txt".into(), b"hello".to_vec());
    let shared = state.clone();
    let tls = server_tls();
    thread::spawn(move || {
        for tcp in listener.incoming().map_while(Result::ok) {
            let (state, tls) = (shared.clone(), tls.clone());
            state.lock().unwrap().sockets.push(tcp.try_clone().unwrap());
            thread::spawn(move || session(tcp, options, &tls, &state));
        }
    });
    Server { port, state }
}

fn session(
    tcp: TcpStream,
    options: Options,
    tls: &Arc<rustls::ServerConfig>,
    state: &Mutex<State>,
) -> Option<()> {
    tcp.set_read_timeout(Some(Duration::from_secs(60))).ok()?;
    let raw = tcp.try_clone().ok()?;
    let mut ctrl: BufReader<Box<dyn Io>> = BufReader::new(Box::new(tcp));
    let mut passive: Option<TcpListener> = None;
    let mut protected = false;
    let mut renaming = String::new();
    let send = |c: &mut BufReader<Box<dyn Io>>, text: &str| {
        let out = c.get_mut();
        out.write_all(format!("{text}\r\n").as_bytes()).ok()?;
        out.flush().ok()
    };
    send(&mut ctrl, "220-Welcome\r\n to the mock\r\n220 ready")?;
    loop {
        let line = read_line(&mut ctrl).ok()?;
        state.lock().unwrap().log.push(line.clone());
        let (verb, arg) = line.split_once(' ').unwrap_or((&line, ""));
        let arg = arg.to_string();
        let reply: String = match verb {
            "AUTH" if options.tls => {
                send(&mut ctrl, "234 go ahead")?;
                ctrl = BufReader::new(accept_tls(raw.try_clone().ok()?, tls)?.0);
                continue;
            }
            "USER" => "331 password please".into(),
            "PASS" if arg == "secret" || arg == "anonymous@" => "230 in".into(),
            "PASS" => "530 wrong".into(),
            "FEAT" => {
                let mut f = String::from("211-Features\r\n UTF8\r\n SIZE\r\n");
                if options.mlsd {
                    f.push_str(" MLST type*;size*;modify*;\r\n");
                }
                if options.tls {
                    f.push_str(" AUTH TLS\r\n");
                }
                f + "211 end"
            }
            "OPTS" | "TYPE" | "NOOP" | "PBSZ" => "200 ok".into(),
            "PROT" => {
                protected = arg == "P";
                "200 ok".into()
            }
            "SITE" if arg == "HELP" => "214-Commands\r\n CHMOD HELP\r\n214 end".into(),
            "SITE" => "200 ok".into(),
            "PWD" => "257 \"/home\" is current".into(),
            "CWD" if arg.starts_with("/home") => "250 ok".into(),
            "EPSV" if options.epsv => {
                let l = TcpListener::bind("127.0.0.1:0").ok()?;
                let p = l.local_addr().ok()?.port();
                passive = Some(l);
                format!("229 Entering (|||{p}|)")
            }
            "PASV" => {
                let l = TcpListener::bind("127.0.0.1:0").ok()?;
                let p = l.local_addr().ok()?.port();
                passive = Some(l);
                // A hostile address: the client must not use it.
                format!("227 Entering (10,255,255,1,{},{})", p >> 8, p & 255)
            }
            "MLSD" | "LIST" | "RETR" | "STOR" => {
                let listener = passive.take()?;
                let (tcp, _) = listener.accept().ok()?;
                tcp.set_read_timeout(Some(Duration::from_secs(60))).ok()?;
                let missing = verb == "RETR" && !state.lock().unwrap().files.contains_key(&arg);
                if missing {
                    send(&mut ctrl, "550 no such file")?;
                    continue;
                }
                send(&mut ctrl, "150 opening")?;
                let closer = tcp.try_clone().ok()?;
                let mut data: Box<dyn Io> = if protected {
                    let (data, resumed) = accept_tls(tcp, tls)?;
                    state.lock().unwrap().data_resumed.push(resumed);
                    data
                } else {
                    Box::new(tcp)
                };
                let ok = match verb {
                    "STOR" => {
                        let mut bytes = Vec::new();
                        // TLS clients send close_notify, so this ends cleanly.
                        let ok = data.read_to_end(&mut bytes).is_ok();
                        state.lock().unwrap().files.insert(arg, bytes);
                        ok
                    }
                    _ => {
                        let bytes = if verb == "RETR" {
                            state.lock().unwrap().files.get(&arg)?.clone()
                        } else {
                            listing(&state.lock().unwrap().files, verb == "MLSD")
                        };
                        data.write_all(&bytes).and_then(|()| data.flush()).is_ok()
                    }
                };
                let _ = closer.shutdown(Shutdown::Write);
                drop(data);
                if ok {
                    "226 done".into()
                } else {
                    "426 aborted".into()
                }
            }
            "MLST" => match state.lock().unwrap().files.get(&arg) {
                Some(f) => format!(
                    "250-Listing\r\n type=file;size={}; {arg}\r\n250 end",
                    f.len()
                ),
                None => "550 no".into(),
            },
            "SIZE" => match state.lock().unwrap().files.get(&arg) {
                Some(f) => format!("213 {}", f.len()),
                None => "550 no".into(),
            },
            "DELE" => match state.lock().unwrap().files.remove(&arg) {
                Some(_) => "250 deleted".into(),
                None => "550 no".into(),
            },
            "MKD" => "257 created".into(),
            "RMD" => "250 removed".into(),
            "RNFR" => {
                renaming = arg;
                "350 next".into()
            }
            "RNTO" => {
                let mut s = state.lock().unwrap();
                let data = s.files.remove(&renaming)?;
                s.files.insert(arg, data);
                "250 renamed".into()
            }
            _ => "502 unknown".into(),
        };
        send(&mut ctrl, &reply)?;
    }
}

fn listing(files: &BTreeMap<String, Vec<u8>>, mlsd: bool) -> Vec<u8> {
    let mut out = String::new();
    if mlsd {
        out.push_str("type=cdir; .\r\ntype=pdir; ..\r\ntype=dir;modify=20240102030405; sub\r\n");
    } else {
        out.push_str("total 4\r\ndrwxr-xr-x 2 me me 4096 Jan  2  2024 sub\r\n");
    }
    for (path, data) in files {
        let name = path.rsplit('/').next().unwrap();
        if mlsd {
            out.push_str(&format!("type=file;size={}; {name}\r\n", data.len()));
        } else {
            out.push_str(&format!(
                "-rw-r--r-- 1 me me {} Jan  2  2024 {name}\r\n",
                data.len()
            ));
        }
    }
    out.into_bytes()
}

#[derive(Default)]
struct Answers(Mutex<VecDeque<&'static str>>, Mutex<Vec<String>>);
impl Ask for Answers {
    fn ask(&self, question: &str, _secret: bool) -> Result<Zeroizing<String>> {
        self.1.lock().unwrap().push(question.into());
        let answer = self.0.lock().unwrap().pop_front().context("Canceled")?;
        Ok(Zeroizing::new(answer.into()))
    }
}
fn answers(a: &[&'static str]) -> Answers {
    Answers(Mutex::new(a.iter().copied().collect()), Default::default())
}
#[test]
fn a_vault_password_is_not_sent_in_plain_text_unasked() {
    let dir = tempfile::tempdir().unwrap();
    let known = dir.path().join("known_servers.json");
    let key = "ftp files.example.org:21";
    assert!(protected(&known, key, false, &answers(&["no"])).is_err());
    assert!(protected(&known, key, false, &answers(&[])).is_err());
    protected(&known, key, false, &answers(&["yes"])).unwrap();
    // Asked once.
    protected(&known, key, false, &answers(&[])).unwrap();
    protected(&known, key, true, &answers(&[])).unwrap();
    // The catalog no longer asks for encryption.
    let again = answers(&["no"]);
    assert!(protected(&known, key, false, &again).is_err());
    assert!(again.1.lock().unwrap()[0].contains("Earlier connections were encrypted"));
}
fn secret() -> Login {
    Login::new(Zeroizing::new("secret".into()), false)
}
fn profile(port: u16, user: &str) -> Profile {
    Profile {
        host: "127.0.0.1".into(),
        port,
        user: user.into(),
        ..Default::default()
    }
}
fn open(s: &Server, tls: Option<Arc<ClientConfig>>) -> Ftp {
    Ftp::connect(&profile(s.port, "me"), secret(), tls, &answers(&[])).unwrap()
}
fn names(entries: &[Entry]) -> Vec<&str> {
    entries.iter().map(|e| e.name.as_str()).collect()
}
fn logged(s: &Server, prefix: &str) -> usize {
    let state = s.state.lock().unwrap();
    state.log.iter().filter(|l| l.starts_with(prefix)).count()
}

fn round_trip(ftp: &mut Ftp, s: &Server) {
    let progress = Progress::default();
    let (dir, entries) = ftp.list(".").unwrap();
    assert_eq!(dir, "/home");
    assert_eq!(names(&entries), ["sub", "hello.txt"]);
    assert!(entries[0].folder);
    assert_eq!(entries[1].size, Some(5));

    let mut out = Vec::new();
    assert_eq!(
        ftp.download("/home/hello.txt", &mut out, &progress)
            .unwrap(),
        5
    );
    assert_eq!(out, b"hello");

    let body = vec![7u8; 300_000];
    let size = body.len() as u64;
    ftp.upload("/home/new.bin", &mut &body[..], size, false, &progress)
        .unwrap();
    assert_eq!(s.state.lock().unwrap().files["/home/new.bin"], body);
    let again = ftp.upload("/home/new.bin", &mut &b"x"[..], 1, false, &progress);
    assert!(again.unwrap_err().to_string().contains("already exists"));
    ftp.upload("/home/new.bin", &mut &b"x"[..], 1, true, &progress)
        .unwrap();
    assert_eq!(s.state.lock().unwrap().files["/home/new.bin"], b"x");
    ftp.upload("/home/empty", &mut &b""[..], 0, false, &progress)
        .unwrap();

    // A refusal keeps the session.
    assert!(ftp
        .download("/home/gone", &mut Vec::new(), &progress)
        .is_err());
    assert_eq!(ftp.stat("/home/new.bin").unwrap().size, Some(1));
}

#[test]
fn ftp_session_with_mlsd_and_epsv() {
    let s = server(PLAIN);
    let mut ftp = open(&s, None);
    assert!(ftp.features().chmod);
    round_trip(&mut ftp, &s);
    ftp.mkdir("/home/dir").unwrap();
    assert!(ftp.rename("/home/new.bin", "/home/hello.txt").is_err());
    ftp.rename("/home/new.bin", "/home/moved").unwrap();
    ftp.chmod("/home/moved", 0o640).unwrap();
    ftp.remove("/home/moved", false).unwrap();
    ftp.remove("/home/dir", true).unwrap();
    assert_eq!(logged(&s, "SITE CHMOD 640 /home/moved"), 1);
    assert_eq!(logged(&s, "OPTS UTF8 ON"), logged(&s, "USER"));
    assert_eq!(logged(&s, "PASV"), 0);
}

#[test]
fn ftp_pasv_fallback_ignores_hostile_address_and_parses_list() {
    let s = server(Options {
        mlsd: false,
        epsv: false,
        tls: false,
    });
    let mut ftp = open(&s, None);
    round_trip(&mut ftp, &s);
    assert!(logged(&s, "PASV") > 0);
    assert_eq!(logged(&s, "EPSV"), 1);
}

#[test]
fn ftp_cancel_and_dropped_connection_leave_session_usable() {
    let s = server(PLAIN);
    s.state
        .lock()
        .unwrap()
        .files
        .insert("/home/big".into(), vec![1; 4 * 1024 * 1024]);
    let mut ftp = open(&s, None);
    let progress = Progress::default();
    progress.cancel.store(true, Ordering::Relaxed);
    let error = ftp
        .download("/home/big", &mut Vec::new(), &progress)
        .unwrap_err();
    assert_eq!(error.to_string(), "Canceled");
    assert_eq!(ftp.list(".").unwrap().1.len(), 3);

    // The server drops the idle control connection between two operations.
    for socket in &s.state.lock().unwrap().sockets {
        let _ = socket.shutdown(Shutdown::Both);
    }
    thread::sleep(Duration::from_millis(50));
    let before = logged(&s, "USER");
    assert_eq!(ftp.list("/home").unwrap().1.len(), 3);
    assert_eq!(logged(&s, "USER"), before + 1);
}

#[test]
fn ftp_rejects_command_injection() {
    let s = server(PLAIN);
    let mut ftp = open(&s, None);
    for bad in ["/home/a\r\nDELE /home/hello.txt", "/home/a\nx", "/a\0"] {
        assert!(ftp.mkdir(bad).is_err());
        assert!(ftp.list(bad).is_err());
        assert!(ftp.rename("/home/hello.txt", bad).is_err());
        let p = Progress::default();
        assert!(ftp.upload(bad, &mut &b""[..], 0, true, &p).is_err());
    }
    assert_eq!(logged(&s, "DELE"), 0);
    let injected = Ftp::connect(
        &profile(s.port, "me\r\nDELE x"),
        secret(),
        None,
        &answers(&[]),
    );
    assert!(injected.is_err());
    assert_eq!(logged(&s, "DELE"), 0);
}

#[test]
fn ftp_login_asks_up_to_three_times() {
    let s = server(PLAIN);
    let ask = answers(&["no", "nope", "secret"]);
    assert!(Ftp::connect(&profile(s.port, "me"), Login::default(), None, &ask).is_ok());
    assert_eq!(logged(&s, "PASS"), 3);

    let ask = answers(&["a", "b", "c", "secret"]);
    let error = Ftp::connect(&profile(s.port, "me"), Login::default(), None, &ask)
        .err()
        .unwrap()
        .to_string();
    assert!(error.starts_with("Login failed: 530"), "{error}");
    assert_eq!(ask.1.lock().unwrap().len(), 3);

    // No user name: anonymous, without any question.
    let ask = answers(&[]);
    assert!(Ftp::connect(&profile(s.port, ""), Login::default(), None, &ask).is_ok());
    assert_eq!(logged(&s, "USER anonymous"), 1);
}

#[test]
fn ftps_protects_data_and_resumes_the_session() {
    let s = server(Options { tls: true, ..PLAIN });
    let mut ftp = open(&s, Some(client_tls()));
    round_trip(&mut ftp, &s);
    assert_eq!(logged(&s, "PROT P"), 1);
    let state = s.state.lock().unwrap();
    assert!(state.data_resumed.len() >= 4);
    assert!(state.data_resumed.iter().all(|&r| r));
}

#[test]
fn ftps_bad_certificate_sends_no_login() {
    let s = server(Options { tls: true, ..PLAIN });
    let error = Ftp::connect(
        &profile(s.port, "me"),
        secret(),
        Some(web_tls().unwrap()),
        &answers(&[]),
    )
    .err()
    .unwrap()
    .to_string();
    assert!(error.contains("certificate"), "{error}");
    assert_eq!(logged(&s, "USER"), 0);
    // A server without TLS is an error too, never a plain fallback.
    let s = server(PLAIN);
    let result = Ftp::connect(
        &profile(s.port, "me"),
        secret(),
        Some(client_tls()),
        &answers(&[]),
    );
    assert!(result.err().unwrap().to_string().contains("refused TLS"));
    assert_eq!(logged(&s, "USER"), 0);
}

#[test]
fn ftp_list_formats() {
    let now = unix_time(2026, 3, 1, 0, 0, 0).unwrap();
    let unix = |l: &str| parse_list(l, now).unwrap();
    let f = unix("-rwsr-x--T   1 ftp      ftp          1234 Dec 31 23:59 my  file.txt");
    assert_eq!(f.name, "my  file.txt");
    assert_eq!((f.size, f.mode), (Some(1234), Some(0o5750)));
    // December without a year lies in the previous year.
    assert_eq!(f.modified, unix_time(2025, 12, 31, 23, 59, 0));
    let d = unix("drwxr-xr-x    2 1000     1000         4096 Feb 03  2019 photos");
    assert!(d.folder && d.size.is_none());
    assert_eq!(d.modified, unix_time(2019, 2, 3, 0, 0, 0));
    let l = unix("lrwxrwxrwx 1 root root 7 Jan 1 2020 current -> releases/2");
    assert!(l.link && !l.folder);
    assert_eq!(l.name, "current");
    // No group column.
    assert_eq!(unix("-rw-r--r-- 1 owner 9 Mar 1 2020 a").size, Some(9));
    assert!(parse_list("total 12", now).is_none());

    let w = unix("01-23-24  04:05PM       <DIR>          Program Files");
    assert!(w.folder);
    assert_eq!(w.name, "Program Files");
    assert_eq!(w.modified, unix_time(2024, 1, 23, 16, 5, 0));
    let w = unix("12-05-2023  12:00AM                 42 a.txt");
    assert_eq!(
        (w.size, w.modified),
        (Some(42), unix_time(2023, 12, 5, 0, 0, 0))
    );

    let m =
        parse_mlsd("Type=file;Size=10;Modify=20240102030405.123;UNIX.mode=0644; a; b=c").unwrap();
    assert_eq!(m.name, "a; b=c");
    assert_eq!((m.size, m.mode), (Some(10), Some(0o644)));
    assert_eq!(m.modified, unix_time(2024, 1, 2, 3, 4, 5));
    assert!(parse_mlsd("type=cdir; /home").is_none());
    assert!(parse_mlsd("type=OS.unix=slink:/t; l").unwrap().link);
}

#[test]
fn ftp_reply_and_time_parsing() {
    let parse = |s: &str| read_reply(&mut s.as_bytes());
    let r = parse("230-one\r\n230-two\r\n 230 not the end\r\n230 done\r\n").unwrap();
    assert_eq!((r.code, r.lines.len()), (230, 4));
    for bad in ["HTTP/1.1 200\r\n", "23 x\r\n", "230-open\r\n", "230 cut"] {
        assert!(parse(bad).is_err(), "{bad}");
    }
    assert!(parse(&format!("230 {}\r\n", "a".repeat(MAX_LINE))).is_err());
    assert!(parse(&format!("230-x\r\n{}230 y\r\n", "a\r\n".repeat(2000))).is_err());
    assert_eq!(epsv_port("Entering (|||6446|)"), Some(6446));
    assert_eq!(pasv_port("Entering (1,2,3,4,4,1)."), Some(1025));
    assert_eq!(pasv_port("Entering (1,2,3,4,999,1)"), None);
    let t = unix_time(2015, 8, 30, 12, 36, 0).unwrap();
    assert_eq!(t, 1_440_938_160);
    assert_eq!(civil_time(t), (2015, 8, 30, 12, 36, 0));
}

#[test]
fn a_local_server_that_drops_encryption_is_a_question() {
    let dir = tempfile::tempdir().unwrap();
    let known = dir.path().join("known_servers.json");
    let none = answers(&[]);
    for host in ["localhost", "127.0.0.1", "::1"] {
        may_send(&known, host, 21, false, &none).unwrap();
        may_send(&known, host, 21, true, &none).unwrap();
        let ask = answers(&["no", "yes"]);
        assert!(may_send(&known, host, 21, false, &ask).is_err());
        assert!(ask.1.lock().unwrap()[0].contains("Earlier connections were encrypted"));
        may_send(&known, host, 21, false, &ask).unwrap();
        // Asked once.
        may_send(&known, host, 21, false, &none).unwrap();
    }
    assert!(may_send(&known, "files.example.org", 21, false, &none).is_err());
}
#[test]
fn ftp_uses_the_time_limit_and_address_family_of_the_session() {
    let s = server(PLAIN);
    let mut p = profile(s.port, "me");
    for (seconds, limit) in [(0, CONNECT), (7, Duration::from_secs(7))] {
        p.connect_timeout = seconds;
        let ftp = Ftp::connect(&p, secret(), None, &answers(&[])).unwrap();
        assert_eq!(ftp.settings.limit, limit);
        assert_eq!(ftp.conn.unwrap().limit, limit);
    }
    let listener = TcpListener::bind("[::1]:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    p.host = "::1".into();
    p.port = listener.local_addr().unwrap().port();
    p.ipv4_only = true;
    let e = Ftp::connect(&p, secret(), None, &answers(&[]))
        .err()
        .unwrap();
    assert!(e.to_string().contains("no IPv4 address"), "{e}");
    assert!(listener.accept().is_err());
}
