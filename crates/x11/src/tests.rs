//! Checks with a small X client, and live checks with real programs. The live ones need
//! SIGNALMAST_X11_BASH, the path of a Cygwin bash.exe with X programs beside it.
use super::{model::*, region::Rect, server::*, wire::*};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::{mpsc, Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Seen {
    pub windows: BTreeMap<u32, (SharedFrame, String, Rect, Style)>,
    shapes: BTreeMap<u32, Vec<Rect>>,
    log: Vec<String>,
    look: Option<Look>,
    pub clipboard: Option<String>,
}
pub(super) struct Fake(pub Arc<Mutex<Seen>>);
impl Host for Fake {
    fn run(&mut self, cmd: Cmd) {
        let mut s = lock(&self.0);
        match cmd {
            Cmd::Open {
                id,
                frame,
                title,
                style,
                area,
                ..
            } => {
                s.log
                    .push(format!("open {id:x} {title} {area:?} {style:?}"));
                s.windows.insert(id, (frame, title, area, style));
            }
            Cmd::Close(id) => {
                s.log.push(format!("close {id:x}"));
                s.windows.remove(&id);
            }
            Cmd::Title(id, t) => {
                if let Some(w) = s.windows.get_mut(&id) {
                    w.1 = t
                }
            }
            Cmd::Place(id, r) => {
                if let Some(w) = s.windows.get_mut(&id) {
                    w.2 = r
                }
            }
            Cmd::Shape(id, r) => {
                s.shapes.insert(id, r.unwrap_or_default());
            }
            Cmd::Look(l) => s.look = Some(l),
            Cmd::Clipboard(t) => s.clipboard = Some(t),
            Cmd::Raise(id) => s.log.push(format!("raise {id:x}")),
            Cmd::Drag(id, d) => s.log.push(format!("drag {id:x} {d}")),
            Cmd::Show(id, d) => s.log.push(format!("show {id:x} {d:?}")),
            Cmd::Activate(id) => s.log.push(format!("activate {id:x}")),
            _ => {}
        }
    }
}
pub(super) struct Bench {
    pub run: Running,
    pub seen: Arc<Mutex<Seen>>,
    port: u16,
    cookie: Vec<u8>,
}
pub(super) fn bench(rooted: bool) -> Bench {
    bench_with(rooted, false)
}
fn bench_with(rooted: bool, real: bool) -> Bench {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut cookie = vec![0; 16];
    getrandom::fill(&mut cookie).unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let host = Fake(seen.clone());
    let channel = mpsc::channel();
    #[cfg(windows)]
    let (screen, to) = (super::native::screen(), channel.0.clone());
    #[cfg(windows)]
    let (monitors, size) = if real {
        (screen.monitors, screen.size)
    } else {
        (vec![], (1280, 800))
    };
    #[cfg(not(windows))]
    let (monitors, size) = (vec![], (1280, 800));
    let run = start(
        listener,
        Config {
            cookie: cookie.clone(),
            peer: Ipv4Addr::LOCALHOST.into(),
            rooted,
            size,
            dpi: 96,
            monitors,
            primary: false,
        },
        channel,
        move || {
            #[cfg(windows)]
            if real {
                return Box::new(super::native::open(to, "Test".into(), screen.origin));
            }
            let _ = real;
            Box::new(host)
        },
    )
    .unwrap();
    Bench {
        run,
        seen,
        port,
        cookie,
    }
}
impl Bench {
    /// The newest normal window.
    fn top(&self) -> u32 {
        let s = lock(&self.seen);
        let popup = s.windows.iter().rev().find(|w| w.1 .3.popup);
        let any = s.windows.iter().next_back();
        popup.or(any).map_or(0, |w| *w.0)
    }
    fn save(&self, dir: &std::path::Path, name: &str) {
        let save = |f: &SharedFrame, path: std::path::PathBuf| {
            let f = lock(f);
            if f.w == 0 {
                return;
            }
            let rgb: Vec<u8> = f
                .data
                .iter()
                .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8])
                .collect();
            image::save_buffer(
                path,
                &rgb,
                f.w as u32,
                f.h as u32,
                image::ExtendedColorType::Rgb8,
            )
            .unwrap()
        };
        save(&self.run.frame, dir.join(format!("{name}.png")));
        for (id, w) in &lock(&self.seen).windows {
            save(&w.0, dir.join(format!("{name}-{id:x}.png")))
        }
    }
    fn key(&self, k: u8) {
        self.run.send(Input::Key(k, true));
        self.run.send(Input::Key(k, false))
    }
    fn write(&self, text: &str) {
        let k = super::keymap::Keymap::default();
        for c in text.chars() {
            let c = if c == '\n' { 0xff0d } else { c as u32 };
            let (code, level) = k.find(c, false).unwrap();
            if level == 1 {
                self.run.send(Input::Key(50, true))
            }
            self.key(code);
            if level == 1 {
                self.run.send(Input::Key(50, false))
            }
        }
    }
    fn click(&self, w: u32, x: i32, y: i32, b: u8) {
        self.run.send(Input::Motion(w, x, y));
        self.run.send(Input::Button(b, true));
        self.run.send(Input::Button(b, false))
    }
}

/// Explore with real programs: SIGNALMAST_X11_SCRIPT has lines such as `run xterm`, `wait 2`,
/// `focus`, `type ls`, `key 36`, `click 10 20 1`, `move 10 20`, `size 300 200` and `shot name`.
#[test]
#[ignore = "requires Cygwin X programs, see the top of this file"]
fn x11_live_script() {
    let bash = std::env::var("SIGNALMAST_X11_BASH").unwrap();
    let script = std::env::var("SIGNALMAST_X11_SCRIPT").unwrap();
    let dir = std::path::PathBuf::from(std::env::var("SIGNALMAST_X11_OUT").unwrap());
    let set = |v: &str| std::env::var_os(v).is_some();
    let b = bench_with(set("SIGNALMAST_X11_ROOTED"), set("SIGNALMAST_X11_NATIVE"));
    let auth = dir.join("xauthority");
    std::fs::write(&auth, xauthority(&b.cookie)).unwrap();
    let mut kids = vec![];
    let command = |line: &str| {
        let mut c = std::process::Command::new(&bash);
        c.args(["-c", &format!("export PATH=/usr/bin; {line}")])
            .env("DISPLAY", format!("127.0.0.1:{}.0", b.port as i32 - 6000))
            .env("XAUTHORITY", &auth)
            .env("NO_AT_BRIDGE", "1")
            .env("LANG", "C.UTF-8");
        c
    };
    let mut target = 0;
    for line in script.lines() {
        let line = line.trim();
        let (op, rest) = line.split_once(' ').unwrap_or((line, ""));
        let n: Vec<i32> = rest.split(' ').filter_map(|v| v.parse().ok()).collect();
        let win = || if target == 0 { b.top() } else { target };
        match op {
            "run" => {
                let log =
                    std::fs::File::create(dir.join(format!("log{}.txt", kids.len()))).unwrap();
                kids.push(
                    command(rest)
                        .stdout(log.try_clone().unwrap())
                        .stderr(log)
                        .spawn()
                        .unwrap(),
                )
            }
            "do" => {
                let start = Instant::now();
                let out = command(rest).output().unwrap();
                println!(
                    "{}{}[{:?}, {:.1} s]",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr),
                    out.status.code(),
                    start.elapsed().as_secs_f32()
                )
            }
            "wait" => std::thread::sleep(Duration::from_secs_f32(rest.parse().unwrap())),
            "target" => {
                target = lock(&b.seen)
                    .windows
                    .iter()
                    .find(|w| w.1 .1.contains(rest))
                    .map_or(0, |w| *w.0)
            }
            "focus" => b.run.send(Input::Focus(win())),
            "blur" => b.run.send(Input::Focus(0)),
            "type" => b.write(&rest.replace("\\n", "\n")),
            "key" => b.key(n[0] as u8),
            "hold" => b.run.send(Input::Key(n[0] as u8, true)),
            "let" => b.run.send(Input::Key(n[0] as u8, false)),
            "down" => b.run.send(Input::Button(n[0] as u8, true)),
            "up" => b.run.send(Input::Button(n[0] as u8, false)),
            "move" => b.run.send(Input::Motion(win(), n[0], n[1])),
            "click" => b.click(win(), n[0], n[1], n[2] as u8),
            "clip" => b.run.send(Input::Clipboard(Some(rest.into()))),
            "close" => b.run.send(Input::Close(win())),
            "size" => {
                let id = win();
                let r = lock(&b.seen).windows[&id].2;
                let r = Rect::new(r.x1, r.y1, n[0], n[1]);
                b.run.send(Input::Placed(id, r))
            }
            "shot" => b.save(&dir, rest),
            "list" => {
                let s = lock(&b.seen);
                s.log.iter().for_each(|l| println!("{l}"));
                println!("clipboard {:?} look {:?}", s.clipboard, s.look)
            }
            #[cfg(windows)]
            _ if op.starts_with("n:") => native(&dir, &op[2..], rest, &n),
            _ => panic!("{line}"),
        }
    }
    println!("ended: {}", lock(&b.run.status).ended);
    drop(b);
    std::thread::sleep(Duration::from_millis(500));
    for mut k in kids {
        let _ = k.kill();
        let _ = k.wait();
    }
}
/// Operations on real windows: `n:shot name`, `n:key 30 .. `, `n:move x y`, `n:down`, `n:up`,
/// `n:size w h`, `n:focus`, `n:blur`, `n:close`. They go to the newest window, or to the one
/// that `n:window text` picked.
#[cfg(windows)]
fn native(dir: &std::path::Path, op: &str, rest: &str, n: &[i32]) {
    use super::native::probe::*;
    thread_local!(static AT: std::cell::RefCell<String> = Default::default());
    let all = windows();
    let want = AT.with(|a| a.borrow().clone());
    let Some(h) = all.iter().find(|w| w.1.contains(&want)).map(|w| w.0) else {
        return println!("no window {want:?} in {all:?}");
    };
    match op {
        "window" => AT.with(|a| *a.borrow_mut() = rest.into()),
        "list" => println!("{all:?}"),
        "shot" => save_windows(dir, rest),
        "key" => n.iter().for_each(|k| key(h, *k as u32)),
        "move" => mouse(h, n[0], n[1], None),
        "down" => mouse(h, n[0], n[1], Some(true)),
        "up" => mouse(h, n[0], n[1], Some(false)),
        "size" => size(h, n[0], n[1]),
        "focus" => focus(h, true),
        "blur" => focus(h, false),
        "close" => close(h),
        _ => panic!("{op}"),
    }
}
/// Pictures of all real windows of this process.
#[cfg(windows)]
pub fn save_windows(dir: &std::path::Path, name: &str) {
    use super::native::probe::*;
    for (i, w) in windows().iter().enumerate() {
        let (x, y, p) = capture(w.0);
        let rgb: Vec<u8> = p
            .iter()
            .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8])
            .collect();
        let path = dir.join(format!("{name}-{i}.png"));
        let kind = image::ExtendedColorType::Rgb8;
        image::save_buffer(path, &rgb, x as u32, y as u32, kind).unwrap()
    }
}
pub fn xauthority(cookie: &[u8]) -> Vec<u8> {
    let mut b = vec![0xff, 0xff];
    for part in [&b""[..], b"", b"MIT-MAGIC-COOKIE-1", cookie] {
        b.extend((part.len() as u16).to_be_bytes());
        b.extend(part)
    }
    b
}

/// A tiny X client in little endian order.
pub struct Client {
    s: TcpStream,
    base: u32,
    next: u32,
    pub seq: u16,
    pub events: Vec<Vec<u8>>,
}
fn hello(port: u16, cookie: &[u8]) -> TcpStream {
    let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut w = W {
        b: vec![],
        big: false,
    };
    w.u8(b'l')
        .u8(0)
        .u16(11)
        .u16(0)
        .u16(18)
        .u16(cookie.len() as u16);
    w.u16(0).padded(b"MIT-MAGIC-COOKIE-1").padded(cookie);
    s.write_all(&w.b).unwrap();
    s
}
impl Client {
    pub(super) fn new(b: &Bench) -> Self {
        Self::at(b.port, &b.cookie)
    }
    pub fn at(port: u16, cookie: &[u8]) -> Self {
        let mut s = hello(port, cookie);
        let mut head = [0; 8];
        s.read_exact(&mut head).unwrap();
        assert_eq!(head[0], 1);
        let mut rest = vec![0; u16::from_le_bytes([head[6], head[7]]) as usize * 4];
        s.read_exact(&mut rest).unwrap();
        let base = u32::from_le_bytes(rest[4..8].try_into().unwrap());
        Self {
            s,
            base,
            next: 0,
            seq: 0,
            events: vec![],
        }
    }
    pub fn id(&mut self) -> u32 {
        self.next += 1;
        self.base + self.next
    }
    pub fn ask(&mut self, op: u8, detail: u8, body: &[u32]) {
        let bytes: Vec<u8> = body.iter().flat_map(|v| v.to_le_bytes()).collect();
        self.ask_bytes(op, detail, &bytes)
    }
    pub fn ask_bytes(&mut self, op: u8, detail: u8, body: &[u8]) {
        let mut b = vec![op, detail];
        b.extend((1 + body.len().div_ceil(4) as u16).to_le_bytes());
        b.extend(body);
        b.resize(b.len().next_multiple_of(4), 0);
        self.s.write_all(&b).unwrap();
        self.seq = self.seq.wrapping_add(1);
    }
    /// The reply or error of the last request. Events are kept.
    pub fn reply(&mut self) -> Vec<u8> {
        let b = self.reply_or_error();
        assert_eq!(u16::from_le_bytes([b[2], b[3]]), self.seq, "{b:?}");
        b
    }
    /// The next reply or error of any request.
    pub fn reply_or_error(&mut self) -> Vec<u8> {
        loop {
            let mut b = vec![0; 32];
            self.s.read_exact(&mut b).unwrap();
            let long = b[0] == 1 || b[0] & 127 == 35;
            if long {
                let n = u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize * 4;
                b.resize(32 + n, 0);
                self.s.read_exact(&mut b[32..]).unwrap();
            }
            if b[0] > 1 {
                self.events.push(b);
                continue;
            }
            return b;
        }
    }
    /// Wait until the display handled everything.
    pub fn sync(&mut self) {
        self.ask(43, 0, &[]);
        assert_eq!(self.reply()[0], 1);
    }
    pub(super) fn window(&mut self, parent: u32, r: Rect, values: &[(u32, u32)]) -> u32 {
        let id = self.id();
        let mask = values.iter().fold(0, |m, v| m | v.0);
        let mut body = vec![
            id,
            parent,
            (r.x1 as u16 as u32) | ((r.y1 as u16 as u32) << 16),
            r.w() as u32 | ((r.h() as u32) << 16),
            1 << 16,
            0,
            mask,
        ];
        body.extend(values.iter().map(|v| v.1));
        self.ask(1, 0, &body);
        id
    }
    fn image(&mut self, d: u32, w: u32, h: u32) -> Vec<u32> {
        self.ask(73, 2, &[d, 0, w | (h << 16), !0]);
        let b = self.reply();
        assert_eq!(b[0], 1, "{b:?}");
        b[32..]
            .chunks(4)
            .map(|c| u32::from_le_bytes(c.try_into().unwrap()) & 0xffffff)
            .collect()
    }
}

#[test]
fn x11_wants_the_cookie() {
    let b = bench(false);
    for bad in [&[0; 16][..], &[], &b.cookie[..15]] {
        let mut s = hello(b.port, bad);
        let mut all = vec![];
        let _ = s.read_to_end(&mut all);
        assert_eq!(all.first(), Some(&0));
    }
    assert_eq!(lock(&b.run.status).clients, 0);
    Client::new(&b).sync();
}

#[test]
fn x11_draws_and_reports_windows() {
    let b = bench(false);
    let mut c = Client::new(&b);
    // CWBackPixel and CWEventMask with exposures and buttons.
    let w = c.window(
        ROOT,
        Rect::new(10, 20, 60, 40),
        &[(2, 0x112233), (0x800, 0x8004)],
    );
    let child = c.window(w, Rect::new(30, 10, 10, 10), &[(2, 0xff0000)]);
    c.ask_bytes(
        18,
        0,
        &[
            &w.to_le_bytes()[..],
            &39u32.to_le_bytes(),
            &31u32.to_le_bytes(),
            &[8, 0, 0, 0],
            &5u32.to_le_bytes(),
            b"Hello",
        ]
        .concat(),
    );
    c.ask(8, 0, &[child]);
    c.ask(8, 0, &[w]);
    let gc = c.id();
    c.ask(55, 0, &[gc, w, 4, 0x00ff00]);
    c.ask(70, 0, &[w, gc, 0, 20 | (5 << 16)]);
    let img = c.image(w, 60, 40);
    assert_eq!(
        (img[0], img[20], img[60 * 5]),
        (0x00ff00, 0x112233, 0x112233)
    );
    // GetImage without IncludeInferiors still shows what is on the screen.
    assert_eq!(img[60 * 12 + 35], 0xff0000);
    assert!(c.events.iter().any(|e| e[0] == 12));
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end && lock(&b.seen).windows.is_empty() {
        std::thread::sleep(Duration::from_millis(10))
    }
    {
        let s = lock(&b.seen);
        let shown = s.windows.get(&w).unwrap();
        assert_eq!(shown.1, "Hello");
        assert_eq!(lock(&shown.0).data[0] & 0xffffff, 0x00ff00);
    }
    c.events.clear();
    b.click(w, 5, 6, 1);
    for _ in 0..100 {
        c.sync();
        if !c.events.is_empty() {
            break;
        }
    }
    let e = &c.events[0];
    assert_eq!((e[0], e[1], e[24], e[26]), (4, 1, 5, 6));
    drop(c);
    for _ in 0..200 {
        std::thread::sleep(Duration::from_millis(10));
        if lock(&b.seen).windows.is_empty() {
            return;
        }
    }
    panic!("The window outlived its program");
}

/// GTK hides the pointer this way while the user types.
#[test]
fn x11_accepts_a_hot_spot_on_the_edge() {
    let b = bench(false);
    let mut c = Client::new(&b);
    let (map, cursor) = (c.id(), c.id());
    c.ask(53, 1, &[map, ROOT, 1 | (1 << 16)]);
    c.ask(93, 0, &[cursor, map, map, 0, 0, 0, 1 | (1 << 16)]);
    c.sync();
}

/// Random, wrong and truncated requests of every kind. The display must keep serving others.
#[test]
fn x11_survives_hostile_programs() {
    let rounds: u64 = std::env::var("SIGNALMAST_X11_FUZZ").map_or(12, |v| v.parse().unwrap());
    for rooted in [false, true] {
        let b = bench(rooted);
        let mut good = Client::new(&b);
        for round in 0..rounds {
            let mut seed = 0x9e37_79b9_7f4a_7c15u64.wrapping_mul(round + 1 + rooted as u64 * 1000);
            let mut rnd = move || {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed >> 20) as u32
            };
            let mut c = Client::new(&b);
            c.s.set_write_timeout(Some(Duration::from_secs(20)))
                .unwrap();
            let mut drain = c.s.try_clone().unwrap();
            let eat = std::thread::spawn(move || {
                let mut buf = [0; 65536];
                while drain.read(&mut buf).is_ok_and(|n| n > 0) {}
            });
            let mut stream = vec![];
            let ids: Vec<u32> = (1..24).map(|n| c.base + n).collect();
            for _ in 0..3000 {
                let op = match rnd() % 3 {
                    0 => 128 + (rnd() % 13) as u8,
                    1 => (rnd() % 128) as u8,
                    _ => *[
                        1, 2, 7, 8, 12, 16, 18, 45, 53, 55, 56, 62, 66, 70, 71, 72, 76,
                    ]
                    .get(rnd() as usize % 17)
                    .unwrap(),
                };
                let units = match rnd() % 8 {
                    0 => rnd() % 3,
                    7 => rnd() % 300,
                    _ => rnd() % 20,
                };
                stream.extend([op, (rnd() % 40) as u8]);
                stream.extend((units as u16 + 1).to_le_bytes());
                for _ in 0..units {
                    let v = match rnd() % 12 {
                        0 => rnd(),
                        1 => !0,
                        2 => 0x8000_0000 | rnd(),
                        3 => ROOT,
                        4 => rnd() % 9,
                        5 => (rnd() % 200) | ((rnd() % 200) << 16),
                        6 => 0x7fff_7fff,
                        7 => rnd() % 200,
                        _ => ids[rnd() as usize % ids.len()],
                    };
                    stream.extend(v.to_le_bytes())
                }
            }
            let keep = stream.len() - (rnd() % 9) as usize;
            let _ = c.s.write_all(&stream[..keep]);
            let _ = c.s.shutdown(std::net::Shutdown::Write);
            for n in 0..50 {
                b.run.send(Input::Motion(0, n * 7, n * 5));
                b.run.send(Input::Button(1 + (n % 5) as u8, n % 2 == 0));
                b.run.send(Input::Key(20 + n as u8, n % 3 == 0));
            }
            good.s
                .set_read_timeout(Some(Duration::from_secs(60)))
                .unwrap();
            assert!(!lock(&b.run.status).ended, "round {round}");
            good.sync();
            assert!(!lock(&b.run.status).ended, "round {round}");
            drop(c);
            let _ = eat.join();
        }
    }
}

/// Keep what programs send in the folder SIGNALMAST_X11_RECORD.
pub fn record(conn: u64, bytes: &[u8]) {
    let Ok(dir) = std::env::var("SIGNALMAST_X11_RECORD") else {
        return;
    };
    let path = std::path::Path::new(&dir).join(format!("{}-{conn}.x11", std::process::id()));
    let mut f = std::fs::File::options()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    f.write_all(bytes).unwrap()
}

/// Send recordings of real programs again with changed bytes. Such requests come much deeper
/// than random ones. SIGNALMAST_X11_REPLAY is the folder, SIGNALMAST_X11_FUZZ the number of rounds.
#[test]
#[ignore = "requires recordings, made with SIGNALMAST_X11_RECORD"]
fn x11_survives_damaged_recordings() {
    let dir = std::env::var("SIGNALMAST_X11_REPLAY").unwrap();
    let rounds: u64 = std::env::var("SIGNALMAST_X11_FUZZ").map_or(3, |v| v.parse().unwrap());
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|f| f.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "x11"))
        .collect();
    files.sort();
    for round in 0..rounds {
        for (n, path) in files.iter().enumerate() {
            let b = bench(round % 2 == 1);
            let mut good = Client::new(&b);
            let mut c = Client::new(&b);
            let mut data = std::fs::read(path).unwrap();
            // The number of the program is in all of its ids.
            let old = data
                .chunks_exact(4)
                .map(|w| u32::from_le_bytes(w.try_into().unwrap()) >> 21)
                .find(|c| (1..200).contains(c))
                .unwrap_or(1);
            let mut seed = 0x2545_f491_4f6c_dd1du64.wrapping_mul(round * 977 + n as u64 + 1);
            let mut rnd = move || {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed >> 20) as usize
            };
            let mut at = 0;
            while at + 4 <= data.len() {
                let mut len = u16::from_le_bytes([data[at + 2], data[at + 3]]) as usize * 4;
                let mut head = 4;
                if len == 0 && at + 8 <= data.len() {
                    len = u32::from_le_bytes(data[at + 4..at + 8].try_into().unwrap()) as usize * 4;
                    head = 8
                }
                let end = (at + len.max(4)).min(data.len());
                for w in data[(at + head).min(end)..end].chunks_exact_mut(4) {
                    let v = u32::from_le_bytes((&*w).try_into().unwrap());
                    if v >> 21 == old {
                        w.copy_from_slice(&(v & 0x1f_ffff | c.base).to_le_bytes())
                    }
                }
                // The first round is undamaged.
                if round > 0 && rnd() % 12 == 0 && end > at + head {
                    let i = at + head + rnd() % (end - at - head);
                    match rnd() % 4 {
                        0 => data[i] = rnd() as u8,
                        1 => data[i] = 0xff,
                        2 => data[i] ^= 1 << (rnd() % 8),
                        _ => data[at + 1] = rnd() as u8,
                    }
                }
                at = end
            }
            let mut drain = c.s.try_clone().unwrap();
            let eat = std::thread::spawn(move || {
                let mut buf = [0; 65536];
                while drain.read(&mut buf).is_ok_and(|n| n > 0) {}
            });
            let _ = c.s.set_write_timeout(Some(Duration::from_secs(60)));
            let _ = c.s.write_all(&data);
            let _ = c.s.shutdown(std::net::Shutdown::Write);
            good.s
                .set_read_timeout(Some(Duration::from_secs(120)))
                .unwrap();
            good.sync();
            assert!(!lock(&b.run.status).ended, "round {round} {path:?}");
            drop(c);
            let _ = eat.join();
        }
    }
}

/// Pictures of every kind of clip and size arrive as they were sent.
#[test]
fn x11_pictures_arrive_unchanged() {
    let b = bench(false);
    let mut c = Client::new(&b);
    let map = c.id();
    c.ask(53, 24, &[map, ROOT, 700 | (500 << 16)]);
    let gc = c.id();
    c.ask(55, 0, &[gc, map, 4, 0x123456]);
    c.ask(70, 0, &[map, gc, 0, 700 | (500 << 16)]);
    // Clip to two rectangles.
    c.ask(
        59,
        0,
        &[
            gc,
            0,
            5 | (5 << 16),
            600 | (100 << 16),
            5 | (200 << 16),
            50 | (300 << 16),
        ],
    );
    let (w, h) = (690u32, 490u32);
    let sent: Vec<u32> = (0..w * h)
        .map(|i| i.wrapping_mul(2654435761) & 0xffffff)
        .collect();
    let mut b = vec![72, 2, 0, 0];
    for v in [7 + w * h, map, gc, w | (h << 16), 3 | (4 << 16), 24 << 8] {
        b.extend(v.to_le_bytes())
    }
    b.extend(sent.iter().flat_map(|v| v.to_le_bytes()));
    // BIG-REQUESTS is turned on first, as programs do.
    c.ask(128, 0, &[]);
    assert_eq!(c.reply()[0], 1);
    // In pieces that end in the middle of a pixel.
    for part in b.chunks(77_777) {
        c.s.write_all(part).unwrap()
    }
    c.seq += 1;
    let got = c.image(map, 700, 500);
    for y in 0..500i32 {
        for x in 0..700i32 {
            let clip = (5..605).contains(&x) && (5..105).contains(&y)
                || (5..55).contains(&x) && (200..500).contains(&y);
            let inside = (3..693).contains(&x) && (4..494).contains(&y);
            let want = if clip && inside {
                sent[((y - 4) * w as i32 + x - 3) as usize]
            } else {
                0x123456
            };
            assert_eq!(got[(y * 700 + x) as usize], want, "{x} {y}")
        }
    }
}

/// Speed of large pictures without the limits of a real program.
#[test]
#[ignore = "measures speed, so it needs an optimized build"]
fn x11_live_speed() {
    let b = bench(false);
    let mut c = Client::new(&b);
    let w = c.window(ROOT, Rect::new(0, 0, 600, 600), &[(2, 0)]);
    c.ask(8, 0, &[w]);
    let gc = c.id();
    c.ask(55, 0, &[gc, w, 0]);
    c.ask(128, 0, &[]);
    c.reply();
    let mut put = vec![72, 2, 0, 0];
    for v in [250_007, w, gc, 500 | (500 << 16), 0, 24 << 8] {
        put.extend(v.to_le_bytes())
    }
    put.resize(1_000_028, 7);
    let time = |c: &mut Client, name: &str, n: u32, f: &dyn Fn(&mut Client)| {
        let start = Instant::now();
        (0..n).for_each(|_| f(c));
        c.sync();
        let each = start.elapsed().as_secs_f64() / n as f64;
        println!("{name}: {:.0} per second", 1. / each)
    };
    let mut nothing = put.clone();
    nothing[0] = 127;
    time(&mut c, "NoOperation of 1 MB", 1000, &|c| {
        c.s.write_all(&nothing).unwrap();
        c.seq = c.seq.wrapping_add(1)
    });
    // The same without a socket: what the display itself needs.
    let start = Instant::now();
    for _ in 0..3000 {
        let _ = b.run.to.send(Msg::Data(1, put.clone()));
        c.seq = c.seq.wrapping_add(1)
    }
    std::thread::sleep(Duration::from_millis(1));
    c.sync();
    let rate = 3000. / start.elapsed().as_secs_f64();
    println!("PutImage 500x500 without a socket: {rate:.0} per second");
    for _ in 0..2 {
        time(&mut c, "PutImage 500x500", 500, &|c| {
            c.s.write_all(&put).unwrap();
            c.seq = c.seq.wrapping_add(1)
        });
        time(&mut c, "GetImage 500x500", 200, &|c| {
            c.ask(73, 2, &[w, 0, 500 | (500 << 16), !0]);
            assert_eq!(c.reply().len(), 1_000_032)
        });
        time(&mut c, "CopyArea 500x500", 20_000, &|c| {
            c.ask(62, 0, &[w, w, gc, 0, 9 | (9 << 16), 500 | (500 << 16)]);
        });
    }
    // The limit of a Cygwin program: how fast it can send at all.
    let Ok(bash) = std::env::var("SIGNALMAST_X11_BASH") else {
        return;
    };
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let _ = socket2::SockRef::from(&l).set_recv_buffer_size(4 << 20);
    let port = l.local_addr().unwrap().port();
    let line = format!(
        "export PATH=/usr/bin; dd if=/dev/zero bs=1000000 count=2000 > /dev/tcp/127.0.0.1/{port}"
    );
    let mut kid = std::process::Command::new(bash)
        .args(["-c", &line])
        .spawn()
        .unwrap();
    let (mut s, _) = l.accept().unwrap();
    let (mut buf, mut all, start) = (vec![0; 1 << 20], 0, Instant::now());
    while let Ok(n @ 1..) = s.read(&mut buf) {
        all += n
    }
    let rate = all as f64 / 1e6 / start.elapsed().as_secs_f64();
    println!("Cygwin sends {rate:.0} MB per second");
    let _ = kid.wait();
}
