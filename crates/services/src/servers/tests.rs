//! The servers over real sockets on 127.0.0.1, and the window.
use super::{folder::*, net::*, *};
use egui_kittest::{kittest::Queryable, Harness};
use std::{
    fs,
    io::{Read, Write},
    net::{Ipv4Addr, TcpStream},
    path::Path,
    thread,
    time::Instant,
};

const RULES: Rules = Rules {
    uploads: true,
    replace: false,
    largest: 200_000,
};
fn parts(path: &str) -> Vec<String> {
    path.split('/').map(Into::into).collect()
}
fn sample() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("sub")).unwrap();
    fs::write(dir.path().join("hello.txt"), "hello world").unwrap();
    fs::write(dir.path().join("sub").join("a & b.bin"), data(70_000)).unwrap();
    dir
}
fn data(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i * 7 + i / 251) as u8).collect()
}
fn run(service: Service, dir: &Path, rules: Rules, login: Option<Login>) -> Running {
    let plan = Plan {
        service,
        folder: dir.into(),
        rules,
        address: Ipv4Addr::LOCALHOST.into(),
        port: 0,
        login,
        anonymous: false,
    };
    start(plan, &egui::Context::default())
        .map_err(|f| f.text)
        .unwrap()
}
fn wait(what: &str, mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < Duration::from_secs(60), "{what}");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn names_that_mean_something_else_are_refused() {
    for good in [
        "a",
        ".profile",
        "COM10",
        "console.txt",
        "a b.c",
        "é",
        "nul1",
        "COMA",
    ] {
        assert!(plain(good), "{good}");
    }
    for bad in [
        "",
        ".",
        "..",
        "...",
        "a.",
        "a ",
        " a",
        "a/b",
        "a\\b",
        "C:",
        "a:b",
        "a::$DATA",
        "CON",
        "con.txt",
        "nul .txt",
        "Aux",
        "COM1",
        "com\u{b9}.log",
        "lpt9.a.b",
        "CONIN$",
        "a\0",
        "a\n",
        "a*",
        "a?",
        "a|b",
        "<",
        ".signalmast-upload-x",
    ] {
        assert!(!plain(bad), "{bad:?}");
    }
}

#[test]
fn nothing_outside_the_folder_is_reachable() {
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("secret.txt"), "secret").unwrap();
    let dir = sample();
    let folder = Folder::new(dir.path(), RULES).unwrap();
    assert!(folder.open(&parts("hello.txt")).is_ok());
    assert!(folder.list(&[]).is_ok());
    #[cfg(windows)]
    let made = {
        // A junction needs no special rights, unlike a symbolic link.
        let link = dir.path().join("link");
        let out = crate::tools::job::command("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .args([&link, outside.path()])
            .output()
            .unwrap();
        out.status.success()
    };
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).is_ok();
    assert!(made);
    assert!(fs::read(dir.path().join("link/secret.txt")).is_ok());
    for path in [
        "link",
        "link/secret.txt",
        "../secret.txt",
        "sub/../hello.txt",
        "hello.txt::$DATA",
        "hello.txt.",
        "NUL",
        "sub",
        "hello.txt/x",
        "missing",
    ] {
        assert!(folder.open(&parts(path)).is_err(), "{path}");
    }
    assert_eq!(
        folder.create(&parts("link/new")).err(),
        Some(Problem::Missing)
    );
    assert_eq!(
        folder.make_folder(&parts("link/new")).err(),
        Some(Problem::Missing)
    );
    let names: Vec<_> = folder
        .list(&[])
        .unwrap()
        .into_iter()
        .map(|i| i.name)
        .collect();
    assert_eq!(names, ["sub", "hello.txt"]);
    // The way down is checked again on the open file, also when a link appears later.
    fs::remove_file(dir.path().join("sub/a & b.bin")).unwrap();
    fs::remove_dir(dir.path().join("sub")).unwrap();
    fs::rename(dir.path().join("link"), dir.path().join("sub")).unwrap();
    assert!(folder.open(&parts("sub/secret.txt")).is_err());
}

#[cfg(windows)]
#[test]
fn short_names_are_refused() {
    use windows::{core::HSTRING, Win32::Storage::FileSystem::GetShortPathNameW};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a long file name.text");
    fs::write(&path, "x").unwrap();
    let mut short = [0u16; 512];
    // SAFETY: both strings are valid during the call.
    let n = unsafe { GetShortPathNameW(&HSTRING::from(path.as_os_str()), Some(&mut short)) };
    let short = String::from_utf16_lossy(&short[..n as usize]);
    let short = short.rsplit('\\').next().unwrap().to_owned();
    let folder = Folder::new(dir.path(), RULES).unwrap();
    assert!(folder.open(&["A LONG FILE NAME.TEXT".into()]).is_ok());
    // Some disks have no short names. Then there is nothing to refuse.
    if short.contains('~') {
        assert!(fs::read(dir.path().join(&short)).is_ok());
        assert!(folder.open(&[short.clone()]).is_err(), "{short}");
        let rules = Rules {
            replace: true,
            ..RULES
        };
        let folder = Folder::new(dir.path(), rules).unwrap();
        assert!(folder.create(&[short]).is_err());
    }
}

#[test]
fn uploads_are_whole_or_absent() {
    let dir = sample();
    let mut folder = Folder::new(dir.path(), RULES).unwrap();
    assert_eq!(
        folder.create(&parts("hello.txt")).err(),
        Some(Problem::Exists)
    );
    assert_eq!(folder.create(&parts("sub")).err(), Some(Problem::Exists));
    let mut up = folder.create(&parts("new.bin")).unwrap();
    up.write(b"half").unwrap();
    assert_eq!(
        folder.list(&[]).unwrap().len(),
        2,
        "unfinished files stay hidden"
    );
    drop(up);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    let mut up = folder.create(&parts("big.bin")).unwrap();
    assert_eq!(up.write(&vec![0; 200_001]), Err(Problem::TooLarge));
    drop(up);
    // Somebody else was faster.
    let mut up = folder.create(&parts("race.bin")).unwrap();
    up.write(b"mine").unwrap();
    fs::write(dir.path().join("race.bin"), "theirs").unwrap();
    assert_eq!(up.finish(), Err(Problem::Exists));
    assert_eq!(fs::read(dir.path().join("race.bin")).unwrap(), b"theirs");
    folder.rules.replace = true;
    let mut up = folder.create(&parts("race.bin")).unwrap();
    up.write(b"mine").unwrap();
    assert_eq!(up.finish(), Ok(4));
    assert_eq!(fs::read(dir.path().join("race.bin")).unwrap(), b"mine");
    assert_eq!(folder.create(&parts("sub")).err(), Some(Problem::Exists));
    folder.rules.uploads = false;
    assert_eq!(folder.create(&parts("x")).err(), Some(Problem::ReadOnly));
    assert_eq!(
        folder.make_folder(&parts("x")).err(),
        Some(Problem::ReadOnly)
    );
}

#[test]
fn the_program_folder_cannot_be_shared() {
    let exe = std::env::current_exe().unwrap();
    for path in [exe.parent().unwrap(), exe.ancestors().last().unwrap()] {
        let e = Folder::new(path, RULES).err().unwrap().to_string();
        assert!(e.contains("contains Signalmast"), "{e}");
    }
    assert!(Folder::new(Path::new("relative"), RULES).is_err());
}

/// Send raw bytes and read the whole answer.
fn http(at: SocketAddr, request: &[u8]) -> (String, Vec<u8>) {
    let mut s = TcpStream::connect(at).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    s.write_all(request).unwrap();
    let mut all = Vec::new();
    s.read_to_end(&mut all).unwrap();
    let end = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8(all[..end].to_vec()).unwrap();
    (head, all[end + 4..].to_vec())
}
fn get(at: SocketAddr, path: &str, extra: &str) -> (String, Vec<u8>) {
    http(
        at,
        format!("GET {path} HTTP/1.1\r\nHost: {at}\r\n{extra}\r\n").as_bytes(),
    )
}

#[test]
fn http_downloads_ranges_and_listing() {
    let dir = sample();
    let r = run(Service::Http, dir.path(), RULES, None);
    let at = r.address;
    let (head, body) = get(at, "/hello.txt", "");
    assert!(head.starts_with("HTTP/1.1 200") && head.contains("nosniff"));
    assert_eq!(body, b"hello world");
    let tag = head.lines().find_map(|l| l.strip_prefix("ETag: ")).unwrap();
    let (head, body) = get(at, "/hello.txt", "Range: bytes=6-\r\n");
    assert!(head.contains("206") && head.contains("Content-Range: bytes 6-10/11"));
    assert_eq!(body, b"world");
    let (_, body) = get(
        at,
        "/hello.txt",
        &format!("Range: bytes=0-0\r\nIf-Range: {tag}\r\n"),
    );
    assert_eq!(body, b"h");
    let (head, _) = get(
        at,
        "/hello.txt",
        "Range: bytes=0-0\r\nIf-Range: \"old\"\r\n",
    );
    assert!(head.starts_with("HTTP/1.1 200"));
    let (head, _) = get(at, "/hello.txt", "Range: bytes=99-\r\n");
    assert!(head.contains("416") && head.contains("bytes */11"));
    let (head, body) = get(at, "/sub/a%20%26%20b.bin", "");
    assert!(head.contains("octet-stream") && head.contains("attachment"));
    assert_eq!(body, data(70_000));
    let (head, body) = http(
        at,
        format!("HEAD /hello.txt HTTP/1.1\r\nHost: {at}\r\n\r\n").as_bytes(),
    );
    assert!(head.contains("Content-Length: 11") && body.is_empty());
    let (head, _) = get(at, "/sub", "");
    assert!(head.contains("301") && head.contains("Location: /sub/"));
    let (_, body) = get(at, "/sub/", "");
    let body = String::from_utf8(body).unwrap();
    assert!(
        body.contains("href=\"./a%20%26%20b.bin\">a &amp; b.bin<"),
        "{body}"
    );
    for path in [
        "/../x",
        "/%2e%2e/x",
        "/sub%2f..%2fhello.txt",
        "/hello.txt/",
        "/C:/x",
        "/NUL",
    ] {
        assert!(get(at, path, "").0.contains(" 404 "), "{path}");
    }
    let rebound = b"GET / HTTP/1.1\r\nHost: evil.example\r\n\r\n";
    assert!(http(at, rebound).0.contains(" 421 "));
    assert!(http(at, b"nonsense\r\n\r\n").0.contains(" 400 "));
    let twice = format!("GET / HTTP/1.1\r\nHost: {at}\r\nHost: x\r\n\r\n");
    assert!(http(at, twice.as_bytes()).0.contains(" 400 "));
    assert!(http(at, b"POST / HTTP/1.0\r\n\r\n").0.contains(" 405 "));
    assert!(r.shared.sent.load(Relaxed) >= 70_000 + 11);
    // A client sees the end of its answer before the server writes the log.
    wait("log", || {
        r.shared
            .lines()
            .iter()
            .any(|l| l.contains("GET /sub/a & b.bin"))
    });
}

#[test]
fn http_uploads_and_password() {
    let dir = sample();
    let login = Login::new().unwrap();
    let r = run(Service::Http, dir.path(), RULES, Some(login.clone()));
    let at = r.address;
    assert!(get(at, "/hello.txt", "").0.contains(" 401 "));
    assert!(login.matches(&login.user, &login.password));
    assert!(!login.matches(&login.user, "") && !login.matches("", &login.password));
    let wrong = "Authorization: Basic aGFyYm9yOng=\r\n";
    assert!(get(at, "/hello.txt", wrong).0.contains(" 401 "));
    drop(r);
    let r = run(Service::Http, dir.path(), RULES, None);
    let at = r.address;
    let put = |path: &str, headers: &str, body: &[u8]| {
        let mut q = format!("PUT {path} HTTP/1.1\r\nHost: {at}\r\n{headers}\r\n").into_bytes();
        q.extend(body);
        http(at, &q).0
    };
    assert!(put("/n.txt", "Content-Length: 3\r\n", b"new").contains(" 201 "));
    assert_eq!(fs::read(dir.path().join("n.txt")).unwrap(), b"new");
    assert!(put("/n.txt", "Content-Length: 3\r\n", b"two").contains(" 409 "));
    assert!(put("/m.txt", "Transfer-Encoding: chunked\r\n", b"").contains(" 411 "));
    assert!(put("/m.txt", "Content-Length: 200001\r\n", b"").contains(" 413 "));
    assert!(put("/no/m.txt", "Content-Length: 1\r\n", b"x").contains(" 404 "));
    assert_eq!(fs::read(dir.path().join("n.txt")).unwrap(), b"new");
    drop(r);
    let r = run(
        Service::Http,
        dir.path(),
        Rules {
            uploads: false,
            ..RULES
        },
        None,
    );
    let at = r.address;
    let q = format!("PUT /z HTTP/1.1\r\nHost: {at}\r\nContent-Length: 1\r\n\r\nx");
    assert!(http(at, q.as_bytes()).0.contains(" 403 "));
}

#[test]
fn stopping_ends_open_connections_at_once() {
    let dir = sample();
    fs::write(dir.path().join("big"), vec![1; 30 << 20]).unwrap();
    for service in [Service::Http, Service::Ftp] {
        let rules = Rules {
            largest: 1 << 30,
            ..RULES
        };
        let login = (service == Service::Ftp).then(|| Login::new().unwrap());
        let r = run(service, dir.path(), rules, login);
        let at = r.address;
        let mut idle = TcpStream::connect(at).unwrap();
        let mut busy = TcpStream::connect(at).unwrap();
        let mut upload = TcpStream::connect(at).unwrap();
        if service == Service::Http {
            write!(busy, "GET /big HTTP/1.1\r\nHost: {at}\r\n\r\n").unwrap();
            write!(
                upload,
                "PUT /half HTTP/1.1\r\nHost: {at}\r\nContent-Length: 99\r\n\r\nabc"
            )
            .unwrap();
            wait("upload", || r.shared.received.load(Relaxed) == 3);
        }
        wait("clients", || r.shared.active.load(Relaxed) == 3);
        let start = Instant::now();
        drop(r);
        assert!(
            start.elapsed() < Duration::from_millis(900),
            "{:?}",
            start.elapsed()
        );
        for s in [&mut idle, &mut busy, &mut upload] {
            s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
            let mut rest = Vec::new();
            // Either a clean end or a reset, but never a wait.
            if let Err(e) = s.read_to_end(&mut rest) {
                assert_ne!(e.kind(), io::ErrorKind::TimedOut);
                assert_ne!(e.kind(), io::ErrorKind::WouldBlock);
            }
        }
        assert!(TcpStream::connect_timeout(&at, Duration::from_millis(300)).is_err());
        assert_eq!(
            fs::read_dir(dir.path()).unwrap().count(),
            3,
            "no unfinished upload"
        );
    }
}

#[test]
fn connections_are_limited() {
    let dir = sample();
    let r = run(Service::Http, dir.path(), RULES, None);
    let held: Vec<_> = (0..32)
        .map(|_| TcpStream::connect(r.address).unwrap())
        .collect();
    wait("all in", || r.shared.active.load(Relaxed) == 32);
    let mut extra = TcpStream::connect(r.address).unwrap();
    extra
        .set_read_timeout(Some(Duration::from_secs(60)))
        .unwrap();
    assert!(matches!(extra.read(&mut [0; 9]), Ok(0) | Err(_)));
    drop(held);
    wait("all out", || r.shared.active.load(Relaxed) == 0);
    assert_eq!(get(r.address, "/hello.txt", "").1, b"hello world");
}

struct Ftp {
    control: TcpStream,
    held: Vec<u8>,
}
impl Ftp {
    fn new(at: SocketAddr) -> Self {
        let control = TcpStream::connect(at).unwrap();
        // Only a hang takes this long. A busy computer needs more than a few seconds.
        control
            .set_read_timeout(Some(Duration::from_secs(60)))
            .unwrap();
        let mut f = Self {
            control,
            held: Vec::new(),
        };
        assert!(f.reply().starts_with("220"));
        f
    }
    fn line(&mut self) -> String {
        loop {
            if let Some(i) = self.held.iter().position(|&b| b == b'\n') {
                let line: Vec<_> = self.held.drain(..=i).collect();
                return String::from_utf8(line).unwrap().trim_end().into();
            }
            let mut b = [0; 512];
            let n = self.control.read(&mut b).unwrap();
            assert!(n > 0, "connection closed");
            self.held.extend(&b[..n]);
        }
    }
    fn reply(&mut self) -> String {
        let first = self.line();
        if first.as_bytes()[3] != b'-' {
            return first;
        }
        let end = format!("{} ", &first[..3]);
        let mut all = first;
        loop {
            let line = self.line();
            all = format!("{all}\n{line}");
            if line.starts_with(&end) {
                return all;
            }
        }
    }
    fn ask(&mut self, text: &str) -> String {
        write!(self.control, "{text}\r\n").unwrap();
        self.reply()
    }
    fn passive(&mut self) -> TcpStream {
        let r = self.ask("EPSV");
        let port: u16 = r.split('|').nth(3).unwrap().parse().unwrap();
        TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap()
    }
    fn fetch(&mut self, command: &str) -> Vec<u8> {
        let mut data = self.passive();
        assert!(self.ask(command).starts_with("150"));
        let mut all = Vec::new();
        data.read_to_end(&mut all).unwrap();
        assert!(self.reply().starts_with("226"));
        all
    }
}

#[test]
fn ftp_session() {
    let dir = sample();
    let login = Login::new().unwrap();
    let r = run(Service::Ftp, dir.path(), RULES, Some(login.clone()));
    let mut f = Ftp::new(r.address);
    assert!(f.ask("RETR hello.txt").starts_with("530"));
    assert!(f.ask("USER anonymous").starts_with("331"));
    assert!(f.ask("PASS x@y").starts_with("530"));
    assert!(f.ask(&format!("USER {}", login.user)).starts_with("331"));
    assert!(f
        .ask(&format!("PASS {}", *login.password))
        .starts_with("230"));
    assert!(f.ask("RETR hello.txt").starts_with("425"));
    assert_eq!(f.fetch("RETR hello.txt"), b"hello world");
    assert!(f.ask("REST 6").starts_with("350"));
    assert_eq!(f.fetch("RETR hello.txt"), b"world");
    assert_eq!(
        f.fetch("RETR hello.txt"),
        b"hello world",
        "REST counts once"
    );
    assert_eq!(f.ask("SIZE hello.txt"), "213 11");
    assert_eq!(f.ask("MDTM hello.txt").len(), "213 20260101000000".len());
    assert!(f.ask("CWD ../../sub").starts_with("250"));
    assert_eq!(f.ask("PWD"), "257 \"/sub\" is the current folder");
    let list = String::from_utf8(f.fetch("MLSD")).unwrap();
    assert!(list.starts_with("type=file;size=70000;modify=") && list.ends_with("; a & b.bin\r\n"));
    assert_eq!(f.fetch("NLST -a /"), b"sub\r\nhello.txt\r\n");
    // A client that asks to attack another computer, and a system port of its own.
    assert!(f.ask("PORT 10,0,0,9,40,0").starts_with("504"));
    assert!(f.ask("EPRT |1|10.0.0.9|40000|").starts_with("504"));
    assert!(f.ask("PORT 127,0,0,1,0,25").starts_with("504"));
    for (command, code) in [
        ("RETR ../../secret", "425"),
        ("DELE hello.txt", "550"),
        ("STOR hello.txt", "550"),
        ("SIZE ../hello.txt::$DATA", "550"),
        ("SIZE NUL", "550"),
        ("MKD new", "257"),
        ("MKD new", "550"),
        ("SITE EXEC x", "550"),
        ("XYZZY", "502"),
    ] {
        let command = command.replace("STOR hello", "STOR ../hello");
        // RETR without a file is refused before the data connection.
        let code = if code == "425" { "550" } else { code };
        assert!(f.ask(&command).starts_with(code), "{command}");
    }
    let mut up = f.passive();
    assert!(f.ask("STOR up.bin").starts_with("150"));
    up.write_all(&data(100_000)).unwrap();
    drop(up);
    assert!(f.reply().starts_with("226"));
    assert_eq!(
        fs::read(dir.path().join("sub/up.bin")).unwrap(),
        data(100_000)
    );
    let mut up = f.passive();
    assert!(f.ask("STOR huge.bin").starts_with("150"));
    let _ = up.write_all(&vec![0; 300_000]);
    drop(up);
    assert!(f.reply().starts_with("552"));
    assert!(!dir.path().join("sub/huge.bin").exists());
    // Active mode back to the client itself.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let [high, low] = listener.local_addr().unwrap().port().to_be_bytes();
    assert!(f
        .ask(&format!("PORT 127,0,0,1,{high},{low}"))
        .starts_with("200"));
    assert!(f.ask("RETR /hello.txt").starts_with("150"));
    let mut all = String::new();
    listener
        .accept()
        .unwrap()
        .0
        .read_to_string(&mut all)
        .unwrap();
    assert_eq!(all, "hello world");
    assert!(f.reply().starts_with("226"));
    f.control.write_all(b"\xff\xf4\xff\xf2ABOR\r\n").unwrap();
    assert!(f.reply().starts_with("226"));
    assert!(f.ask("QUIT").starts_with("221"));
}

struct Tftp {
    socket: UdpSocket,
    server: SocketAddr,
}
impl Tftp {
    fn new(server: SocketAddr, request: &[u8]) -> Self {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(60)))
            .unwrap();
        socket.send_to(request, server).unwrap();
        Self { socket, server }
    }
    /// Opcode, number and data.
    fn next(&mut self) -> (u8, u16, Vec<u8>) {
        let mut b = vec![0; 70_000];
        let (n, from) = self.socket.recv_from(&mut b).unwrap();
        self.server = from;
        let number = u16::from_be_bytes([b[2], b[3]]);
        let body = if b[1] == 6 { &b[2..n] } else { &b[4..n] };
        (b[1], number, body.to_vec())
    }
    fn quiet(&self, time: Duration) -> bool {
        self.socket.set_read_timeout(Some(time)).unwrap();
        let quiet = self.socket.recv_from(&mut [0; 2048]).is_err();
        self.socket
            .set_read_timeout(Some(Duration::from_secs(60)))
            .unwrap();
        quiet
    }
    fn ack(&self, n: u16) {
        let [a, b] = n.to_be_bytes();
        self.socket.send_to(&[0, 4, a, b], self.server).unwrap();
    }
    fn data(&self, n: u16, body: &[u8]) {
        let [a, b] = n.to_be_bytes();
        let mut p = vec![0, 3, a, b];
        p.extend(body);
        self.socket.send_to(&p, self.server).unwrap();
    }
}

#[test]
fn tftp_read_survives_loss_without_doubling() {
    let dir = sample();
    let r = run(Service::Tftp, dir.path(), RULES, None);
    fs::write(dir.path().join("fw"), data(1300)).unwrap();
    let mut t = Tftp::new(r.address, b"\0\x01/fw\0octet\0");
    let (op, n, first) = t.next();
    assert_eq!((op, n, first.len()), (3, 1, 512));
    assert_ne!(t.server, r.address, "a transfer has its own port");
    // No answer: the block comes again.
    assert_eq!(t.next(), (3, 1, first.clone()));
    // Both blocks get an answer. The second answer must not send block 2 twice.
    t.ack(1);
    t.ack(1);
    let (_, n, second) = t.next();
    assert_eq!(n, 2);
    assert!(t.quiet(Duration::from_millis(400)), "sorcerer's apprentice");
    // Another program cannot take part.
    let stranger = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    stranger.send_to(&[0, 4, 0, 2], t.server).unwrap();
    assert!(t.quiet(Duration::from_millis(200)));
    t.ack(2);
    let (_, n, third) = t.next();
    assert_eq!((n, third.len()), (3, 1300 - 1024));
    t.ack(3);
    assert_eq!([first, second, third].concat(), data(1300));
    wait("end", || r.shared.active.load(Relaxed) == 0);
    assert_eq!(r.shared.sent.load(Relaxed), 1300);
    // Refusals.
    for (name, code) in [
        ("../fw", 1),
        ("C:\\x", 1),
        ("NUL", 1),
        ("fw::$DATA", 1),
        ("", 1),
    ] {
        let q = [b"\0\x01", name.as_bytes(), b"\0octet\0"].concat();
        let (op, n, _) = Tftp::new(r.address, &q).next();
        assert_eq!((op, n), (5, code), "{name}");
    }
}

#[test]
fn tftp_windows_and_options() {
    let dir = sample();
    let r = run(Service::Tftp, dir.path(), RULES, None);
    fs::write(dir.path().join("fw"), data(8000)).unwrap();
    let q = [
        &b"\0\x01fw\0octet\0"[..],
        b"blksize\x001000\0windowsize\x004\0tsize\x000\0timeout\x001\0odd\x001\0",
    ]
    .concat();
    let mut t = Tftp::new(r.address, &q);
    let (op, _, options) = t.next();
    assert_eq!(op, 6);
    assert_eq!(
        options,
        b"blksize\x001000\0windowsize\x004\0tsize\x008000\0timeout\x001\0"
    );
    t.ack(0);
    let mut all = Vec::new();
    for want in 1..=4 {
        let (_, n, body) = t.next();
        assert_eq!(n, want);
        if n <= 2 {
            all.extend(body)
        }
    }
    // Block 3 was lost: the client confirms 2 and gets 3 to 6.
    t.ack(2);
    for want in 3..=6 {
        let (_, n, body) = t.next();
        assert_eq!(n, want);
        all.extend(body);
    }
    t.ack(6);
    // 8000 bytes in blocks of 1000 end with an empty block 9.
    for want in 7..=9 {
        let (_, n, body) = t.next();
        assert_eq!(n, want);
        all.extend(body);
    }
    t.ack(9);
    assert_eq!(all, data(8000));
}

#[test]
fn tftp_uploads() {
    let dir = sample();
    let r = run(Service::Tftp, dir.path(), RULES, None);
    let mut t = Tftp::new(r.address, b"\0\x02up.bin\0octet\0");
    assert_eq!(t.next().1, 0);
    t.data(1, &data(512));
    assert_eq!(t.next().1, 1);
    // The confirmation was lost, so the client repeats the block.
    t.data(1, &data(512));
    assert_eq!(t.next().1, 1);
    assert!(!dir.path().join("up.bin").exists());
    t.data(2, b"end");
    assert_eq!(t.next().1, 2);
    assert_eq!(
        fs::read(dir.path().join("up.bin")).unwrap(),
        [&data(512)[..], b"end"].concat()
    );
    t.data(2, b"end");
    assert_eq!(t.next().1, 2, "the last confirmation is repeated");
    let answer = |q: &[u8]| {
        let (op, n, _) = Tftp::new(r.address, q).next();
        (op, n)
    };
    assert_eq!(answer(b"\0\x02up.bin\0octet\0"), (5, 6));
    assert_eq!(answer(b"\0\x02big\0octet\0tsize\x00200001\0"), (5, 3));
    drop(r);
    let r = run(Service::Tftp, dir.path(), Rules::default(), None);
    let (op, n, _) = Tftp::new(r.address, b"\0\x02x\0octet\0").next();
    assert_eq!((op, n), (5, 2));
}

#[test]
fn tftp_stops_at_once_and_block_numbers_wrap() {
    let dir = sample();
    let r = run(Service::Tftp, dir.path(), RULES, None);
    // More than 65535 blocks of 8 bytes.
    let size = 65_600 * 8 + 3;
    fs::write(dir.path().join("fw"), data(size)).unwrap();
    let mut t = Tftp::new(
        r.address,
        b"\0\x01fw\0octet\0blksize\x008\0windowsize\x0064\0",
    );
    assert_eq!(t.next().0, 6);
    t.ack(0);
    let mut all: Vec<u8> = Vec::new();
    let mut expected = 1u16;
    let mut count = 0;
    loop {
        let (_, n, body) = t.next();
        if n != expected {
            continue;
        }
        expected = expected.wrapping_add(1);
        count += 1;
        all.extend(&body);
        if count == 64 || body.len() < 8 {
            t.ack(n);
            count = 0;
        }
        if body.len() < 8 {
            break;
        }
    }
    assert!(all == data(size), "content");
    let mut t = Tftp::new(r.address, b"\0\x01fw\0octet\0");
    assert_eq!(t.next().1, 1);
    let start = Instant::now();
    drop(r);
    assert!(start.elapsed() < Duration::from_millis(900));
    assert_eq!(t.next().0, 5, "the device hears about it");
}

#[test]
fn a_busy_port_gets_a_free_suggestion() {
    let dir = sample();
    let taken = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let plan = Plan {
        service: Service::Http,
        folder: dir.path().into(),
        rules: RULES,
        address: Ipv4Addr::LOCALHOST.into(),
        port: taken.local_addr().unwrap().port(),
        login: None,
        anonymous: false,
    };
    let f = start(plan, &egui::Context::default()).err().unwrap();
    assert!(f.text.contains("is used by another program"), "{}", f.text);
    let port = f.suggestion.unwrap();
    assert!(Service::Http.ports().contains(&port));
}

#[test]
fn this_computer_is_the_first_choice() {
    let all = interfaces();
    assert!(all[0].address.is_loopback());
    assert!(all[1..]
        .iter()
        .all(|i| !i.address.is_loopback() && !i.address.is_unspecified()));
    #[cfg(windows)]
    assert!(all.iter().all(|i| !i.name.is_empty()));
    assert!(Servers::default().chosen.address.is_loopback());
}

fn window(servers: Servers) -> Harness<'static, Servers> {
    let mut ready = false;
    let mut h = Harness::builder().with_size([900., 700.]).build_state(
        move |ctx, s: &mut Servers| {
            // Fonts count from the next frame on.
            if std::mem::replace(&mut ready, true) {
                s.show(ctx);
            } else {
                signalmast_core::testing::fonts(ctx);
                ctx.request_repaint();
            }
        },
        servers,
    );
    h.run();
    h
}
fn until(h: &mut Harness<'static, Servers>, label: &str) {
    let start = Instant::now();
    while h.query_by_label(label).is_none() {
        assert!(start.elapsed() < Duration::from_secs(60), "{label}");
        thread::sleep(Duration::from_millis(10));
        h.step();
    }
}

#[test]
fn the_window_starts_and_stops_a_server() {
    let dir = sample();
    let mut h = window(Servers {
        open: true,
        ..Default::default()
    });
    assert!(h
        .query_by_label("Only programs on this computer can connect.")
        .is_some());
    assert!(h.query_by_label("Replace existing files").is_none());
    h.get_by_label("Allow uploads").click();
    h.run();
    assert!(h.query_by_label("Replace existing files").is_some());
    h.get_by_label("HTTP").click();
    h.run();
    h.get_by_label("Start HTTP").click();
    until(&mut h, "Choose the folder to share, or enter its full path");
    let free = {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        l.local_addr().unwrap().port()
    };
    h.state_mut().folder = dir.path().to_string_lossy().into_owned();
    h.state_mut().http.port = free;
    h.get_by_label("Start HTTP").click();
    until(&mut h, "Stop HTTP");
    h.step();
    assert_eq!(h.state().active(), "HTTP");
    let url = format!("http://127.0.0.1:{free}/");
    assert!(h.query_by_label(&url).is_some());
    assert!(h.query_by_label("Copy password").is_some());
    let login = h.state().login.clone().unwrap();
    let at = h.state().http.running.as_ref().unwrap().address;
    assert!(get(at, "/hello.txt", "").0.contains(" 401 "));
    let code = basic(&format!("{}:{}", login.user, *login.password));
    let header = format!("Authorization: Basic {code}\r\n");
    assert_eq!(get(at, "/hello.txt", &header).1, b"hello world");
    wait("log", || {
        h.state().http.last.as_ref().unwrap().lines().len() >= 3
    });
    h.step();
    assert!(!h
        .state()
        .http
        .last
        .as_ref()
        .unwrap()
        .lines()
        .join("")
        .contains(&**login.password));
    h.get_by_label("Stop HTTP").click();
    h.step();
    h.run();
    assert_eq!(h.state().active(), "");
    assert!(h.query_by_label("Start HTTP").is_some());
    assert!(TcpStream::connect_timeout(&at, Duration::from_millis(300)).is_err());
}

#[test]
fn another_network_gets_a_plain_warning() {
    let mut h = window(Servers {
        open: true,
        chosen: Interface {
            name: "Office".into(),
            address: "192.0.2.7".parse().unwrap(),
        },
        ..Default::default()
    });
    // Nothing starts here: a public listener would make Windows ask the user.
    h.step();
    assert!(h
        .query_by_label_contains("Every device that can reach 192.0.2.7")
        .is_some());
    assert!(h
        .query_by_label_contains("Windows may ask once for firewall permission")
        .is_some());
    assert_eq!(h.state().active(), "");
}

fn basic(text: &str) -> String {
    const SET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in text.as_bytes().chunks(3) {
        let n = (0..3).fold(0u32, |n, i| n << 8 | u32::from(*c.get(i).unwrap_or(&0)));
        for i in 0..4 {
            out.push(if i <= c.len() {
                SET[(n >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}
