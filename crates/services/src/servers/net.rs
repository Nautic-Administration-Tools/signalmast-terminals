//! What the three servers share: stopping, limits, counters, the log and network addresses.
use eframe::egui;
use std::{
    collections::{HashMap, VecDeque},
    io::{self, Read, Write},
    net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*},
        Arc, Mutex, MutexGuard,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const LINES: usize = 500;
pub const TICK: Duration = Duration::from_millis(25);
/// A client that stops reading or sending gets this long.
pub const STALL: Duration = Duration::from_secs(30);
/// No transfer may take longer.
pub const LONGEST: Duration = Duration::from_secs(4 * 3600);

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct Shared {
    stop: AtomicBool,
    log: Mutex<VecDeque<String>>,
    pub sent: AtomicU64,
    pub received: AtomicU64,
    pub active: AtomicUsize,
    sockets: Mutex<HashMap<u64, TcpStream>>,
    next: AtomicU64,
    ctx: egui::Context,
}
impl Shared {
    pub fn new(ctx: &egui::Context) -> Arc<Self> {
        Arc::new(Self {
            stop: AtomicBool::new(false),
            log: Default::default(),
            sent: Default::default(),
            received: Default::default(),
            active: Default::default(),
            sockets: Default::default(),
            next: Default::default(),
            ctx: ctx.clone(),
        })
    }
    pub fn stopped(&self) -> bool {
        self.stop.load(SeqCst)
    }
    pub fn log(&self, text: impl Into<String>) {
        // Names from the network cannot forge lines or fill the log.
        let clean = |c: char| if c.is_control() { '?' } else { c };
        let text: String = text.into().chars().take(300).map(clean).collect();
        let mut log = lock(&self.log);
        if log.len() == LINES {
            log.pop_front();
        }
        log.push_back(format!("{}  {text}", clock()));
        drop(log);
        crate::wake::main(&self.ctx);
    }
    pub fn lines(&self) -> Vec<String> {
        lock(&self.log).iter().cloned().collect()
    }
    /// Closes this connection when the server stops.
    pub fn track(self: &Arc<Self>, stream: &TcpStream) -> io::Result<Tracked> {
        let id = self.next.fetch_add(1, Relaxed);
        lock(&self.sockets).insert(id, stream.try_clone()?);
        if self.stopped() {
            let _ = stream.shutdown(Shutdown::Both);
        }
        Ok(Tracked(self.clone(), id))
    }
    fn end(&self) {
        self.stop.store(true, SeqCst);
        for stream in lock(&self.sockets).values() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
    /// Count one client while the result lives. None when there are too many.
    pub fn admit(self: &Arc<Self>, most: usize) -> Option<Admitted> {
        let place = Admitted(self.clone());
        // Too many: dropping the place takes it off the count again.
        (self.active.fetch_add(1, SeqCst) < most).then_some(place)
    }
}
pub struct Tracked(Arc<Shared>, u64);
impl Drop for Tracked {
    fn drop(&mut self) {
        lock(&self.0.sockets).remove(&self.1);
    }
}
pub struct Admitted(Arc<Shared>);
impl Drop for Admitted {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, SeqCst);
        crate::wake::main(&self.0.ctx);
    }
}

/// A started server. Dropping it ends the listener and every connection.
pub struct Running {
    pub shared: Arc<Shared>,
    pub address: SocketAddr,
    thread: Option<JoinHandle<()>>,
}
impl Running {
    pub fn new(shared: Arc<Shared>, address: SocketAddr, thread: JoinHandle<()>) -> Self {
        Self {
            shared,
            address,
            thread: Some(thread),
        }
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        self.shared.end();
        let Some(thread) = self.thread.take() else {
            return;
        };
        // Workers notice within a moment and remove unfinished uploads. A stuck disk must not
        // hold up the window.
        let start = Instant::now();
        while !thread.is_finished() && start.elapsed() < Duration::from_secs(1) {
            thread::sleep(Duration::from_millis(2));
        }
    }
}

/// Finished threads leave the list, so it stays as short as the number of clients.
pub struct Workers(Vec<JoinHandle<()>>);
impl Workers {
    pub fn new() -> Self {
        Self(Vec::new())
    }
    pub fn spawn(&mut self, work: impl FnOnce() + Send + 'static) {
        self.0.retain(|t| !t.is_finished());
        self.0.push(thread::spawn(work));
    }
}
impl Drop for Workers {
    fn drop(&mut self) {
        for thread in self.0.drain(..) {
            let _ = thread.join();
        }
    }
}

pub fn serve(
    listener: TcpListener,
    shared: Arc<Shared>,
    most: usize,
    client: impl Fn(TcpStream, SocketAddr) + Send + Sync + 'static,
) -> io::Result<Running> {
    listener.set_nonblocking(true)?;
    let address = listener.local_addr()?;
    let running = shared.clone();
    let client = Arc::new(client);
    let thread = thread::spawn(move || {
        let mut workers = Workers::new();
        while !shared.stopped() {
            let Ok((stream, peer)) = listener.accept() else {
                thread::sleep(TICK);
                continue;
            };
            let Some(place) = shared.admit(most) else {
                shared.log(format!("{} refused: too many connections", peer.ip()));
                continue;
            };
            widen(&stream);
            let ready = stream
                .set_nonblocking(false)
                .and_then(|()| stream.set_write_timeout(Some(STALL)))
                .and_then(|()| shared.track(&stream));
            let Ok(tracked) = ready else { continue };
            let client = client.clone();
            workers.spawn(move || {
                client(stream, peer);
                drop((tracked, place));
            });
        }
    });
    Ok(Running::new(running, address, thread))
}

/// Write everything. Windows does not wake a blocked write when the connection is shut down, so
/// this never blocks for long and notices a stop.
pub fn send(stream: &mut TcpStream, mut data: &[u8], shared: &Shared) -> io::Result<()> {
    stream.set_nonblocking(true)?;
    let mut since = Instant::now();
    while !data.is_empty() {
        if shared.stopped() || since.elapsed() > STALL {
            return Err(io::ErrorKind::TimedOut.into());
        }
        match stream.write(data) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => {
                data = &data[n..];
                since = Instant::now();
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                crate::net::ready(stream, true, TICK);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    stream.set_nonblocking(false)
}
/// Read what is there. Like [`send`], it does not rely on a shutdown to wake it.
pub fn receive(
    stream: &mut TcpStream,
    buffer: &mut [u8],
    patience: Duration,
    shared: &Shared,
) -> io::Result<usize> {
    let start = Instant::now();
    while !shared.stopped() {
        if crate::net::ready(stream, false, TICK) {
            return stream.read(buffer);
        }
        if start.elapsed() > patience {
            return Err(io::ErrorKind::TimedOut.into());
        }
    }
    Err(io::ErrorKind::ConnectionAborted.into())
}
/// Room to stay busy between two looks at the connection.
pub fn widen(stream: &TcpStream) {
    let _ = socket2::SockRef::from(stream).set_send_buffer_size(1 << 20);
}

/// Accept one connection from this address. Others are turned away.
pub fn accept_from(
    listener: &TcpListener,
    peer: IpAddr,
    patience: Duration,
    shared: &Shared,
) -> io::Result<TcpStream> {
    listener.set_nonblocking(true)?;
    let start = Instant::now();
    while !shared.stopped() && start.elapsed() < patience {
        match listener.accept() {
            Ok((stream, from)) if from.ip() == peer => {
                stream.set_nonblocking(false)?;
                return Ok(stream);
            }
            Ok((_, from)) => shared.log(format!("{} refused on a data port", from.ip())),
            Err(_) => thread::sleep(Duration::from_millis(5)),
        }
    }
    Err(io::ErrorKind::TimedOut.into())
}

/// Year, month, day, hour, minute and second in UTC.
pub fn utc(time: SystemTime) -> (i64, u32, u32, u32, u32, u32) {
    let secs = match time.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    };
    crate::time::civil_time(secs)
}
pub const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

#[cfg(windows)]
fn clock() -> String {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetLocalTime(time: *mut [u16; 8]);
    }
    let mut t = [0u16; 8];
    // SAFETY: SYSTEMTIME is eight 16-bit fields.
    unsafe { GetLocalTime(&mut t) };
    format!("{:02}:{:02}:{:02}", t[4], t[5], t[6])
}
#[cfg(not(windows))]
fn clock() -> String {
    let (.., h, m, s) = utc(SystemTime::now());
    format!("{h:02}:{m:02}:{s:02} UTC")
}

#[derive(Clone, Debug, PartialEq)]
pub struct Interface {
    pub name: String,
    pub address: IpAddr,
}
impl Interface {
    pub fn local() -> Self {
        Self {
            name: "This computer only".into(),
            address: Ipv4Addr::LOCALHOST.into(),
        }
    }
    pub fn label(&self) -> String {
        format!("{} ({})", self.name, self.address)
    }
}

/// This computer first, then each connected network. Link-local addresses are left out.
pub fn interfaces() -> Vec<Interface> {
    let mut all = vec![Interface::local()];
    all.extend(networks().into_iter().filter(|i| match i.address {
        IpAddr::V4(ip) => !ip.is_loopback() && !ip.is_link_local() && !ip.is_unspecified(),
        IpAddr::V6(ip) => {
            !ip.is_loopback() && !ip.is_unspecified() && ip.segments()[0] & 0xffc0 != 0xfe80
        }
    }));
    all
}

#[cfg(windows)]
fn networks() -> Vec<Interface> {
    use windows::Win32::{
        NetworkManagement::{IpHelper::*, Ndis::IfOperStatusUp},
        Networking::WinSock::*,
    };
    let mut found = Vec::new();
    let mut size = 16u32 << 10;
    for _ in 0..4 {
        // u64 storage keeps the records aligned.
        let mut buffer = vec![0u64; size.div_ceil(8) as usize];
        let first = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        // SAFETY: the buffer has at least `size` bytes.
        let status = unsafe {
            GetAdaptersAddresses(AF_UNSPEC.0.into(), flags, None, Some(first), &mut size)
        };
        if status == 111 {
            continue; // ERROR_BUFFER_OVERFLOW: size now holds what is needed.
        }
        if status != 0 {
            break;
        }
        let mut next = first.cast_const();
        // SAFETY: Windows filled linked records that all lie inside `buffer`.
        unsafe {
            while let Some(adapter) = next.as_ref() {
                next = adapter.Next;
                if adapter.OperStatus != IfOperStatusUp {
                    continue;
                }
                let name = adapter.FriendlyName.to_string().unwrap_or_default();
                let mut unicast = adapter.FirstUnicastAddress.cast_const();
                while let Some(u) = unicast.as_ref() {
                    unicast = u.Next;
                    let Some(raw) = u.Address.lpSockaddr.as_ref() else {
                        continue;
                    };
                    let address = match raw.sa_family {
                        AF_INET => {
                            let v4 = &*u.Address.lpSockaddr.cast::<SOCKADDR_IN>();
                            IpAddr::from(v4.sin_addr.S_un.S_addr.to_ne_bytes())
                        }
                        AF_INET6 => {
                            let v6 = &*u.Address.lpSockaddr.cast::<SOCKADDR_IN6>();
                            IpAddr::from(v6.sin6_addr.u.Byte)
                        }
                        _ => continue,
                    };
                    found.push(Interface {
                        name: name.clone(),
                        address,
                    });
                }
            }
        }
        break;
    }
    found.sort_by_key(|i| i.address.is_ipv6());
    found
}
/// The address of the default route. Nothing is sent.
#[cfg(not(windows))]
fn networks() -> Vec<Interface> {
    let address = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).and_then(|s| {
        s.connect(("192.0.2.1", 9))?;
        s.local_addr()
    });
    address
        .map(|a| Interface {
            name: "Network".into(),
            address: a.ip(),
        })
        .into_iter()
        .collect()
}
