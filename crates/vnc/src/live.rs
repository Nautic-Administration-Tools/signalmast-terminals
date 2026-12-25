//! Tests with a real Xvnc, xterm and xclock from Cygwin. See `src/cygwin.rs`.
//! `SIGNALMAST_LAB_PYTHON` names a Python with the "cryptography" package for `vncsec.py`, and
//! `SIGNALMAST_LAB_OUT` a folder for pictures.
use super::{decode, security::Safety, *};
use crate::cygwin::{self, lab, path, program, Program};
use egui_kittest::{kittest::Queryable, Harness};
use std::{
    io::{BufRead, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
};

const COPY: i32 = 1;
const CURSOR: i32 = -239;

struct Xvnc {
    display: String,
    port: u16,
    folder: tempfile::TempDir,
    _server: Program,
    clients: Vec<Program>,
}
impl Xvnc {
    fn start(args: &[&str]) -> Self {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        Self::on(port, args)
    }
    fn on(port: u16, args: &[&str]) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let next = NEXT.fetch_add(1, Ordering::Relaxed) as u32;
        let number = 200 + (std::process::id() % 3000) * 10 + next;
        let folder = tempfile::tempdir().unwrap();
        let log = std::fs::File::create(folder.path().join("xvnc.log")).unwrap();
        let display = format!(":{number}");
        let server = program("Xvnc")
            .arg(&display)
            .args(["-localhost", "-nolisten", "tcp", "-geometry", "800x600"])
            .args(["-rfbport", &port.to_string()])
            .args(args)
            .stderr(log)
            .spawn()
            .unwrap();
        let socket = cygwin::root().join(format!("tmp/.X11-unix/X{number}"));
        let end = Instant::now() + Duration::from_secs(30);
        while !socket.exists() {
            let log = std::fs::read_to_string(folder.path().join("xvnc.log")).unwrap();
            assert!(Instant::now() < end, "Xvnc did not start: {log}");
            thread::sleep(Duration::from_millis(100));
        }
        thread::sleep(Duration::from_millis(500));
        Self {
            display,
            port,
            folder,
            _server: Program(server),
            clients: vec![],
        }
    }
    fn client(&mut self, name: &str, args: &[&str]) {
        let child = program(name)
            .args(args)
            .env("DISPLAY", &self.display)
            .current_dir(self.folder.path())
            .spawn()
            .unwrap();
        self.clients.push(Program(child));
    }
    /// An xterm with a shell in the folder of this server, and a clock.
    fn desktop(&mut self) {
        let shell = "PS1='$ ' exec /bin/bash --norc --noprofile -i";
        self.client(
            "xterm",
            &[
                "-geometry",
                "80x30+20+20",
                "-xrm",
                "XTerm*disallowedWindowOps: 1",
                "-xrm",
                "XTerm*cursorBlink: false",
                "-u8",
                "-e",
                "/bin/bash",
                "-c",
                shell,
            ],
        );
        self.client("xclock", &["-geometry", "150x150+600+20"]);
        // Keys go to the window under the mouse, so wait for the prompt and the clock.
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            let screen = self.dump();
            let white = |x, y| screen.get_pixel(x, y).0 == [255; 3];
            let prompt = (38..48).any(|x| (50..62).any(|y| !white(x, y)));
            if white(300, 300) && white(605, 25) && prompt {
                return;
            }
            assert!(Instant::now() < end, "xterm did not start");
            thread::sleep(Duration::from_millis(300));
        }
    }
    /// What the X server itself has on its screen.
    fn dump(&self) -> image::RgbImage {
        let file = self.folder.path().join("screen.png");
        let ok = program("python3.9")
            .args([&path(&lab("xgrab.py")), &self.display, &path(&file)])
            .status()
            .unwrap();
        assert!(ok.success());
        image::open(&file).unwrap().into_rgb8()
    }
    fn file(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.folder.path().join(name)).ok()
    }
}

fn viewer(port: u16, user: &str, password: &str) -> Harness<'static, Vnc> {
    viewer_with(port, user, password, &decode::ENCODINGS)
}
fn viewer_with(
    port: u16,
    user: &str,
    password: &str,
    encodings: &'static [i32],
) -> Harness<'static, Vnc> {
    let p = Profile {
        name: "Lab".into(),
        host: "127.0.0.1".into(),
        port,
        user: user.into(),
        ..Default::default()
    };
    let mut v = Vnc::new(&p, Zeroizing::new(password.into()));
    // The first frame connects.
    v.target.encodings = encodings;
    Harness::builder()
        .with_size([1000., 720.])
        .build_ui_state(|ui, v: &mut Vnc| v.show(ui), v)
}
#[track_caller]
fn until(h: &mut Harness<Vnc>, what: &str, mut done: impl FnMut(&Harness<Vnc>) -> bool) {
    let end = Instant::now() + Duration::from_secs(40);
    while !done(h) {
        let state = h.state().state();
        if Instant::now() > end {
            save(&picture(h), "failed.png");
            panic!("{what}: {state:?}");
        }
        thread::sleep(Duration::from_millis(15));
        h.step();
    }
    h.step();
}
fn connected(h: &mut Harness<Vnc>) {
    until(h, "connection", |h| {
        let state = h.state().state();
        assert!(!matches!(state, State::Failed(_)), "{state:?}");
        state == State::Connected
    });
}
/// Accept the certificate or key and wait for the connection.
fn trust(h: &mut Harness<Vnc>) -> Question {
    until(h, "question", |h| {
        matches!(h.state().state(), State::Trust(_))
    });
    let State::Trust(question) = h.state().state() else {
        unreachable!()
    };
    h.get_by_label("Trust and connect").click();
    h.step();
    connected(h);
    question
}
fn shared(h: &Harness<Vnc>) -> Arc<rfb::Shared> {
    h.state().session.as_ref().unwrap().shared.clone()
}
fn safety(h: &Harness<Vnc>) -> Safety {
    lock(&shared(h).safety).clone().unwrap()
}
fn picture(h: &Harness<Vnc>) -> image::RgbImage {
    let shared = shared(h);
    let s = lock(&shared.screen);
    image::RgbImage::from_raw(s.w as u32, s.h as u32, s.rgb()).unwrap()
}
/// Average difference per color value.
fn difference(a: &image::RgbImage, b: &image::RgbImage) -> f64 {
    if a.dimensions() != b.dimensions() {
        return 255.;
    }
    let sum: u64 = a
        .iter()
        .zip(b.iter())
        .map(|(a, b)| a.abs_diff(*b) as u64)
        .sum();
    sum as f64 / a.len() as f64
}
/// Wait until the viewer shows what the server shows.
fn same(h: &mut Harness<Vnc>, x: &Xvnc, limit: f64) -> f64 {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        for _ in 0..40 {
            thread::sleep(Duration::from_millis(15));
            h.step();
        }
        let (server, client) = (x.dump(), picture(h));
        let found = difference(&server, &client);
        if found <= limit {
            return found;
        }
        if Instant::now() > end {
            save(&server, "server.png");
            save(&client, "client.png");
            panic!("the pictures differ by {found}");
        }
    }
}
fn save(image: &image::RgbImage, name: &str) {
    if let Some(folder) = std::env::var_os("SIGNALMAST_LAB_OUT") {
        image.save(PathBuf::from(folder).join(name)).unwrap();
    }
}
/// Move the mouse to a pixel of the remote screen and press a button there.
fn click(h: &mut Harness<Vnc>, x: f32, y: f32) {
    let b = h.get_by_label("Remote screen").raw_bounds().unwrap();
    let (w, tall) = ((b.x1 - b.x0) as f32, (b.y1 - b.y0) as f32);
    let [sw, sh] = h.state().picture.size.map(|n| n as f32);
    let scale = (w / sw).min(tall / sh);
    let pos = egui::pos2(
        b.x0 as f32 + (w - sw * scale) / 2. + x * scale,
        b.y0 as f32 + (tall - sh * scale) / 2. + y * scale,
    );
    h.input_mut().events.push(Event::PointerMoved(pos));
    h.step();
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.step();
    }
}
/// The space for the remote screen.
fn room(h: &Harness<Vnc>) -> [usize; 2] {
    let b = h.get_by_label("Remote screen").raw_bounds().unwrap();
    [(b.x1 - b.x0) as usize, (b.y1 - b.y0) as usize]
}
fn type_line(h: &mut Harness<Vnc>, text: &str) {
    for c in text.chars() {
        h.input_mut().events.push(Event::Text(c.into()));
        h.step();
    }
    for pressed in [true, false] {
        h.input_mut().events.push(Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Default::default(),
        });
        h.step();
    }
}

#[test]
#[ignore = "requires SIGNALMAST_CYGWIN"]
fn live_vnc_encodings_match_the_server() {
    let mut x = Xvnc::start(&["-SecurityTypes", "None"]);
    x.desktop();
    // One encoding each. Raw stays out of the list to see that it is not used instead.
    const LISTS: [(&str, i32, &[i32]); 5] = [
        ("Tight", 7, &[COPY, 7, CURSOR, -308, -223]),
        ("ZRLE", 16, &[COPY, 16, CURSOR, -308, -223]),
        ("Hextile", 5, &[COPY, 5, CURSOR, -308, -223]),
        ("RRE", 2, &[COPY, 2, CURSOR, -308, -223]),
        ("Raw", 0, &[COPY, 0, CURSOR, -308, -223]),
    ];
    for (i, (name, encoding, list)) in LISTS.into_iter().enumerate() {
        let mut h = viewer_with(x.port, "", "", list);
        connected(&mut h);
        assert!(matches!(safety(&h), Safety::Open(_)));
        // Until this viewer moves the mouse, the server draws the pointer into the picture.
        click(&mut h, 200. + 9. * i as f32, 200.);
        same(&mut h, &x, 0.);
        // xterm hides the pointer from the first key until the mouse moves.
        let pointer = lock(&shared(&h).screen).cursor.is_some();
        assert!(pointer, "no pointer");
        type_line(&mut h, "clear; seq 1 40; printf '\\033[4%dm  %d  ' 1 2 3 4 5 6; echo; ls /bin | head -200 | column");
        same(&mut h, &x, 0.);
        type_line(
            &mut h,
            "printf '\\033[0m'; for i in $(seq 1 25); do echo $i; sleep .03; done",
        );
        same(&mut h, &x, 0.);
        let shared = shared(&h);
        let s = lock(&shared.screen);
        println!("{name}: identical, encodings {:?}", s.used);
        assert!(s.used.contains(&encoding), "{name} was not used");
        assert!(s.used.contains(&COPY), "scrolling gives no CopyRect");
    }
    // The normal list uses JPEG, which loses a little.
    let mut h = viewer(x.port, "", "");
    connected(&mut h);
    click(&mut h, 200., 200.);
    let found = same(&mut h, &x, 2.);
    println!("default list: average difference {found:.3}");
    save(&picture(&h), "vnc.png");
}

#[test]
#[ignore = "requires SIGNALMAST_CYGWIN"]
fn live_vnc_keys_clipboard_and_size() {
    let mut x = Xvnc::start(&["-SecurityTypes", "None"]);
    x.desktop();
    let mut h = viewer(x.port, "", "");
    connected(&mut h);
    click(&mut h, 200., 200.);
    let text = "echo 'Typed: aZ09 ~!@#%^&*()_+{}|:<>? \u{e9}\u{20ac}' > typed.txt";
    type_line(&mut h, text);
    until(&mut h, "typed text", |_| {
        x.file("typed.txt").is_some_and(|t| t.ends_with('\n'))
    });
    assert_eq!(
        x.file("typed.txt").unwrap(),
        "Typed: aZ09 ~!@#%^&*()_+{}|:<>? \u{e9}\u{20ac}\n"
    );

    // Server to viewer: xterm takes the clipboard (OSC 52).
    type_line(
        &mut h,
        "printf '\\033]52;c;%s\\007' $(printf 'Gr\\303\\274\\303\\237e' | base64)",
    );
    until(&mut h, "clipboard from the server", |h| {
        *h.state().clipboard == "Gr\u{fc}\u{df}e"
    });
    // Viewer to server: xterm asks for the clipboard and the shell saves the answer.
    h.state_mut().send_clipboard("caf\u{e9} 42".into());
    type_line(&mut h, "stty -echo; printf '\\033]52;c;?\\007'; IFS= read -r -t 5 -d $'\\007' a || IFS= read -r -t 5 -d '\\' a; stty echo; printf %s \"${a##*;}\" | tr -d '\\033' | base64 -d > clip.txt; echo > done.txt");
    until(&mut h, "clipboard on the server", |_| {
        x.file("done.txt").is_some()
    });
    assert_eq!(x.file("clip.txt").unwrap(), "caf\u{e9} 42");

    // The remote screen follows the size of the tab.
    assert_eq!(h.state().picture.size, [800, 600]);
    h.get_by_label("Match tab").click();
    until(&mut h, "new size", |h| h.state().picture.size != [800, 600]);
    assert_eq!(h.state().picture.size, room(&h));
    same(&mut h, &x, 2.);
    println!("size {:?}", h.state().picture.size);
    h.set_size(egui::vec2(700., 500.));
    until(&mut h, "smaller size", |h| {
        h.state().picture.size == room(h) && room(h)[0] < 710
    });
    same(&mut h, &x, 2.);
    save(&picture(&h), "vnc-small.png");

    let x = Xvnc::start(&["-SecurityTypes", "None", "-AcceptSetDesktopSize=0"]);
    let mut h = viewer(x.port, "", "");
    connected(&mut h);
    until(&mut h, "layout", |h| h.state().picture.resizable);
    h.get_by_label("Match tab").click();
    until(&mut h, "refusal", |h| {
        h.query_by_label_contains("did not change its screen size")
            .is_some()
    });
    assert!(!h.state().follow);
}

fn certificate(folder: &Path, name: &str) -> [String; 2] {
    let file = |end: &str| folder.join(format!("{name}.{end}"));
    let (cert, key) = (file("crt"), file("key"));
    let done = program("openssl")
        .args([
            "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "30",
        ])
        .args(["-subj", "/CN=lab.example.org", "-keyout", &path(&key)])
        .args(["-out", &path(&cert)])
        .status()
        .unwrap();
    assert!(done.success());
    [path(&cert), path(&key)]
}

#[test]
#[ignore = "requires SIGNALMAST_CYGWIN"]
fn live_vnc_security_types() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("passwd");
    let mut make = program("vncpasswd")
        .arg("-f")
        .stdin(Stdio::piped())
        .stdout(std::fs::File::create(&file).unwrap())
        .spawn()
        .unwrap();
    make.stdin.take().unwrap().write_all(b"lab-pass\n").unwrap();
    assert!(make.wait().unwrap().success());
    let passwd = path(&file);
    let [cert, key] = certificate(folder.path(), "one");
    let [cert2, key2] = certificate(folder.path(), "two");
    fn with<'a>(kind: &'a str, passwd: &'a str, cert: &'a str, key: &'a str) -> Vec<&'a str> {
        vec![
            "-SecurityTypes",
            kind,
            "-rfbauth",
            passwd,
            "-X509Cert",
            cert,
            "-X509Key",
            key,
        ]
    }

    // VncAuth: a wrong password, then the right one in the form.
    let x = Xvnc::start(&with("VncAuth", &passwd, &cert, &key));
    let mut h = viewer(x.port, "", "wrong");
    until(
        &mut h,
        "question",
        |h| matches!(h.state().state(), State::Login(n) if !n.reason.is_empty() && n.eight),
    );
    *h.state_mut().entry = "lab-pass".into();
    h.step();
    h.get_by_label("Connect").click();
    h.step();
    connected(&mut h);
    assert!(matches!(safety(&h), Safety::Open(_)));
    same(&mut h, &x, 0.);
    println!("VncAuth: connected");

    // Encryption is chosen although VncAuth stands first.
    for kind in ["X509None", "VncAuth,TLSVnc,X509Vnc"] {
        let mut x = Xvnc::start(&with(kind, &passwd, &cert, &key));
        x.desktop();
        let mut h = viewer(x.port, "", "lab-pass");
        let question = trust(&mut h);
        assert!(!question.changed);
        assert!(matches!(safety(&h), Safety::Encrypted(_)));
        assert!(h.query_by_label("Encrypted").is_some());
        let found = same(&mut h, &x, 2.);
        click(&mut h, 200., 200.);
        type_line(&mut h, "seq 1 200; echo done > tls.txt");
        until(&mut h, "typed text", |_| x.file("tls.txt").is_some());
        same(&mut h, &x, 2.);
        println!("{kind}: {:?}, {found:.3}, {}", safety(&h), question.text);
        println!("{}", question.fingerprint.unwrap());
        if kind == "X509None" {
            continue;
        }
        // The same port with another certificate.
        let port = x.port;
        drop(x);
        until(&mut h, "end", |h| {
            matches!(h.state().state(), State::Failed(_))
        });
        let _x = Xvnc::on(port, &with("X509Vnc", &passwd, &cert2, &key2));
        h.get_by_label("Connect again").click();
        h.step();
        until(
            &mut h,
            "warning",
            |h| matches!(h.state().state(), State::Trust(q) if q.changed && q.before.is_some()),
        );
        assert!(h.query_by_label_contains("has changed").is_some());
        println!("another certificate: warned");
    }

    // Only anonymous TLS: the text says what to change.
    let x = Xvnc::start(&with("TLSVnc", &passwd, &cert, &key));
    let mut h = viewer(x.port, "", "lab-pass");
    until(&mut h, "refusal", |h| {
        matches!(h.state().state(), State::Failed(_))
    });
    let State::Failed(text) = h.state().state() else {
        unreachable!()
    };
    println!("TLSVnc: {text}");
    assert!(text.contains("X509Vnc"));
    // The default of this server: anonymous TLS or VncAuth.
    let x = Xvnc::start(&with("TLSVnc,VncAuth", &passwd, &cert, &key));
    let mut h = viewer(x.port, "", "lab-pass");
    connected(&mut h);
    assert!(matches!(safety(&h), Safety::Open(why) if why.contains("certificate")));
    println!("TLSVnc,VncAuth: VncAuth with a hint");
}

/// This server is a script of this project, not server software. It uses OpenSSL.
#[test]
#[ignore = "requires SIGNALMAST_CYGWIN and SIGNALMAST_LAB_PYTHON"]
fn live_vnc_script_rsa_apple_and_clipboard() {
    let folder = tempfile::tempdir().unwrap();
    certificate(folder.path(), "one");
    for kind in [5, 6, 129, 130, 30, 262] {
        let mut c = Command::new(std::env::var_os("SIGNALMAST_LAB_PYTHON").unwrap());
        c.arg("-I")
            .arg(lab("vncsec.py"))
            .arg(kind.to_string())
            .arg(folder.path().join("one.crt"))
            .arg(folder.path().join("one.key"));
        let (_server, mut out, line) = cygwin::listening(c);
        let port: serde_json::Value = serde_json::from_str(&line).unwrap();
        let events = Arc::new(Mutex::new(String::new()));
        let log = events.clone();
        thread::spawn(move || {
            let mut line = String::new();
            while out.read_line(&mut line).is_ok_and(|n| n > 0) {
                lock(&log).push_str(&line);
                line.clear();
            }
        });
        let port = port["port"].as_u64().unwrap() as u16;
        let mut h = viewer(port, "lab", "secret-12345");
        if kind == 30 {
            connected(&mut h);
        } else {
            trust(&mut h);
        }
        match kind {
            5 | 129 | 262 => assert!(matches!(safety(&h), Safety::Encrypted(_))),
            _ => assert!(matches!(safety(&h), Safety::Login(_))),
        }
        until(&mut h, "picture", |h| {
            picture(h).get_pixel(319, 199).0 == [254, 253, 128]
        });
        // Both directions of the clipboard.
        until(&mut h, "capabilities", |_| {
            lock(&events).contains("0x1f000001")
        });
        click(&mut h, 100., 100.);
        until(&mut h, "clipboard", |h| {
            *h.state().clipboard == "Gr\u{fc}\u{df}e \u{20ac} \u{65e5}\u{672c}\nline two"
        });
        h.state_mut()
            .send_clipboard("\u{20ac} 5\nzw\u{f6}lf \u{1f600}".into());
        until(&mut h, "text", |_| lock(&events).contains("\"text\""));
        let events = lock(&events).clone();
        assert!(
            events.contains(r#""\u20ac 5\r\nzw\u00f6lf \ud83d\ude00""#),
            "{events}"
        );
        assert!(!events.contains("error"), "{events}");
        println!("type {kind}: {:?}", safety(&h));

        let mut h = viewer(port, "lab", "wrong");
        if kind != 30 {
            until(&mut h, "question", |h| {
                matches!(h.state().state(), State::Trust(_))
                    || matches!(h.state().state(), State::Login(_))
            });
            if matches!(h.state().state(), State::Trust(_)) {
                h.get_by_label("Trust and connect").click();
                h.step();
            }
        }
        until(
            &mut h,
            "refusal",
            |h| matches!(h.state().state(), State::Login(n) if n.user && n.reason.contains("wrong")),
        );
    }
}
