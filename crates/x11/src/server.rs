//! The display: one thread owns all windows and pictures. Each program has a thread that reads
//! its requests and one that writes answers, so a slow program cannot stop the others.
use super::{
    atoms::Atoms,
    draw::{self, Meter, Pix, Shared},
    input::State,
    keymap::Keymap,
    model::*,
    region::{Rect, Region},
    wire::*,
};
use anyhow::Context;
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    io::{Read, Write},
    net::{IpAddr, SocketAddr, TcpListener, TcpStream},
    rc::Rc,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

pub const ID_MASK: u32 = 0x1f_ffff;
const MOST_CLIENTS: usize = 120;
/// Programs that did not show their cookie yet.
const MOST_WAITING: usize = 16;
/// Memory for pictures and properties of one display.
pub const MOST_PIXELS: usize = 1 << 30;
const MOST_PROPS: usize = 64 << 20;
const MOST_OBJECTS: usize = 400_000;
/// Longest request in units of four bytes.
pub const MOST_REQUEST: u32 = 4 << 20;
/// Answers that a program does not read.
pub const MOST_UNREAD: usize = 128 << 20;
/// Memory for pointers, regions and clips, which have small requests but can be large.
const MOST_KEPT: usize = 256 << 20;
const BATCH: usize = 64 << 10;
/// Most that is read at once for a large request.
const WINDOW: usize = 1 << 20;

/// Name, first event and first error of each extension. The major opcode is 128 plus the index.
pub const EXTENSIONS: [(&str, u8, u8); 12] = [
    ("BIG-REQUESTS", 0, 0),
    ("SHAPE", 64, 0),
    ("XC-MISC", 0, 0),
    ("XFIXES", 66, 128),
    ("RENDER", 0, 129),
    ("RANDR", 70, 134),
    ("SYNC", 72, 138),
    ("DAMAGE", 74, 141),
    ("XINERAMA", 0, 0),
    ("XKEYBOARD", 75, 142),
    ("XInputExtension", 76, 143),
    ("Generic Event Extension", 0, 0),
];

pub enum Msg {
    Join(Box<Join>),
    Data(u64, Vec<u8>),
    Gone(u64),
    Input(Input),
    Stop,
}
pub struct Join {
    conn: u64,
    big: bool,
    socket: TcpStream,
    credit: Receiver<()>,
    used_up: SyncSender<Vec<u8>>,
}

/// What a display needs to start.
pub struct Config {
    pub cookie: Vec<u8>,
    /// Programs are accepted from this address only.
    pub peer: IpAddr,
    /// One screen with its own window manager, instead of a window for each X window.
    pub rooted: bool,
    pub size: (i32, i32),
    pub dpi: i32,
    /// Position and size of the monitors on the X screen.
    pub monitors: Vec<Rect>,
    /// Selected text also goes to the clipboard of this computer.
    pub primary: bool,
}

pub struct Client {
    pub conn: u64,
    pub big: bool,
    pub seq: u16,
    pub out: Vec<u8>,
    sink: Sender<Vec<u8>>,
    unread: Arc<AtomicUsize>,
    socket: TcpStream,
    credit: Option<Receiver<()>>,
    /// Buffers go back to the thread that reads.
    used_up: SyncSender<Vec<u8>>,
    queue: VecDeque<Vec<u8>>,
    pos: usize,
    /// Waits for a counter of the SYNC extension.
    pub waits: Option<Vec<(u32, i64, u32)>>,
    pub fences: Vec<u32>,
    pub close_mode: u8,
    pub save_set: Vec<u32>,
    pub alive: bool,
    pub xkb: super::xkb::Watch,
    pub selection_watch: Vec<(u32, u32, u32)>,
    pub cursor_watch: Vec<u32>,
    pub hides: u32,
}

pub struct Server {
    pub clients: BTreeMap<u32, Client>,
    pub windows: HashMap<u32, Window>,
    pub res: HashMap<u32, Res>,
    pub atoms: Atoms,
    pub selections: HashMap<u32, Selection>,
    pub host: Box<dyn Host>,
    pub status: Arc<Mutex<Status>>,
    pub rooted: bool,
    pub dpi: i32,
    pub monitors: Vec<Rect>,
    pub meter: Meter,
    pub props: usize,
    /// Upper limit of what `room` counted. Freed objects are not subtracted.
    kept: usize,
    pub start: Instant,
    pub input: State,
    pub keys: Keymap,
    pub grabbed: Option<u32>,
    pub wm: super::wm::Wm,
    pub clip: super::clipboard::Clip,
    /// Damage objects, so that drawing without them costs nothing.
    pub damages: Vec<u32>,
    pub alarms: usize,
    pub saver: (i16, i16, u8, u8),
    /// The request that is being handled, for errors.
    pub op: (u8, u16),
    pub blank: Shared,
    pub no_clip: Rc<Region>,
    pub cursor_serial: u32,
    pub config_time: u32,
    /// Values of the clocks when they were checked last.
    pub clock: (i64, i64),
    /// Windows with a change below them, see `mark`.
    pub stale: HashSet<u32>,
    /// Programs that may go on after this request, see `resume`.
    ready: VecDeque<u32>,
}

pub fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A running display. Dropping it disconnects its programs and closes their windows.
pub struct Running {
    pub to: Sender<Msg>,
    pub status: Arc<Mutex<Status>>,
    stop: Arc<AtomicBool>,
    address: SocketAddr,
    pub frame: SharedFrame,
}
impl Running {
    pub fn send(&self, i: Input) {
        let _ = self.to.send(Msg::Input(i));
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.to.send(Msg::Stop);
        // Wake the thread that accepts programs.
        let _ = TcpStream::connect_timeout(&self.address, Duration::from_millis(200));
    }
}

/// Start a display on a listener that is already bound. The channel comes from the caller,
/// because the host often needs it to report input.
pub fn start(
    listener: TcpListener,
    config: Config,
    (to, from): (Sender<Msg>, Receiver<Msg>),
    host: impl FnOnce() -> Box<dyn Host> + Send + 'static,
) -> anyhow::Result<Running> {
    let status = Arc::new(Mutex::new(Status::default()));
    let stop = Arc::new(AtomicBool::new(false));
    let address = listener.local_addr()?;
    // Programs inherit the size of the listener. Larger buffers made loopback slower.
    let _ = socket2::SockRef::from(&listener).set_recv_buffer_size(128 << 10);
    let frame = SharedFrame::default();
    let (st, end, fr) = (status.clone(), stop.clone(), frame.clone());
    let access = (config.cookie.clone(), config.peer);
    let (tx, st2, end2) = (to.clone(), status.clone(), stop.clone());
    thread::Builder::new().name("x11".into()).spawn(move || {
        draw::STOP.with(|s| *s.borrow_mut() = end.clone());
        // A defect must not take the program with it. The display ends instead.
        let run = std::panic::AssertUnwindSafe(|| {
            let mut s = Server::new(config, host(), st.clone(), fr);
            s.run(&from);
            s.close();
        });
        let _ = std::panic::catch_unwind(run);
        end.store(true, Ordering::Relaxed);
        lock(&st).ended = true;
        let _ = TcpStream::connect_timeout(&address, Duration::from_millis(200));
    })?;
    thread::Builder::new()
        .name("x11 accept".into())
        .spawn(move || accept(listener, access, tx, st2, end2))?;
    Ok(Running {
        to,
        status,
        stop,
        address,
        frame,
    })
}

fn accept(
    listener: TcpListener,
    (cookie, peer): (Vec<u8>, IpAddr),
    to: Sender<Msg>,
    status: Arc<Mutex<Status>>,
    stop: Arc<AtomicBool>,
) {
    let cookie = Arc::new(cookie);
    let waiting = Arc::new(AtomicUsize::new(0));
    let mut conn = 0;
    loop {
        let next = listener.accept();
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let Ok((socket, from)) = next else {
            thread::sleep(Duration::from_millis(20));
            continue;
        };
        if from.ip() != peer || waiting.load(Ordering::Relaxed) >= MOST_WAITING {
            lock(&status).refused += 1;
            continue;
        }
        conn += 1;
        waiting.fetch_add(1, Ordering::Relaxed);
        let (cookie, to, status, waiting) =
            (cookie.clone(), to.clone(), status.clone(), waiting.clone());
        let started = thread::Builder::new()
            .name("x11 client".into())
            .spawn(move || {
                let first = greet(&socket, &cookie);
                waiting.fetch_sub(1, Ordering::Relaxed);
                match first {
                    Ok(big) => {
                        let _ = read(socket, conn, big, &to);
                        let _ = to.send(Msg::Gone(conn));
                    }
                    Err(_) => lock(&status).refused += 1,
                }
            });
        if started.is_err() {
            thread::sleep(Duration::from_millis(100))
        }
    }
}

/// Read the connection setup and check the cookie. Returns the byte order.
fn greet(mut s: &TcpStream, cookie: &[u8]) -> anyhow::Result<bool> {
    s.set_nodelay(true)?;
    s.set_read_timeout(Some(Duration::from_secs(10)))?;
    s.set_write_timeout(Some(Duration::from_secs(20)))?;
    let mut head = [0; 12];
    s.read_exact(&mut head)?;
    let big = match head[0] {
        b'B' => true,
        b'l' => false,
        _ => anyhow::bail!("not X11"),
    };
    let mut r = R::new(&head[2..], big);
    let mut next = || r.u16().map_err(|_| anyhow::anyhow!("short"));
    let (major, _, name, data) = (next()?, next()?, next()? as usize, next()? as usize);
    anyhow::ensure!(name <= 256 && data <= 256, "long");
    let mut auth = vec![0; name + pad(name) + data + pad(data)];
    s.read_exact(&mut auth)?;
    let given = &auth[name + pad(name)..][..data];
    let same: bool = subtle::ConstantTimeEq::ct_eq(given, cookie).into();
    if major == 11 && same && &auth[..name] == b"MIT-MAGIC-COOKIE-1" && !cookie.is_empty() {
        s.set_read_timeout(None)?;
        return Ok(big);
    }
    let text = b"Signalmast Terminals refused this program, because it has no valid X11 cookie. OpenSSH could not start the helper that gives it, or the program comes from another session.\n";
    let mut w = W { b: vec![], big };
    w.u8(0)
        .u8(text.len() as u8)
        .u16(11)
        .u16(0)
        .u16((text.len().div_ceil(4)) as u16)
        .padded(text);
    s.write_all(&w.b)?;
    anyhow::bail!("refused")
}

/// Cut the stream into whole requests and pass them on.
fn read(socket: TcpStream, conn: u64, big: bool, to: &Sender<Msg>) -> anyhow::Result<()> {
    let (credit, back): (SyncSender<()>, _) = mpsc::sync_channel(3);
    let (used_up, spare) = mpsc::sync_channel(3);
    let mut input = socket.try_clone()?;
    to.send(Msg::Join(Box::new(Join {
        conn,
        big,
        socket,
        credit: back,
        used_up,
    })))
    .ok()
    .context("The display ended")?;
    let mut have: Vec<u8> = vec![0; BATCH];
    let mut used = 0;
    loop {
        // Read a large request in one piece up to its end, so nothing has to move afterwards.
        // Memory grows with the data that arrives, not with the announced length.
        let more = match length(&have[..used], big)? {
            Some(len) if len > used + BATCH => len - used,
            _ => BATCH,
        };
        let to_read = used + more.min(WINDOW);
        if have.len() < to_read {
            have.resize(to_read, 0)
        }
        let n = input.read(&mut have[used..to_read])?;
        if n == 0 {
            return Ok(());
        }
        used += n;
        let mut end = 0;
        while let Some(len) = length(&have[end..used], big)? {
            if len > used - end {
                break;
            }
            end += len
        }
        if end > 0 {
            // New memory for every picture costs more than the copy, so buffers come back.
            let mut next = spare.try_recv().unwrap_or_default();
            let rest = used - end;
            if next.len() < rest.max(BATCH) {
                next.resize(rest.max(BATCH), 0)
            }
            next[..rest].copy_from_slice(&have[end..used]);
            have.truncate(end);
            used = rest;
            #[cfg(test)]
            super::tests::record(conn, &have);
            credit.send(())?;
            to.send(Msg::Data(conn, std::mem::replace(&mut have, next)))
                .ok()
                .context("The display ended")?;
        }
    }
}
/// Bytes of the request at the start of `b`, when its header is complete.
fn length(b: &[u8], big: bool) -> anyhow::Result<Option<usize>> {
    if b.len() < 4 {
        return Ok(None);
    }
    let mut r = R::new(&b[2..], big);
    let units = r.u16().unwrap_or(0) as u32;
    if units > 0 {
        return Ok(Some(units as usize * 4));
    }
    let Ok(units) = r.u32() else { return Ok(None) };
    anyhow::ensure!((2..=MOST_REQUEST).contains(&units), "request too long");
    Ok(Some(units as usize * 4))
}

impl Server {
    pub fn new(
        config: Config,
        mut host: Box<dyn Host>,
        status: Arc<Mutex<Status>>,
        frame: SharedFrame,
    ) -> Self {
        let meter = Meter::default();
        let (w, h) = config.size;
        let (w, h) = (w.clamp(64, 16384), h.clamp(64, 16384));
        let blank = Rc::new(RefCell::new(
            Pix::new(1, 1, 24, &meter, usize::MAX).expect("one pixel"),
        ));
        let keys = host.keymap().unwrap_or_default();
        let mut s = Self {
            clients: BTreeMap::new(),
            windows: HashMap::new(),
            res: HashMap::new(),
            atoms: Atoms::new(),
            selections: HashMap::new(),
            host,
            status,
            rooted: config.rooted,
            dpi: config.dpi.clamp(48, 480),
            monitors: config.monitors,
            meter,
            props: 0,
            kept: 0,
            start: Instant::now(),
            input: State::new(w / 2, h / 2),
            keys,
            grabbed: None,
            wm: Default::default(),
            clip: super::clipboard::Clip::new(config.primary),
            damages: vec![],
            alarms: 0,
            saver: (0, 0, 0, 0),
            op: (0, 0),
            blank,
            no_clip: Default::default(),
            cursor_serial: 1,
            config_time: 1,
            clock: (0, 0),
            stale: Default::default(),
            ready: Default::default(),
        };
        if s.monitors.is_empty() {
            s.monitors = vec![Rect::new(0, 0, w, h)]
        }
        let mut root = s.blank_window(0, 0, 0, w, h);
        root.bg = Bg::Pixel(0);
        root.mapped = true;
        root.viewable = true;
        s.windows.insert(ROOT, root);
        let mut helper = s.blank_window(ROOT, -100, -100, 1, 1);
        helper.overrides = true;
        s.windows.insert(HELPER, helper);
        s.windows.get_mut(&ROOT).expect("root").kids.push(HELPER);
        s.res.insert(CMAP, Res::Colormap(VISUAL));
        if s.rooted {
            s.root_canvas(w, h, frame);
        }
        s.wm_start();
        s
    }
    pub fn blank_window(&self, parent: u32, x: i32, y: i32, w: i32, h: i32) -> Window {
        Window {
            parent,
            kids: vec![],
            x,
            y,
            w,
            h,
            bw: 0,
            depth: 24,
            visual: VISUAL,
            input_only: false,
            bg: Bg::None,
            border: Bg::Pixel(0),
            bit_gravity: 0,
            win_gravity: 1,
            backing: 0,
            planes: !0,
            backing_pixel: 0,
            save_under: false,
            overrides: false,
            cmap: CMAP,
            cursor: None,
            mapped: false,
            viewable: false,
            masks: vec![],
            dont: 0,
            props: vec![],
            shape: [None, None, None],
            shape_watch: vec![],
            xi: vec![],
            randr: vec![],
            canvas: None,
            ax: 0,
            ay: 0,
            clip: self.no_clip.clone(),
            border_clip: self.no_clip.clone(),
            visibility: 3,
        }
    }
    pub fn pix(&self, w: i32, h: i32, depth: u8) -> Done<Shared> {
        Pix::new(w, h, depth, &self.meter, MOST_PIXELS)
            .map(|p| Rc::new(RefCell::new(p)))
            .ok_or(Fail(BAD_ALLOC, 0))
    }
    pub fn now(&self) -> u32 {
        (self.start.elapsed().as_millis() as u32).wrapping_add(1000)
    }

    /// Handle messages until the display closes.
    pub fn run(&mut self, from: &Receiver<Msg>) {
        let mut shown = Instant::now();
        let mut waiting = false;
        loop {
            // Show drawing when the programs pause, or after a moment when they do not.
            let next = if waiting {
                let left = Duration::from_millis(12).saturating_sub(shown.elapsed());
                match from.try_recv() {
                    Ok(m) if !left.is_zero() => Ok(m),
                    Ok(m) => {
                        self.show();
                        shown = Instant::now();
                        Ok(m)
                    }
                    Err(_) => {
                        self.show();
                        waiting = false;
                        continue;
                    }
                }
            } else {
                shown = Instant::now();
                match self.next_alarm() {
                    Some(t) => from.recv_timeout(t),
                    None => from.recv().map_err(|_| RecvTimeoutError::Disconnected),
                }
            };
            match next {
                Ok(Msg::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => self.check_time(),
                Ok(m) => self.handle(m),
            }
            self.settle();
            waiting = true;
            if draw::stopping() {
                return;
            }
        }
    }
    pub fn handle(&mut self, m: Msg) {
        match m {
            Msg::Join(j) => self.join(*j),
            Msg::Data(conn, data) => {
                if let Some(id) = self.client_of(conn) {
                    if let Some(c) = self.clients.get_mut(&id) {
                        c.queue.push_back(data)
                    }
                    self.serve(id);
                }
            }
            Msg::Gone(conn) => {
                if let Some(id) = self.client_of(conn) {
                    self.leave(id)
                }
            }
            Msg::Input(i) => {
                self.take_input(i);
            }
            Msg::Stop => {}
        }
    }
    fn client_of(&self, conn: u64) -> Option<u32> {
        self.clients
            .iter()
            .find(|(_, c)| c.conn == conn)
            .map(|(id, _)| *id)
    }
    fn join(&mut self, j: Join) {
        let used = |id: &u32| {
            self.clients.contains_key(id) || self.res.keys().any(|r| r >> 21 == *id) || {
                self.windows.keys().any(|r| r >> 21 == *id)
            }
        };
        let id = (1..256).find(|id| !used(id));
        let Some(id) = id.filter(|_| self.clients.len() < MOST_CLIENTS) else {
            let _ = j.socket.shutdown(std::net::Shutdown::Both);
            return;
        };
        let (sink, lines): (_, Receiver<Vec<u8>>) = mpsc::channel();
        let unread = Arc::new(AtomicUsize::new(0));
        let (left, socket) = (unread.clone(), j.socket.try_clone());
        let Ok(mut socket) = socket else { return };
        let _ = socket.set_write_timeout(None);
        let writer = thread::Builder::new()
            .name("x11 write".into())
            .spawn(move || {
                for b in lines {
                    // Windows takes four times as long for a megabyte in one piece.
                    let sent = b.chunks(BATCH).try_for_each(|b| socket.write_all(b));
                    left.fetch_sub(b.len(), Ordering::Relaxed);
                    if sent.is_err() {
                        break;
                    }
                }
                let _ = socket.shutdown(std::net::Shutdown::Both);
            });
        if writer.is_err() {
            return;
        }
        let mut c = Client {
            conn: j.conn,
            big: j.big,
            seq: 0,
            out: vec![],
            sink,
            unread,
            socket: j.socket,
            credit: Some(j.credit),
            used_up: j.used_up,
            queue: VecDeque::new(),
            pos: 0,
            waits: None,
            fences: vec![],
            close_mode: 0,
            save_set: vec![],
            alive: true,
            xkb: Default::default(),
            selection_watch: vec![],
            cursor_watch: vec![],
            hides: 0,
        };
        c.out = self.welcome(id, j.big);
        self.clients.insert(id, c);
        self.report();
    }
    fn welcome(&self, id: u32, big: bool) -> Vec<u8> {
        let mut w = W { b: vec![], big };
        let vendor = b"The Signalmast Terminals project";
        let depths: [(u8, Option<u32>); 6] = [
            (24, Some(VISUAL)),
            (1, None),
            (4, None),
            (8, None),
            (16, None),
            (32, Some(VISUAL_ALPHA)),
        ];
        w.u8(1).u8(0).u16(11).u16(0).u16(0);
        w.u32(12101000).u32(id << 21).u32(ID_MASK).u32(256);
        w.u16(vendor.len() as u16).u16(65535).u8(1).u8(6);
        w.u8(0).u8(0).u8(32).u8(32).u8(8).u8(255).u32(0);
        w.padded(vendor);
        for (depth, bits) in [(1, 1), (4, 8), (8, 8), (16, 16), (24, 32), (32, 32)] {
            w.u8(depth).u8(bits).u8(32).zero(5);
        }
        let root = &self.windows[&ROOT];
        w.u32(ROOT).u32(CMAP).u32(WHITE).u32(0);
        w.u32(root.mask()).u16(root.w as u16).u16(root.h as u16);
        w.u16(self.mm(root.w)).u16(self.mm(root.h)).u16(1).u16(1);
        w.u32(VISUAL).u8(0).u8(0).u8(24).u8(depths.len() as u8);
        for (depth, visual) in depths {
            w.u8(depth).u8(0).u16(visual.is_some() as u16).u32(0);
            if let Some(v) = visual {
                w.u32(v).u8(4).u8(8).u16(256);
                w.u32(0xff0000).u32(0xff00).u32(0xff).u32(0);
            }
        }
        let len = (w.b.len() - 8) / 4;
        w.set16(6, len as u16);
        w.b
    }
    /// Pixels in millimeters.
    pub fn mm(&self, px: i32) -> u16 {
        (px as f32 * 25.4 / self.dpi as f32).round() as u16
    }

    /// Let a program that had to wait go on, but not in the middle of a request of another one:
    /// that could run its requests in the wrong order, and use the whole stack.
    pub fn resume(&mut self, id: u32) {
        if !self.ready.contains(&id) {
            self.ready.push_back(id)
        }
    }
    fn settle(&mut self) {
        loop {
            while let Some(id) = self.ready.pop_front() {
                self.serve(id)
            }
            self.flush();
            if self.ready.is_empty() || draw::stopping() {
                return;
            }
        }
    }
    /// Handle the queued requests of a program, unless it has to wait.
    fn serve(&mut self, id: u32) {
        loop {
            if self.clients.get(&id).is_some_and(|c| !c.alive) {
                return self.leave(id);
            }
            if self.grabbed.is_some_and(|g| g != id) {
                return;
            }
            let Some(c) = self.clients.get_mut(&id) else {
                return;
            };
            if c.waits.is_some() || !c.fences.is_empty() {
                return;
            }
            let Some(batch) = c.queue.pop_front() else {
                return;
            };
            let big = c.big;
            let mut pos = std::mem::take(&mut c.pos);
            let mut paused = false;
            while pos < batch.len() {
                let Ok(Some(len)) = length(&batch[pos..], big) else {
                    break;
                };
                let request = &batch[pos..(pos + len).min(batch.len())];
                pos += len;
                self.request(id, request, big);
                let Some(c) = self.clients.get(&id) else {
                    return;
                };
                if !c.alive || draw::stopping() {
                    self.leave(id);
                    return;
                }
                if c.waits.is_some() || !c.fences.is_empty() {
                    paused = true;
                    break;
                }
                if c.out.len() > 1 << 20 {
                    self.flush()
                }
            }
            let Some(c) = self.clients.get_mut(&id) else {
                return;
            };
            if paused && pos < batch.len() {
                c.pos = pos;
                c.queue.push_front(batch);
            } else if let Some(credit) = &c.credit {
                let _ = credit.try_recv();
                if batch.capacity() <= 2 * WINDOW {
                    let _ = c.used_up.try_send(batch);
                }
            }
        }
    }
    fn request(&mut self, id: u32, b: &[u8], big: bool) {
        if let Some(c) = self.clients.get_mut(&id) {
            c.seq = c.seq.wrapping_add(1)
        }
        let long = b[2] == 0 && b[3] == 0;
        let mut r = R::new(b, big);
        r.p = if long { 8 } else { 4 };
        let (major, minor) = (b[0], b[1]);
        self.op = (major, if major >= 128 { minor as u16 } else { 0 });
        let done = if major < 128 {
            self.core(id, major, minor, &mut r)
        } else {
            match major - 128 {
                0 => {
                    self.reply(id, 0, |w| {
                        w.u32(MOST_REQUEST);
                    });
                    Ok(())
                }
                1 => self.shape(id, minor, &mut r),
                2 => self.xc_misc(id, minor, &mut r),
                3 => self.xfixes(id, minor, &mut r),
                4 => self.render(id, minor, &mut r),
                5 => self.randr(id, minor, &mut r),
                6 => self.sync(id, minor, &mut r),
                7 => self.damage(id, minor, &mut r),
                8 => self.xinerama(id, minor, &mut r),
                9 => self.xkb(id, minor, &mut r),
                10 => self.xinput(id, minor, &mut r),
                11 => {
                    self.reply(id, 0, |w| {
                        w.u16(1).u16(0);
                    });
                    Ok(())
                }
                _ => Err(Fail(BAD_REQUEST, 0)),
            }
        };
        if let Err(Fail(code, value)) = done {
            if std::env::var_os("SIGNALMAST_X11_TRACE").is_some() {
                eprintln!("x11: client {id} request {major}.{minor} error {code} value {value:#x}");
            }
            let (major, minor) = self.op;
            if let Some(c) = self.clients.get_mut(&id) {
                let mut w = c.writer();
                w.u8(0).u8(code).u16(c.seq).u32(value).u16(minor).u8(major);
                w.zero(21);
                c.out = w.b
            }
        }
    }
    /// Send what was written to the programs.
    pub fn flush(&mut self) {
        let mut dead = vec![];
        let all = |c: &Client| c.unread.load(Ordering::Relaxed);
        let full = self.clients.values().map(all).sum::<usize>() > 4 * MOST_UNREAD;
        for (id, c) in &mut self.clients {
            if !c.alive {
                dead.push(*id)
            }
            if c.out.is_empty() {
                continue;
            }
            let b = std::mem::take(&mut c.out);
            let unread = c.unread.fetch_add(b.len(), Ordering::Relaxed) + b.len();
            let most = if full { MOST_UNREAD / 8 } else { MOST_UNREAD };
            if c.sink.send(b).is_err() || unread > most {
                dead.push(*id)
            }
        }
        for id in dead {
            self.leave(id)
        }
    }
    pub fn reply(&mut self, id: u32, data: u8, f: impl FnOnce(&mut W)) {
        let Some(c) = self.clients.get_mut(&id) else {
            return;
        };
        let mut w = c.writer();
        let start = w.b.len();
        w.u8(1).u8(data).u16(c.seq).u32(0);
        f(&mut w);
        let len = w.b.len() - start;
        w.zero(if len < 32 { 32 - len } else { pad(len) });
        let units = (w.b.len() - start - 32) / 4;
        w.set32(start + 4, units as u32);
        c.out = w.b
    }
    pub fn send(&mut self, id: u32, e: &Ev) {
        if let Some(c) = self.clients.get_mut(&id) {
            let mut w = c.writer();
            e.write(&mut w, c.seq);
            c.out = w.b
        }
    }

    /// Forget a program and everything it made.
    fn leave(&mut self, id: u32) {
        let Some(mut c) = self.clients.remove(&id) else {
            return;
        };
        c.credit = None;
        if !c.out.is_empty() {
            let _ = c.sink.send(std::mem::take(&mut c.out));
        }
        let _ = c.socket.shutdown(std::net::Shutdown::Read);
        self.end_grabs_of(id);
        if self.grabbed == Some(id) {
            self.release_server()
        }
        for w in std::mem::take(&mut c.save_set) {
            self.rescue(w, id)
        }
        let lost: Vec<u32> = self
            .selections
            .iter()
            .filter(|(_, s)| s.client == id)
            .map(|(a, _)| *a)
            .collect();
        for a in lost {
            self.lose_selection(a, 2)
        }
        let ids: Vec<u32> = self.windows.keys().copied().collect();
        for w in ids {
            if let Some(w) = self.windows.get_mut(&w) {
                w.masks.retain(|m| m.0 != id);
                w.xi.retain(|m| m.0 != id);
                w.randr.retain(|m| m.0 != id);
                w.shape_watch.retain(|c| *c != id);
            }
        }
        self.input.passive.retain(|p| p.client != id);
        for r in self.res.values_mut() {
            if let Res::Alarm(a) = r {
                a.watch.retain(|c| *c != id)
            }
        }
        if c.close_mode == 0 {
            self.free_client(id)
        }
        self.report();
        // Nobody is left to use windows of programs that stay.
        if self.clients.is_empty() {
            for old in 1..256 {
                self.free_client(old)
            }
        }
    }
    pub fn free_client(&mut self, id: u32) {
        let mine: Vec<u32> = self
            .windows
            .keys()
            .copied()
            .filter(|w| w >> 21 == id)
            .collect();
        for w in mine {
            self.destroy(w)
        }
        let mine: Vec<u32> = self.res.keys().copied().filter(|w| w >> 21 == id).collect();
        for r in mine {
            self.free(r)
        }
    }
    pub fn free(&mut self, id: u32) {
        match self.res.remove(&id) {
            Some(Res::Damage(_)) => self.damages.retain(|d| *d != id),
            Some(Res::Alarm(_)) => self.alarms -= 1,
            Some(Res::Counter(_)) => self.counter_gone(id),
            _ => {}
        }
    }
    pub fn release_server(&mut self) {
        self.grabbed = None;
        let all: Vec<u32> = self.clients.keys().copied().collect();
        for id in all {
            self.resume(id)
        }
    }
    fn close(&mut self) {
        let all: Vec<u32> = self.clients.keys().copied().collect();
        for id in all {
            self.leave(id)
        }
    }
    /// Tell Signalmast about the programs and windows.
    pub fn report(&mut self) {
        let list = self.wm_list();
        {
            let mut s = lock(&self.status);
            s.windows = list;
            s.clients = self.clients.len();
        }
        self.host.run(Cmd::Changed)
    }

    /// A new resource number must be free and belong to the program.
    pub fn new_id(&self, client: u32, id: u32) -> Done<u32> {
        if id >> 21 != client || self.res.contains_key(&id) || self.windows.contains_key(&id) {
            return Err(Fail(BAD_ID, id));
        }
        if self.res.len() + self.windows.len() > MOST_OBJECTS {
            return Err(Fail(BAD_ALLOC, id));
        }
        Ok(id)
    }
    pub fn window(&self, id: u32) -> Done<&Window> {
        self.windows.get(&id).ok_or(Fail(BAD_WINDOW, id))
    }
    pub fn window_mut(&mut self, id: u32) -> Done<&mut Window> {
        self.windows.get_mut(&id).ok_or(Fail(BAD_WINDOW, id))
    }
    pub fn gc(&self, id: u32) -> Done<Rc<Gc>> {
        match self.res.get(&id) {
            Some(Res::Gc(g)) => Ok(g.clone()),
            _ => Err(Fail(BAD_GC, id)),
        }
    }
    pub fn pixmap(&self, id: u32) -> Done<Shared> {
        match self.res.get(&id) {
            Some(Res::Pixmap(p)) => Ok(p.clone()),
            _ => Err(Fail(BAD_PIXMAP, id)),
        }
    }
    pub fn cursor(&self, id: u32) -> Done<Rc<Cursor>> {
        match self.res.get(&id) {
            Some(Res::Cursor(p)) => Ok(p.clone()),
            _ => Err(Fail(BAD_CURSOR, id)),
        }
    }
    pub fn atom(&self, id: u32) -> Done<u32> {
        self.atoms.name(id).map(|_| id).ok_or(Fail(BAD_ATOM, id))
    }
    pub fn room_for_props(&mut self, old: usize, new: usize) -> Done {
        let next = self.props.saturating_sub(old) + new;
        if next > MOST_PROPS && new > old {
            return Err(Fail(BAD_ALLOC, 0));
        }
        self.props = next;
        Ok(())
    }
    /// Reserve memory for an object that is not a picture.
    pub fn room(&mut self, bytes: usize) -> Done {
        self.kept = self.kept.saturating_add(bytes);
        if self.kept > MOST_KEPT {
            let cursor = |c: &Option<Rc<Cursor>>| c.as_ref().map_or(0, |c| c.bytes());
            let shape = |s: &Option<Region>| s.as_ref().map_or(0, Region::bytes);
            let windows = self.windows.values();
            let grabs = self.input.passive.iter();
            self.kept = bytes
                + self.res.values().map(Res::bytes).sum::<usize>()
                + windows
                    .map(|w| cursor(&w.cursor) + w.shape.iter().map(shape).sum::<usize>())
                    .sum::<usize>()
                + grabs.map(|p| cursor(&p.cursor)).sum::<usize>();
        }
        if self.kept > MOST_KEPT {
            return Err(Fail(BAD_ALLOC, 0));
        }
        Ok(())
    }
    pub fn xc_misc(&mut self, id: u32, minor: u8, r: &mut R) -> Done {
        match minor {
            0 => self.reply(id, 0, |w| {
                w.u16(1).u16(1);
            }),
            1 | 2 => {
                let want = if minor == 2 { r.u32()?.min(100_000) } else { 1 };
                let base = id << 21;
                let mut used: Vec<u32> = self
                    .res
                    .keys()
                    .chain(self.windows.keys())
                    .filter(|r| **r >> 21 == id)
                    .map(|r| r & ID_MASK)
                    .collect();
                used.sort_unstable();
                let mut gap = (0, 0);
                let mut from = 1;
                for u in used.into_iter().chain([ID_MASK]) {
                    if u > from && u - from > gap.1 {
                        gap = (from, u - from)
                    }
                    from = u + 1
                }
                if minor == 1 {
                    self.reply(id, 0, |w| {
                        w.u32(base | gap.0).u32(gap.1);
                    })
                } else {
                    let n = want.min(gap.1);
                    self.reply(id, 0, |w| {
                        w.u32(n).zero(20);
                        for i in 0..n {
                            w.u32(base | (gap.0 + i));
                        }
                    })
                }
            }
            _ => return Err(Fail(BAD_REQUEST, 0)),
        }
        Ok(())
    }
    pub fn atom_name(&self, id: u32) -> String {
        String::from_utf8_lossy(self.atoms.name(id).unwrap_or_default()).into_owned()
    }
}
impl Client {
    /// Continue the output of this program.
    fn writer(&mut self) -> W {
        W {
            b: std::mem::take(&mut self.out),
            big: self.big,
        }
    }
}
