//! SFTP v3 client. Several handles share one connection, so browsing works during transfers.
use super::names;
use crate::{
    remote::{Entry, Features, Progress, Remote},
    stage::{self, Move},
};
use anyhow::{bail, ensure, Context, Result};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fmt,
    io::{Read, Write},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
        Arc, Mutex, MutexGuard,
    },
    thread,
    time::{Duration, Instant},
};

const WINDOW: usize = 64;
/// Small files on their way at the same time.
const LANES: usize = 6;
const CHUNK: usize = 32 * 1024;
const MAX_PACKET: usize = 4 * 1024 * 1024;
const MAX_ENTRIES: usize = 500_000;
const MAX_NAMES: usize = 128 * 1024 * 1024;

const CLOSE: u8 = 4;
const READ: u8 = 5;
const WRITE: u8 = 6;
const LSTAT: u8 = 7;
const FSTAT: u8 = 8;
const SETSTAT: u8 = 9;
const FSETSTAT: u8 = 10;
const OPENDIR: u8 = 11;
const READDIR: u8 = 12;
const REMOVE: u8 = 13;
const MKDIR: u8 = 14;
const RMDIR: u8 = 15;
const REALPATH: u8 = 16;
const STAT: u8 = 17;
const RENAME: u8 = 18;
const EXTENDED: u8 = 200;
const STATUS: u8 = 101;
const HANDLE: u8 = 102;
const DATA: u8 = 103;
const NAME: u8 = 104;
const ATTRS: u8 = 105;

const PUT: u32 = 2;
const CREATE: u32 = 8;
const TRUNCATE: u32 = 16;
const EXCLUSIVE: u32 = 32;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
fn take<'a>(data: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
    ensure!(n <= data.len(), "Truncated SFTP message");
    let (a, b) = data.split_at(n);
    *data = b;
    Ok(a)
}
fn num(data: &mut &[u8]) -> Result<u32> {
    Ok(u32::from_be_bytes(take(data, 4)?.try_into()?))
}
fn string<'a>(data: &mut &'a [u8]) -> Result<&'a [u8]> {
    let n = num(data)?;
    take(data, n as usize)
}
fn put(data: &mut Vec<u8>, value: &[u8]) {
    data.extend((value.len() as u32).to_be_bytes());
    data.extend(value);
}
fn field(value: &[u8]) -> Vec<u8> {
    let mut data = Vec::with_capacity(value.len() + 24);
    put(&mut data, value);
    data
}
fn path_field(path: &str) -> Vec<u8> {
    field(&names::bytes(path))
}

#[derive(Clone, Copy, Debug, Default)]
struct Attrs {
    size: Option<u64>,
    owner: Option<(u32, u32)>,
    mode: Option<u32>,
    modified: Option<u32>,
}
impl Attrs {
    fn parse(data: &mut &[u8]) -> Result<Self> {
        let flags = num(data)?;
        let mut a = Self::default();
        if flags & 1 != 0 {
            a.size = Some(u64::from_be_bytes(take(data, 8)?.try_into()?));
        }
        if flags & 2 != 0 {
            a.owner = Some((num(data)?, num(data)?));
        }
        if flags & 4 != 0 {
            a.mode = Some(num(data)?);
        }
        if flags & 8 != 0 {
            num(data)?;
            a.modified = Some(num(data)?);
        }
        if flags & 0x8000_0000 != 0 {
            for _ in 0..num(data)? {
                string(data)?;
                string(data)?;
            }
        }
        Ok(a)
    }
    fn kind(&self) -> Option<u32> {
        self.mode.map(|m| m & 0o170000).filter(|&k| k != 0)
    }
    fn folder(&self) -> bool {
        self.kind() == Some(0o040000)
    }
    fn link(&self) -> bool {
        self.kind() == Some(0o120000)
    }
    fn entry(&self, name: String) -> Entry {
        Entry {
            name,
            folder: self.folder(),
            link: self.link(),
            size: self.size,
            modified: self.modified.map(i64::from),
            mode: self.mode.map(|m| m & 0o7777),
            id: None,
        }
    }
}
fn entry(data: &mut &[u8]) -> Result<Entry> {
    let name = names::text(string(data)?);
    let long = string(data)?;
    let attrs = Attrs::parse(data)?;
    let mut entry = attrs.entry(name);
    if attrs.kind().is_none() {
        entry.folder = long.starts_with(b"d");
        entry.link = long.starts_with(b"l");
    }
    Ok(entry)
}

#[derive(Debug)]
pub struct Status {
    code: u32,
    text: String,
}
impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let (text, known) = match self.code {
            1 => ("Unexpected end of file", "End of file"),
            2 => ("No such file or folder", "No such file"),
            3 => ("Permission denied", "Permission denied"),
            4 => ("The server refused the operation", "Failure"),
            8 => (
                "The server does not support this operation",
                "Operation unsupported",
            ),
            _ => ("The server reported an error", ""),
        };
        f.write_str(text)?;
        if !self.text.is_empty() && self.text != known {
            write!(f, " ({})", self.text)?
        }
        Ok(())
    }
}
impl std::error::Error for Status {}

struct Packet {
    kind: u8,
    body: Vec<u8>,
}
impl Packet {
    fn status(&self) -> Result<Status> {
        let mut body = self.body.as_slice();
        let code = num(&mut body)?;
        // Old servers omit the text.
        let text = String::from_utf8_lossy(string(&mut body).unwrap_or_default());
        Ok(Status {
            code,
            text: names::shown(text.trim()).chars().take(300).collect(),
        })
    }
    fn done(self) -> Result<()> {
        ensure!(self.kind == STATUS, "Unexpected SFTP response");
        let status = self.status()?;
        if status.code != 0 {
            return Err(status.into());
        }
        Ok(())
    }
    fn expect(self, kind: u8) -> Result<Vec<u8>> {
        if self.kind == STATUS {
            let status = self.status()?;
            ensure!(status.code != 0, "Unexpected SFTP response");
            return Err(status.into());
        }
        ensure!(self.kind == kind, "Unexpected SFTP response");
        Ok(self.body)
    }
    /// None means end of file.
    fn next(self, kind: u8) -> Result<Option<Vec<u8>>> {
        if self.kind == STATUS && self.status()?.code == 1 {
            return Ok(None);
        }
        self.expect(kind).map(Some)
    }
}

type Reply = (u32, Option<Packet>);
#[derive(Default)]
struct Calls {
    waiting: HashMap<u32, Sender<Reply>>,
    next: u32,
    dead: Option<String>,
}
struct Wire {
    calls: Mutex<Calls>,
    active: Mutex<Instant>,
    /// Open questions to the user. The connection may be silent meanwhile.
    questions: AtomicUsize,
    limit: Duration,
}
impl Wire {
    fn touch(&self) {
        *lock(&self.active) = Instant::now()
    }
    fn fail(&self, reason: &str) {
        let mut calls = lock(&self.calls);
        if calls.dead.is_none() {
            calls.dead = Some(reason.into());
        }
        for (id, tx) in calls.waiting.drain() {
            let _ = tx.send((id, None));
        }
    }
    fn dead(&self) -> Option<String> {
        lock(&self.calls).dead.clone()
    }
    fn read(&self, mut reader: impl Read) -> Result<()> {
        let mut fill = |buffer: &mut [u8], eof: &str| -> Result<()> {
            let mut at = 0;
            while at < buffer.len() {
                match reader.read(&mut buffer[at..]) {
                    Ok(0) => bail!("{eof}"),
                    Ok(n) => at += n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => bail!("{eof}"),
                }
                self.touch()
            }
            Ok(())
        };
        let mut first = true;
        loop {
            let mut len = [0; 4];
            fill(&mut len, "The server closed the connection")?;
            let len = u32::from_be_bytes(len) as usize;
            if first {
                ensure!(
                    (5..=65536).contains(&len),
                    "The server sent text instead of SFTP data. A login script such as .bashrc may print a message. Make it silent for non-interactive logins"
                );
            }
            ensure!(
                (5..=MAX_PACKET).contains(&len),
                "The server sent an invalid SFTP packet"
            );
            let mut raw = vec![0; len];
            fill(&mut raw, "The connection closed inside a message")?;
            let mut body = &raw[1..];
            // The version reply has no request number. It answers request zero.
            let id = if first {
                ensure!(raw[0] == 2, "The server did not start SFTP");
                first = false;
                0
            } else {
                num(&mut body)?
            };
            let packet = Packet {
                kind: raw[0],
                body: body.to_vec(),
            };
            let waiter = lock(&self.calls).waiting.remove(&id);
            // The requester may have given up. Only an unknown number is a protocol error.
            let _ = waiter
                .context("Unexpected SFTP reply identifier")?
                .send((id, Some(packet)));
        }
    }
}
/// Keeps the idle timeout off while the user answers a question.
pub struct Hold(Arc<Wire>);
impl Drop for Hold {
    fn drop(&mut self) {
        self.0.touch();
        self.0.questions.fetch_sub(1, Ordering::Relaxed);
    }
}
pub struct Conn {
    wire: Arc<Wire>,
    out: Sender<Vec<u8>>,
    stop: Box<dyn Fn() + Send + Sync>,
    replace: AtomicBool,
    /// The server refused to replace a file through a temporary one.
    direct: AtomicBool,
}
impl Conn {
    /// `stop` must end both pipes. It runs on a timeout and when the last handle closes.
    pub fn start(
        reader: impl Read + Send + 'static,
        mut writer: impl Write + Send + 'static,
        limit: Duration,
        stop: impl Fn() + Send + Sync + 'static,
    ) -> Arc<Self> {
        let wire = Arc::new(Wire {
            calls: Default::default(),
            active: Mutex::new(Instant::now()),
            questions: AtomicUsize::new(0),
            limit,
        });
        // A stalled network blocks pipe writes. This thread keeps the timeout effective.
        // Request windows bound the queued data.
        let (out, packets) = mpsc::channel::<Vec<u8>>();
        let w = wire.clone();
        thread::spawn(move || {
            for packet in packets {
                if writer
                    .write_all(&packet)
                    .and_then(|_| writer.flush())
                    .is_err()
                {
                    break;
                }
                w.touch()
            }
        });
        let w = wire.clone();
        thread::spawn(move || {
            if let Err(e) = w.read(reader) {
                w.fail(&e.to_string())
            }
        });
        Arc::new(Self {
            wire,
            out,
            stop: Box::new(stop),
            replace: AtomicBool::new(false),
            direct: AtomicBool::new(false),
        })
    }
    pub fn hold(&self) -> Hold {
        self.wire.questions.fetch_add(1, Ordering::Relaxed);
        Hold(self.wire.clone())
    }
    pub fn dead(&self) -> Option<String> {
        self.wire.dead()
    }
    fn fail(&self, reason: &str) {
        self.wire.fail(reason);
        (self.stop)()
    }
}
impl Drop for Conn {
    fn drop(&mut self) {
        (self.stop)()
    }
}

pub struct Sftp {
    conn: Arc<Conn>,
    tx: Sender<Reply>,
    replies: Receiver<Reply>,
    early: HashMap<u32, Packet>,
    dropped: HashSet<u32>,
}
impl Sftp {
    pub fn handshake(conn: Arc<Conn>) -> Result<Self> {
        let mut sftp = Self::share(&conn);
        lock(&conn.wire.calls).waiting.insert(0, sftp.tx.clone());
        // A connection that failed before the line above never answers.
        if let Some(reason) = conn.dead() {
            bail!(reason)
        }
        let _ = conn.out.send(vec![0, 0, 0, 5, 1, 0, 0, 0, 3]);
        let reply = sftp.wait(0)?;
        let mut body = reply.body.as_slice();
        ensure!(
            num(&mut body)? >= 3,
            "The server is too old, SFTP 3 is required"
        );
        while !body.is_empty() {
            let name = string(&mut body)?;
            string(&mut body)?;
            if name == b"posix-rename@openssh.com" {
                conn.replace.store(true, Ordering::Relaxed)
            }
        }
        Ok(sftp)
    }
    /// Another handle on the same connection, for use on another thread.
    pub fn share(conn: &Arc<Conn>) -> Self {
        let (tx, replies) = mpsc::channel();
        Self {
            conn: conn.clone(),
            tx,
            replies,
            early: HashMap::new(),
            dropped: HashSet::new(),
        }
    }
    /// More handles for several small files at once.
    pub fn helpers(conn: &Arc<Conn>) -> Vec<Box<dyn Remote>> {
        let share = |_| Box::new(Self::share(conn)) as Box<dyn Remote>;
        (1..LANES).map(share).collect()
    }
    fn send(&mut self, op: u8, payload: &[u8]) -> Result<u32> {
        let id = {
            let mut calls = lock(&self.conn.wire.calls);
            if let Some(reason) = &calls.dead {
                bail!("{reason}")
            }
            loop {
                calls.next = calls.next.wrapping_add(1);
                if calls.next != 0 && !calls.waiting.contains_key(&calls.next) {
                    break;
                }
            }
            let id = calls.next;
            if calls.waiting.is_empty() {
                self.conn.wire.touch()
            }
            calls.waiting.insert(id, self.tx.clone());
            id
        };
        let mut packet = Vec::with_capacity(payload.len() + 9);
        packet.extend((payload.len() as u32 + 5).to_be_bytes());
        packet.push(op);
        packet.extend(id.to_be_bytes());
        packet.extend(payload);
        let _ = self.conn.out.send(packet);
        Ok(id)
    }
    fn wait(&mut self, id: u32) -> Result<Packet> {
        if let Some(packet) = self.early.remove(&id) {
            return Ok(packet);
        }
        loop {
            match self.replies.recv_timeout(Duration::from_millis(250)) {
                Ok((i, Some(packet))) if i == id => return Ok(packet),
                Ok((i, Some(packet))) => {
                    if !self.dropped.remove(&i) {
                        self.early.insert(i, packet);
                    }
                }
                Ok((_, None)) => bail!(self.conn.dead().unwrap_or("Connection closed".into())),
                Err(RecvTimeoutError::Timeout) => {
                    let wire = &self.conn.wire;
                    if wire.questions.load(Ordering::Relaxed) == 0
                        && lock(&wire.active).elapsed() > wire.limit
                    {
                        let reason = format!(
                            "The server did not respond for {} seconds",
                            wire.limit.as_secs()
                        );
                        self.conn.fail(&reason);
                        bail!(reason)
                    }
                }
                Err(RecvTimeoutError::Disconnected) => bail!("Connection closed"),
            }
        }
    }
    fn forget(&mut self, ids: impl IntoIterator<Item = u32>) {
        for id in ids {
            if self.early.remove(&id).is_none() {
                self.dropped.insert(id);
            }
        }
    }
    fn call(&mut self, op: u8, payload: &[u8]) -> Result<Packet> {
        let id = self.send(op, payload)?;
        self.wait(id)
    }
    fn attrs(&mut self, op: u8, target: &[u8]) -> Result<Attrs> {
        let body = self.call(op, &field(target))?.expect(ATTRS)?;
        Attrs::parse(&mut body.as_slice())
    }
    fn set(&mut self, op: u8, target: &[u8], flag: u32, values: &[u32]) -> Result<()> {
        let mut data = field(target);
        data.extend(flag.to_be_bytes());
        for v in values {
            data.extend(v.to_be_bytes())
        }
        self.call(op, &data)?.done()
    }
    fn handle(&mut self, op: u8, payload: &[u8]) -> Result<Vec<u8>> {
        let body = self.call(op, payload)?.expect(HANDLE)?;
        let handle = string(&mut body.as_slice())?;
        ensure!(handle.len() <= 256, "Invalid file handle");
        Ok(handle.to_vec())
    }
    fn open(&mut self, path: &str, flags: u32) -> Result<Vec<u8>> {
        let mut data = path_field(path);
        data.extend(flags.to_be_bytes());
        data.extend(0u32.to_be_bytes());
        self.handle(3, &data)
    }
    fn close<T>(&mut self, handle: &[u8], result: Result<T>) -> Result<T> {
        let close = self
            .call(CLOSE, &field(handle))
            .and_then(Packet::done)
            .context("The server could not finish the file");
        let value = result?;
        close?;
        Ok(value)
    }
    fn real(&mut self, path: &str) -> Result<String> {
        let body = self.call(REALPATH, &path_field(path))?.expect(NAME)?;
        let mut data = body.as_slice();
        ensure!(num(&mut data)? == 1, "Invalid path response");
        let path = string(&mut data)?;
        ensure!(
            !path.is_empty() && !path.contains(&0),
            "Invalid path response"
        );
        Ok(names::text(path))
    }
    fn rows(&mut self, handle: &[u8]) -> Result<Vec<Entry>> {
        let mut rows = Vec::new();
        let mut bytes = 0;
        let mut flight = VecDeque::new();
        // Large folders take many replies. The window grows only for them.
        let mut window = 2;
        let result = (|| loop {
            while flight.len() < window {
                flight.push_back(self.send(READDIR, &field(handle))?);
            }
            let Some(id) = flight.pop_front() else {
                return Ok(());
            };
            let Some(raw) = self.wait(id)?.next(NAME)? else {
                return Ok(());
            };
            window = (window * 2).min(16);
            let mut data = raw.as_slice();
            let count = num(&mut data)? as usize;
            ensure!(count > 0, "Invalid folder listing");
            for _ in 0..count {
                let row = entry(&mut data)?;
                if row.name == "." || row.name == ".." {
                    continue;
                }
                ensure!(
                    !row.name.is_empty() && !row.name.contains(['/', '\0']),
                    "The server sent an invalid file name"
                );
                bytes += row.name.len();
                ensure!(
                    rows.len() < MAX_ENTRIES && bytes < MAX_NAMES,
                    "This folder has more than {MAX_ENTRIES} items"
                );
                rows.push(row);
            }
        })();
        self.forget(flight);
        result.map(|_| rows)
    }
    // Listings describe the link itself. Find out which links open as folders.
    fn links(&mut self, path: &str, rows: &mut [Entry]) -> Result<()> {
        let links: Vec<_> = (0..rows.len())
            .filter(|&i| rows[i].link)
            .take(5000)
            .collect();
        for batch in links.chunks(WINDOW) {
            let mut ids = Vec::new();
            for &i in batch {
                let target = path_field(&names::join(path, &rows[i].name));
                ids.push((i, self.send(STAT, &target)?));
            }
            for (i, id) in ids {
                let reply = self.wait(id)?.expect(ATTRS);
                if let Ok(a) = reply.and_then(|b| Attrs::parse(&mut b.as_slice())) {
                    rows[i].folder = a.folder();
                    rows[i].size = a.size;
                }
            }
        }
        Ok(())
    }
    fn fetch(
        &mut self,
        handle: &[u8],
        size: u64,
        to: &mut dyn Write,
        progress: &Progress,
    ) -> Result<u64> {
        let mut flight: VecDeque<(u32, u64, usize)> = VecDeque::new();
        let mut next = 0u64;
        let mut done = 0u64;
        let mut chunk = CHUNK;
        let request = |client: &mut Self, offset: u64, len: usize| -> Result<(u32, u64, usize)> {
            let mut data = field(handle);
            data.extend(offset.to_be_bytes());
            data.extend((len as u32).to_be_bytes());
            Ok((client.send(READ, &data)?, offset, len))
        };
        let result = (|| loop {
            // One request goes past the known size. It normally returns the end of the file,
            // and it reads on when the file grew or has no size, such as those in /proc.
            while flight.len() < WINDOW && (next <= size || flight.is_empty()) {
                let len = match size.saturating_sub(next) {
                    0 => chunk,
                    left => left.min(chunk as u64) as usize,
                };
                flight.push_back(request(self, next, len)?);
                next = next.saturating_add(len as u64);
            }
            let Some((id, offset, len)) = flight.pop_front() else {
                return Ok(());
            };
            let Some(raw) = self.wait(id)?.next(DATA)? else {
                return Ok(());
            };
            let mut raw = raw.as_slice();
            let data = string(&mut raw)?;
            ensure!(
                !data.is_empty() && data.len() <= len,
                "The server sent invalid file data"
            );
            to.write_all(data)?;
            done += data.len() as u64;
            progress.add(data.len())?;
            if data.len() < len {
                if next < size {
                    // The server has a smaller limit. Full replies need no extra round trip.
                    chunk = chunk.min(data.len().max(1024));
                }
                let rest = request(self, offset + data.len() as u64, len - data.len())?;
                flight.push_front(rest);
            }
        })();
        self.forget(flight.into_iter().map(|f| f.0));
        result?;
        Ok(done)
    }
    /// The server reported the end of the file before the size it told. Accept it when the file
    /// became shorter, and for files of the kernel, whose size is made up.
    fn ended(&mut self, handle: &[u8], path: &str, done: u64, size: u64) -> Result<()> {
        let now = self.attrs(FSTAT, handle)?.size.unwrap_or(size);
        if now <= done {
            return Ok(());
        }
        let real = self.real(path).unwrap_or_default();
        if ["/proc/", "/sys/"].iter().any(|dir| real.starts_with(dir)) {
            // A second read at this place tells the end of the file from a hiccup.
            let mut data = field(handle);
            data.extend(done.to_be_bytes());
            data.extend(1024u32.to_be_bytes());
            if self.call(READ, &data)?.next(DATA)?.is_none() {
                return Ok(());
            }
        }
        bail!("The server ended the file too early, after {done} of {now} bytes")
    }
    fn store(
        &mut self,
        handle: &[u8],
        from: &mut dyn Read,
        size: u64,
        progress: &Progress,
    ) -> Result<u64> {
        let mut flight: VecDeque<(u32, usize)> = VecDeque::new();
        let mut offset = 0u64;
        let mut buffer = vec![0; CHUNK];
        let result = (|| {
            while offset < size || !flight.is_empty() {
                if offset < size && flight.len() < WINDOW {
                    let n = (size - offset).min(CHUNK as u64) as usize;
                    from.read_exact(&mut buffer[..n]).map_err(|e| {
                        if e.kind() == std::io::ErrorKind::UnexpectedEof {
                            anyhow::anyhow!("The local file became shorter during the upload")
                        } else {
                            e.into()
                        }
                    })?;
                    let mut data = Vec::with_capacity(n + handle.len() + 16);
                    put(&mut data, handle);
                    data.extend(offset.to_be_bytes());
                    put(&mut data, &buffer[..n]);
                    flight.push_back((self.send(WRITE, &data)?, n));
                    offset += n as u64;
                } else if let Some((id, n)) = flight.pop_front() {
                    self.wait(id)?.done()?;
                    progress.add(n)?;
                }
            }
            Ok(offset)
        })();
        // Wait for outstanding writes, so that nothing lands after a cleanup.
        for (id, _) in flight {
            let _ = self.wait(id);
        }
        result
    }
    fn create(
        &mut self,
        path: &str,
        from: &mut dyn Read,
        size: u64,
        progress: &Progress,
    ) -> Result<u64> {
        let handle = match self.open(path, PUT | CREATE | EXCLUSIVE) {
            Ok(h) => h,
            // Version 3 has no code for an existing file.
            Err(_) if self.attrs(LSTAT, &names::bytes(path)).is_ok() => {
                bail!("{} already exists", names::shown(names::base(path)))
            }
            Err(e) => return Err(e),
        };
        let result = self.store(&handle, from, size, progress);
        let result = self.close(&handle, result);
        // This call created the file, so removing the incomplete copy is safe.
        result.map_err(|e| stage::discard(self, path, e))
    }
    /// Open a new file beside `path` with the same owner and permissions.
    fn beside(&mut self, path: &str, old: &Attrs) -> Result<(String, Vec<u8>)> {
        let temp = stage::temporary(path)?;
        let handle = self.open(&temp, PUT | CREATE | EXCLUSIVE)?;
        let result = (|| {
            let new = self.attrs(FSTAT, &handle)?;
            if let Some((user, group)) = old.owner.filter(|_| old.owner != new.owner) {
                self.set(FSETSTAT, &handle, 2, &[user, group])?;
            }
            if let Some(mode) = old.mode {
                self.set(FSETSTAT, &handle, 4, &[mode & 0o7777])?;
            }
            Ok(())
        })();
        match result {
            Ok(()) => Ok((temp, handle)),
            Err(e) => {
                let _ = self.close(&handle, Ok(()));
                let _ = self.remove(&temp, false);
                Err(e)
            }
        }
    }
}
impl stage::Stage for Sftp {
    fn move_to(&mut self, from: &str, to: &str) -> Result<Move> {
        let result = if self.conn.replace.load(Ordering::Relaxed) {
            let mut data = field(b"posix-rename@openssh.com");
            put(&mut data, &names::bytes(from));
            put(&mut data, &names::bytes(to));
            self.call(EXTENDED, &data)?.done()
        } else {
            self.rename(from, to)
        };
        match result {
            Ok(()) => Ok(Move::Done),
            Err(e) if e.downcast_ref::<Status>().is_some() => Ok(Move::NoTarget(e)),
            Err(e) => Err(e),
        }
    }
    fn delete(&mut self, path: &str) -> Result<bool> {
        match self.remove(path, false) {
            Ok(()) => Ok(true),
            Err(e) if e.downcast_ref::<Status>().is_some() => Ok(false),
            Err(e) => Err(e),
        }
    }
}
impl Remote for Sftp {
    fn features(&self) -> Features {
        Features {
            mkdir: true,
            rename: true,
            remove: true,
            chmod: true,
        }
    }
    fn list(&mut self, path: &str) -> Result<(String, Vec<Entry>)> {
        let path = self.real(path)?;
        let handle = self.handle(OPENDIR, &path_field(&path))?;
        let rows = self.rows(&handle);
        let mut rows = self.close(&handle, rows)?;
        self.links(&path, &mut rows)?;
        Ok((path, rows))
    }
    fn stat(&mut self, path: &str) -> Result<Entry> {
        let raw = names::bytes(path);
        let attrs = match self.attrs(STAT, &raw) {
            Ok(a) => a,
            // A dangling link still occupies its name.
            Err(e) => self.attrs(LSTAT, &raw).map_err(|_| e)?,
        };
        Ok(attrs.entry(names::base(path).into()))
    }
    fn download(&mut self, path: &str, to: &mut dyn Write, progress: &Progress) -> Result<u64> {
        // Opening a pipe or device can block the server, so check the type first.
        let attrs = self.attrs(STAT, &names::bytes(path))?;
        ensure!(!attrs.folder(), "This is a folder");
        ensure!(
            attrs.kind().is_none_or(|k| k == 0o100000),
            "This is a device, pipe or socket, not a file"
        );
        let handle = self.open(path, 1)?;
        let size = attrs.size.unwrap_or(0);
        let result = self.fetch(&handle, size, to, progress).and_then(|done| {
            if done < size {
                self.ended(&handle, path, done, size)?
            }
            Ok(done)
        });
        self.close(&handle, result)
    }
    fn upload(
        &mut self,
        path: &str,
        from: &mut dyn Read,
        size: u64,
        overwrite: bool,
        progress: &Progress,
    ) -> Result<u64> {
        if !overwrite {
            return self.create(path, from, size, progress);
        }
        // Write through a link instead of replacing it with a file.
        let link = self
            .attrs(LSTAT, &names::bytes(path))
            .is_ok_and(|a| a.link());
        let path = &if link { self.real(path)? } else { path.into() };
        let Ok(old) = self.attrs(STAT, &names::bytes(path)) else {
            return self.create(path, from, size, progress);
        };
        ensure!(!old.folder(), "A folder with this name exists");
        // Prefer a temporary file and a rename. A lost connection then leaves the old file
        // intact. This needs a writable folder and the right to keep the owner. Without them the
        // only way is to truncate the file: owner and permissions stay, but a failure leaves it incomplete.
        if !self.conn.direct.load(Ordering::Relaxed) {
            if let Ok((temp, handle)) = self.beside(path, &old) {
                let result = self.store(&handle, from, size, progress);
                let result = self.close(&handle, result).and_then(|n| {
                    let stored = self.attrs(STAT, &names::bytes(&temp))?.size;
                    if let Some(stored) = stored.filter(|s| *s != size) {
                        bail!("The server has {stored} of {size} bytes. The old file is unchanged")
                    }
                    // The last moment to cancel.
                    progress.add(0)?;
                    Ok((n, stored.is_some()))
                });
                let (n, verified) = result.map_err(|e| stage::discard(self, &temp, e))?;
                if let Err(e) = stage::settle(self, &temp, path, verified) {
                    let refused = e.downcast_ref::<stage::Refused>().is_some();
                    self.conn.direct.fetch_or(refused, Ordering::Relaxed);
                    return Err(e);
                }
                return Ok(n);
            }
        }
        let handle = self.open(path, PUT | CREATE | TRUNCATE)?;
        let result = self.store(&handle, from, size, progress);
        self.close(&handle, result)
            .map_err(|e| stage::damaged(path, e))
    }
    fn mkdir(&mut self, path: &str) -> Result<()> {
        self.set(MKDIR, &names::bytes(path), 0, &[])
    }
    fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        let mut data = path_field(from);
        put(&mut data, &names::bytes(to));
        self.call(RENAME, &data)?.done()
    }
    fn remove(&mut self, path: &str, folder: bool) -> Result<()> {
        self.call(if folder { RMDIR } else { REMOVE }, &path_field(path))?
            .done()
    }
    fn chmod(&mut self, path: &str, mode: u32) -> Result<()> {
        self.set(SETSTAT, &names::bytes(path), 4, &[mode & 0o7777])
    }
    fn set_modified(&mut self, path: &str, time: i64) -> Result<()> {
        let time = u32::try_from(time).context("SFTP cannot store this time")?;
        let now = crate::sftp::transfer::unix(std::time::SystemTime::now());
        let now = u32::try_from(now).unwrap_or(time);
        self.set(SETSTAT, &names::bytes(path), 8, &[now, time])
    }
}
