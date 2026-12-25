//! RFB connection: handshake, a reader thread and a writer thread.
use super::{
    clip,
    decode::{bytes, u16, u32, u8, Decoder},
    lock,
    screen::Screen,
    secure::Output,
    security::{handshake, Login, Need, Safety, WithoutVencrypt},
};
use crate::trust::Question;
use anyhow::{anyhow, bail, ensure, Result};
use eframe::egui;
use std::{
    collections::VecDeque,
    io::{self, BufReader, Read, Write},
    net::{Shutdown, TcpStream, ToSocketAddrs},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        Arc, Condvar, Mutex,
    },
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

pub const MAX_CLIPBOARD: usize = 1 << 20;
const MAX_QUEUE: usize = 8 << 20;
/// Some servers ask their user to accept the connection first.
const ACCEPT_TIMEOUT: Duration = Duration::from_secs(60);
const WRITE_TIMEOUT: Duration = Duration::from_secs(20);
/// Fast servers would otherwise answer hundreds of requests per second.
const REQUEST_GAP: Duration = Duration::from_millis(10);
const REPAINT_GAP: Duration = Duration::from_millis(50);

#[derive(Clone)]
pub struct Target {
    pub host: String,
    pub port: u16,
    pub timeout: Duration,
    pub ipv4_only: bool,
    /// List of trusted servers.
    pub known: PathBuf,
    /// Encodings to ask for, preferred first.
    pub encodings: &'static [i32],
}
impl Target {
    fn key(&self) -> String {
        format!("vnc {}:{}", self.host.to_lowercase(), self.port)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Connecting(&'static str),
    Login(Need),
    /// The user must decide whether to trust the server.
    Trust(Question),
    Connected,
    Failed(String),
}

#[derive(Debug, PartialEq)]
pub enum Send {
    Key(bool, u32),
    Pointer { mask: u8, x: u16, y: u16 },
    Bytes(Vec<u8>),
}

#[derive(Default)]
pub struct Queue {
    items: VecDeque<Send>,
    size: usize,
    closed: bool,
}
impl Queue {
    pub fn push(&mut self, item: Send) {
        if let (
            Send::Pointer { mask, .. },
            Some(Send::Pointer {
                mask: last_mask, ..
            }),
        ) = (&item, self.items.back())
        {
            // Only the last of several moves matters. Keep the button changes.
            let before = self.items.iter().rev().nth(1);
            if mask == last_mask
                && matches!(before, Some(Send::Pointer { mask: m, .. }) if m == mask)
            {
                self.items.pop_back();
                self.size -= 16;
            }
        }
        self.size += match &item {
            Send::Bytes(b) => b.len(),
            _ => 16,
        };
        self.items.push_back(item);
        if self.size > MAX_QUEUE {
            // The server stopped reading. The writer ends the connection.
            self.closed = true;
        }
    }
    #[cfg(test)]
    pub fn items(&self) -> Vec<&Send> {
        self.items.iter().collect()
    }
}

pub struct Shared {
    pub screen: Mutex<Screen>,
    pub name: Mutex<String>,
    pub clipboard: Mutex<Option<(Instant, String)>>,
    pub safety: Mutex<Option<Safety>>,
    /// Status of a size request that the server refused.
    pub refused: Mutex<Option<u16>>,
    /// Clipboard text that the server may ask for.
    offer: Mutex<Zeroizing<String>>,
    /// Set once the server supports the extended clipboard. Holds its flags.
    extended: AtomicU32,
    /// Last egui pass that showed this session.
    pub shown: AtomicU64,
    /// The window that shows this session. Each window counts its own passes.
    pub viewport: Mutex<egui::ViewportId>,
    state: Mutex<State>,
    queue: Mutex<Queue>,
    wake: Condvar,
    stop: AtomicBool,
    // All threads use one handle. On Windows, shutdown can fail on a duplicated socket.
    socket: Mutex<Option<Arc<TcpStream>>>,
    ctx: egui::Context,
}
impl Shared {
    pub fn state(&self) -> State {
        lock(&self.state).clone()
    }
    pub fn set_state(&self, state: State) {
        *lock(&self.state) = state;
        self.ctx.request_repaint_of(*lock(&self.viewport));
    }
    pub fn send(&self, item: Send) {
        lock(&self.queue).push(item);
        self.wake.notify_one();
    }
    pub fn send_clipboard(&self, text: &str) {
        let flags = self.extended.load(Ordering::Relaxed);
        if flags & (clip::NOTIFY | clip::PROVIDE) == 0 {
            return self.send(Send::Bytes(cut_text(text)));
        }
        let text: String = text.chars().take(MAX_CLIPBOARD / 4).collect();
        self.send(Send::Bytes(if flags & clip::NOTIFY != 0 {
            // The server fetches the text when a remote program pastes it.
            clip::notify(!text.is_empty())
        } else {
            clip::provide(&text)
        }));
        *lock(&self.offer) = Zeroizing::new(text);
    }
    fn hidden(&self) -> bool {
        let window = *lock(&self.viewport);
        self.ctx.cumulative_pass_nr_for(window) > self.shown.load(Ordering::Relaxed) + 1
    }
    fn repaint(&self) {
        if self.hidden() {
            // Another tab is open. Its frame rate should not follow this screen.
            self.ctx
                .request_repaint_after_for(Duration::from_millis(500), *lock(&self.viewport))
        } else {
            self.ctx.request_repaint_of(*lock(&self.viewport))
        }
    }
    fn close(&self) {
        lock(&self.queue).closed = true;
        self.wake.notify_all();
        if let Some(socket) = lock(&self.socket).take() {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }
}

/// Dropping the session closes the socket, which ends both threads.
pub struct Session {
    pub shared: Arc<Shared>,
}
impl Session {
    pub fn start(
        target: Target,
        user: String,
        password: Zeroizing<String>,
        ctx: &egui::Context,
    ) -> Self {
        let shared = Arc::new(Shared {
            screen: Default::default(),
            name: Default::default(),
            clipboard: Default::default(),
            safety: Default::default(),
            refused: Default::default(),
            offer: Default::default(),
            extended: Default::default(),
            shown: AtomicU64::new(ctx.cumulative_pass_nr()),
            viewport: Mutex::new(ctx.viewport_id()),
            state: Mutex::new(State::Connecting("Connecting")),
            queue: Default::default(),
            wake: Default::default(),
            stop: Default::default(),
            socket: Default::default(),
            ctx: ctx.clone(),
        });
        let worker = shared.clone();
        std::thread::spawn(move || {
            // A defect in a picture decoder must not leave a frozen screen that looks connected.
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run(&worker, &target, &user, password)
            }))
            .unwrap_or_else(|_| Err(anyhow!("The viewer could not process the server's data")));
            worker.close();
            if worker.stopped() {
                return;
            }
            if let Err(e) = result {
                worker.set_state(match e.downcast::<Need>() {
                    Ok(need) => State::Login(need),
                    Err(e) => match e.downcast::<Question>() {
                        Ok(question) => State::Trust(question),
                        Err(e) => State::Failed(describe(&e)),
                    },
                });
            }
        });
        Self { shared }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.close();
    }
}

fn describe(e: &anyhow::Error) -> String {
    match e.downcast_ref::<io::Error>().map(io::Error::kind) {
        Some(io::ErrorKind::UnexpectedEof) => "The server closed the connection.".into(),
        Some(io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {
            "The server did not answer in time. Check the port and try again.".into()
        }
        Some(io::ErrorKind::InvalidData) => format!("{e:#}"),
        Some(_) => "The connection was lost. Check the network and reconnect.".into(),
        None => format!("{e:#}"),
    }
}

/// All threads use one handle, so closing it reaches every one of them.
struct Socket(Arc<TcpStream>);
impl Read for Socket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (&*self.0).read(buf)
    }
}
impl Write for Socket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        (&*self.0).write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        (&*self.0).flush()
    }
}

fn run(
    shared: &Arc<Shared>,
    target: &Target,
    user: &str,
    password: Zeroizing<String>,
) -> Result<()> {
    let mut vencrypt = true;
    let key = target.key();
    let (stream, init) = loop {
        let stream = Arc::new(connect(target)?);
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(target.timeout))?;
        stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
        // Find out about a dead link even when the remote screen is idle.
        let keepalive = socket2::TcpKeepalive::new()
            .with_time(Duration::from_secs(30))
            .with_interval(Duration::from_secs(10));
        let _ = socket2::SockRef::from(&*stream).set_tcp_keepalive(&keepalive);
        *lock(&shared.socket) = Some(stream.clone());
        // The tab may have closed before the socket was stored.
        if shared.stopped() {
            return Ok(());
        }
        shared.set_state(State::Connecting("Signing in"));
        let login = Login {
            host: &target.host,
            user,
            password: &password,
            key: &key,
            known: &target.known,
            local: stream.peer_addr()?.ip().is_loopback(),
            vencrypt,
        };
        let input = BufReader::with_capacity(1 << 16, Socket(stream.clone()));
        let output = Socket(stream.clone());
        match handshake(Box::new(input), Box::new(output), &login, || {
            shared.set_state(State::Connecting("Waiting for the server"));
            stream.set_read_timeout(Some(ACCEPT_TIMEOUT))
        }) {
            Err(e) if vencrypt && e.is::<WithoutVencrypt>() => {
                vencrypt = false;
                let _ = stream.shutdown(Shutdown::Both);
            }
            init => break (stream, init?),
        }
    };
    drop(password);
    stream.set_read_timeout(None)?;
    let size = (init.w as usize, init.h as usize);
    lock(&shared.screen).resize(size.0, size.1)?;
    *lock(&shared.name) = init.name;
    *lock(&shared.safety) = Some(init.safety);
    shared.send(Send::Bytes(setup(target.encodings)));
    shared.send(Send::Bytes(request(false, size)));
    let sender = shared.clone();
    let mut output: Output<'static> = init.output;
    std::thread::spawn(move || {
        let _ = write_loop(&sender, &mut output);
        // Also ends the reader when the server stopped accepting input.
        let _ = stream.shutdown(Shutdown::Both);
    });
    shared.set_state(State::Connected);
    let mut input = init.input;
    read_loop(shared, &mut input)
}

fn connect(target: &Target) -> Result<TcpStream> {
    let Target { host, port, .. } = target;
    let addresses: Vec<_> = (host.as_str(), *port)
        .to_socket_addrs()
        .map_err(|_| anyhow!("Could not find {host}. Check the host name and the network."))?
        .filter(|a| a.is_ipv4() || !target.ipv4_only)
        .take(4)
        .collect();
    let mut last = None;
    for address in addresses {
        match TcpStream::connect_timeout(&address, target.timeout) {
            Ok(stream) => return Ok(stream),
            Err(e) => last = Some(e.kind()),
        }
    }
    match last {
        None => bail!("{host} has no usable address. Check the IPv4 only setting."),
        Some(io::ErrorKind::ConnectionRefused) => bail!(
            "{host} refused port {port}. Check that the VNC server is running. Display :1 uses port 5901."
        ),
        Some(io::ErrorKind::TimedOut) => {
            bail!("{host} did not answer on port {port}. Check the address, port and firewall.")
        }
        Some(_) => bail!("Could not reach {host} on port {port}. Check the network."),
    }
}

/// SetPixelFormat for 32 bits in the order red, green, blue, unused. Then SetEncodings.
fn setup(encodings: &[i32]) -> Vec<u8> {
    let mut b = vec![
        0, 0, 0, 0, 32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 0, 8, 16, 0, 0, 0,
    ];
    b.extend([2, 0]);
    b.extend((encodings.len() as u16).to_be_bytes());
    for encoding in encodings {
        b.extend(encoding.to_be_bytes());
    }
    b
}

fn request(incremental: bool, (w, h): (usize, usize)) -> Vec<u8> {
    let mut b = vec![3, incremental as u8, 0, 0, 0, 0];
    b.extend((w as u16).to_be_bytes());
    b.extend((h as u16).to_be_bytes());
    b
}

/// SetDesktopSize with one screen that fills the desktop. `first` is the present first screen.
pub fn set_size(w: u16, h: u16, first: [u8; 16]) -> Vec<u8> {
    let mut b = vec![251, 0];
    b.extend([w, h].iter().flat_map(|n| n.to_be_bytes()));
    b.extend([1, 0]);
    b.extend(&first[..4]);
    b.extend([0, 0, w, h].iter().flat_map(|n| n.to_be_bytes()));
    b.extend(&first[12..]);
    b
}

pub fn cut_text(text: &str) -> Vec<u8> {
    let text: Vec<u8> = text
        .chars()
        .filter(|c| *c != '\r')
        .map(|c| u8::try_from(c as u32).unwrap_or(b'?'))
        .take(MAX_CLIPBOARD)
        .collect();
    let mut b = vec![6, 0, 0, 0];
    b.extend((text.len() as u32).to_be_bytes());
    b.extend(text);
    b
}

fn size(shared: &Shared) -> (usize, usize) {
    let s = lock(&shared.screen);
    (s.w, s.h)
}
fn read_loop(shared: &Shared, r: &mut impl Read) -> Result<()> {
    let mut decoder = Decoder::default();
    let mut requested = Instant::now();
    let mut painted = Instant::now();
    loop {
        match u8(r)? {
            0 => {
                // Ask for the next picture before this one is read, so that it is under way
                // meanwhile. The server sends only what changes after this one.
                let early = requested.elapsed() >= REQUEST_GAP;
                if early {
                    requested = Instant::now();
                    shared.send(Send::Bytes(request(true, size(shared))));
                }
                let update = decoder.update(r, &shared.screen, &mut || {
                    if painted.elapsed() > REPAINT_GAP {
                        painted = Instant::now();
                        shared.repaint();
                    }
                })?;
                if let Some(name) = update.name {
                    *lock(&shared.name) = name;
                }
                if update.refused.is_some() {
                    *lock(&shared.refused) = update.refused;
                }
                painted = Instant::now();
                shared.repaint();
                // At most one request for changes is open, so the server sets the pace. An early
                // request does not cover the new size of the screen.
                if !early || update.resized {
                    std::thread::sleep(REQUEST_GAP.saturating_sub(requested.elapsed()));
                    requested = Instant::now();
                    shared.send(Send::Bytes(request(!update.resized, size(shared))));
                }
            }
            1 => {
                bytes(r, 3, 3)?;
                let colors = u16(r)? as usize;
                bytes(r, colors * 6, usize::MAX)?;
            }
            2 => {}
            3 => {
                bytes(r, 3, 3)?;
                let len = u32(r)? as i32;
                let extended = len < 0;
                let len = len.unsigned_abs() as usize;
                ensure!(
                    len <= i32::MAX as usize,
                    "The server sent an invalid clipboard"
                );
                if len > MAX_CLIPBOARD {
                    let skipped = io::copy(&mut r.take(len as u64), &mut io::sink())?;
                    if skipped < len as u64 {
                        return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
                    }
                    continue;
                }
                if extended {
                    let data = bytes(r, len, MAX_CLIPBOARD)?;
                    match clip::parse(&data)? {
                        clip::Message::Caps(flags) => {
                            shared.extended.store(flags, Ordering::Relaxed);
                            shared.send(Send::Bytes(clip::caps()));
                        }
                        clip::Message::Notify(true) => shared.send(Send::Bytes(clip::request())),
                        clip::Message::Request => {
                            let offer = lock(&shared.offer).clone();
                            shared.send(Send::Bytes(clip::provide(&offer)));
                        }
                        clip::Message::Peek => {
                            let text = !lock(&shared.offer).is_empty();
                            shared.send(Send::Bytes(clip::notify(text)));
                        }
                        clip::Message::Text(text) => {
                            *lock(&shared.clipboard) = Some((Instant::now(), text));
                            shared.repaint();
                        }
                        clip::Message::Notify(false) | clip::Message::Other => {}
                    }
                    continue;
                }
                let text = bytes(r, len, MAX_CLIPBOARD)?
                    .into_iter()
                    .filter(|b| *b != 0)
                    .map(char::from)
                    .collect();
                *lock(&shared.clipboard) = Some((Instant::now(), text));
                shared.repaint();
            }
            n => bail!("The server sent the unknown message {n}. Reconnect to continue."),
        }
    }
}

fn write_loop(shared: &Shared, w: &mut impl Write) -> Result<()> {
    let mut keys: Vec<u32> = Vec::new();
    let mut pointer = (0, 0, 0);
    let mut out = Vec::new();
    loop {
        let mut items = {
            let mut queue = lock(&shared.queue);
            loop {
                if queue.closed {
                    return Ok(());
                }
                if !queue.items.is_empty() {
                    break;
                }
                let holding = !keys.is_empty() || pointer.0 != 0;
                queue = if holding {
                    let wait = Duration::from_millis(250);
                    let guard = shared.wake.wait_timeout(queue, wait);
                    guard.unwrap_or_else(|e| e.into_inner()).0
                } else {
                    let guard = shared.wake.wait(queue);
                    guard.unwrap_or_else(|e| e.into_inner())
                };
                if holding && queue.items.is_empty() {
                    break;
                }
            }
            queue.size = 0;
            std::mem::take(&mut queue.items)
        };
        // A hidden tab gets no key or button releases from the UI.
        if items.is_empty() && shared.hidden() {
            items.extend(keys.iter().map(|k| Send::Key(false, *k)));
            if pointer.0 != 0 {
                let (_, x, y) = pointer;
                items.push_back(Send::Pointer { mask: 0, x, y });
            }
        }
        out.clear();
        for item in items {
            match item {
                Send::Key(down, sym) => {
                    keys.retain(|k| *k != sym);
                    if down {
                        keys.push(sym);
                    }
                    out.extend([4, down as u8, 0, 0]);
                    out.extend(sym.to_be_bytes());
                }
                Send::Pointer { mask, x, y } => {
                    pointer = (mask, x, y);
                    out.extend([5, mask]);
                    out.extend(x.to_be_bytes());
                    out.extend(y.to_be_bytes());
                }
                Send::Bytes(b) => out.extend(b),
            }
        }
        w.write_all(&out)?;
    }
}
