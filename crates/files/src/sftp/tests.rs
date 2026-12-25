//! An in-process SFTP server over pipes, a fake `Remote`, and tests that use them.
use super::{
    browser::Browser,
    client::{Conn, Sftp},
    edit::{self, Saved},
    transfer::{Choice, Kind, Task},
    worker::{self, Context, Job, Lanes, Life, Out, Queue, Target, Update},
};
use crate::remote::{Entry, Features, Progress, Remote};
use anyhow::{bail, ensure, Result};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::{Read, Write},
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, Receiver},
        Arc, Mutex, MutexGuard,
    },
    thread,
    time::{Duration, Instant},
};

const FILE: u32 = 0o100644;
const DIR: u32 = 0o040755;
const LINK: u32 = 0o120777;
#[derive(Clone, Default)]
pub(super) struct Node {
    pub(super) mode: u32,
    pub(super) data: Vec<u8>,
    link: String,
    /// The size that STAT reports instead of the real one, and FSTAT too when `sticky`.
    pub(super) claim: Option<u64>,
    pub(super) sticky: bool,
    pub(super) time: u32,
    owner: u32,
}
pub(super) struct Disk {
    pub(super) nodes: BTreeMap<String, Node>,
    /// Largest number of bytes in one read reply.
    chunk: usize,
    /// Hold read and write replies until this many requests are waiting, and reverse them.
    batch: usize,
    most: usize,
    clock: u32,
    /// Refuse writes after this many bytes in one file.
    quota: usize,
    replace: bool,
    /// Every request by its first byte.
    log: Vec<u8>,
    mute: bool,
    /// Time for each request.
    pause: Duration,
}
pub(super) type Shared = Arc<Mutex<Disk>>;
pub(super) fn disk() -> Shared {
    let mut nodes = BTreeMap::new();
    nodes.insert("/".into(), node(DIR));
    nodes.insert("/home".into(), node(DIR));
    Arc::new(Mutex::new(Disk {
        nodes,
        chunk: usize::MAX,
        batch: 1,
        most: 0,
        clock: 1000,
        quota: usize::MAX,
        replace: true,
        log: Vec::new(),
        mute: false,
        pause: Duration::ZERO,
    }))
}
fn node(mode: u32) -> Node {
    Node {
        mode,
        time: 1000,
        ..Default::default()
    }
}
pub(super) fn at(disk: &Shared) -> MutexGuard<'_, Disk> {
    disk.lock().unwrap()
}
pub(super) fn file(disk: &Shared, path: &str, data: &[u8]) {
    let mut n = node(FILE);
    n.data = data.into();
    at(disk).nodes.insert(path.into(), n);
}
pub(super) fn link(disk: &Shared, path: &str, to: &str) {
    let mut n = node(LINK);
    n.link = to.into();
    at(disk).nodes.insert(path.into(), n);
}
pub(super) fn folder(disk: &Shared, path: &str) {
    at(disk).nodes.insert(path.into(), node(DIR));
}
pub(super) fn data(disk: &Shared, path: &str) -> Option<Vec<u8>> {
    at(disk).nodes.get(path).map(|n| n.data.clone())
}
fn text(out: &mut Vec<u8>, s: &[u8]) {
    out.extend((s.len() as u32).to_be_bytes());
    out.extend(s);
}
fn u32_at(b: &mut &[u8]) -> u32 {
    let (a, rest) = b.split_at(4);
    *b = rest;
    u32::from_be_bytes(a.try_into().unwrap())
}
fn u64_at(b: &mut &[u8]) -> u64 {
    (u32_at(b) as u64) << 32 | u32_at(b) as u64
}
fn str_at(b: &mut &[u8]) -> String {
    let n = u32_at(b) as usize;
    let (a, rest) = b.split_at(n);
    *b = rest;
    String::from_utf8(a.into()).unwrap()
}
impl Disk {
    fn follow(&self, path: &str) -> String {
        let mut done = String::new();
        for part in path.split('/').filter(|p| !p.is_empty() && *p != ".") {
            done = format!("{done}/{part}");
            for _ in 0..5 {
                match self.nodes.get(&done) {
                    Some(n) if n.mode == LINK => done = n.link.clone(),
                    _ => break,
                }
            }
        }
        if path == "." {
            "/home".into()
        } else if done.is_empty() {
            "/".into()
        } else {
            done
        }
    }
    fn attrs(n: &Node, open: bool) -> Vec<u8> {
        let claim = n.claim.filter(|_| n.sticky || !open);
        let mut a = 15u32.to_be_bytes().to_vec();
        a.extend(claim.unwrap_or(n.data.len() as u64).to_be_bytes());
        for v in [n.owner, n.owner, n.mode, n.time, n.time] {
            a.extend(v.to_be_bytes())
        }
        a
    }
    fn children(&self, path: &str) -> Vec<String> {
        let prefix = format!("{}/", path.trim_end_matches('/'));
        self.nodes
            .keys()
            .filter(|k| k.starts_with(&prefix) && k.len() > prefix.len())
            .map(|k| k[prefix.len()..].to_owned())
            .filter(|k| !k.contains('/'))
            .collect()
    }
    /// Returns the reply kind and body. Handles are "path" or "path\0position" in `open`.
    fn serve(&mut self, open: &mut HashMap<String, usize>, op: u8, mut b: &[u8]) -> (u8, Vec<u8>) {
        fn status(code: u32) -> (u8, Vec<u8>) {
            let mut s = code.to_be_bytes().to_vec();
            text(&mut s, b"");
            text(&mut s, b"");
            (101, s)
        }
        let b = &mut b;
        let raw = str_at(b);
        let path = if matches!(op, 4 | 5 | 6 | 8 | 10 | 12) {
            raw.clone()
        } else {
            let (dir, name) = raw.rsplit_once('/').unwrap_or(("", &raw));
            if matches!(op, 7 | 13 | 15 | 18) || op == 3 && !self.nodes.contains_key(&raw) {
                let dir = self.follow(dir);
                format!("{}/{name}", dir.trim_end_matches('/'))
            } else {
                self.follow(&raw)
            }
        };
        self.clock += 1;
        match op {
            3 => {
                let flags = u32_at(b);
                let exists = self.nodes.contains_key(&path);
                if exists && flags & 32 != 0 {
                    return status(4);
                }
                if !exists && flags & 8 == 0 {
                    return status(2);
                }
                let clock = self.clock;
                let n = self.nodes.entry(path.clone()).or_insert_with(|| node(FILE));
                if flags & 16 != 0 {
                    n.data.clear()
                }
                if flags & 2 != 0 {
                    n.time = clock
                }
            }
            4 => {
                open.remove(&path);
                return status(0);
            }
            5 => {
                let (offset, len) = (u64_at(b) as usize, u32_at(b) as usize);
                let data = &self.nodes[&path].data;
                if offset >= data.len() {
                    return status(1);
                }
                let end = data.len().min(offset + len.min(self.chunk));
                let mut out = Vec::new();
                text(&mut out, &data[offset..end]);
                return (103, out);
            }
            6 => {
                let offset = u64_at(b) as usize;
                let len = u32_at(b) as usize;
                if offset + len > self.quota {
                    return status(4);
                }
                let data = &mut self.nodes.get_mut(&path).unwrap().data;
                data.resize(data.len().max(offset + len), 0);
                data[offset..offset + len].copy_from_slice(&b[..len]);
                return status(0);
            }
            7 | 8 | 17 => {
                return match self.nodes.get(&path) {
                    Some(n) => (105, Self::attrs(n, op == 8)),
                    None => status(2),
                }
            }
            9 | 10 => {
                let flags = u32_at(b);
                let value = u32_at(b);
                let Some(n) = self.nodes.get_mut(&path) else {
                    return status(2);
                };
                match flags {
                    4 => n.mode = n.mode & 0o170000 | value,
                    8 => n.time = u32_at(b),
                    _ => n.owner = value,
                }
                return status(0);
            }
            11 => {
                if self
                    .nodes
                    .get(&path)
                    .is_none_or(|n| n.mode & 0o170000 != 0o040000)
                {
                    return status(2);
                }
            }
            12 => {
                let rows = self.children(&path);
                let from = open.get_mut(&path).unwrap();
                let rows: Vec<_> = rows.into_iter().skip(*from).take(3).collect();
                *from += 3;
                if rows.is_empty() {
                    return status(1);
                }
                let mut out = (rows.len() as u32).to_be_bytes().to_vec();
                for name in rows {
                    text(&mut out, name.as_bytes());
                    text(&mut out, b"long");
                    let child = format!("{}/{name}", path.trim_end_matches('/'));
                    out.extend(Self::attrs(&self.nodes[&child], false));
                }
                return (104, out);
            }
            13 | 15 => {
                let folder = self
                    .nodes
                    .get(&path)
                    .is_some_and(|n| n.mode & 0o170000 == 0o040000);
                if folder != (op == 15) || !self.children(&path).is_empty() {
                    return status(4);
                }
                return status(if self.nodes.remove(&path).is_some() {
                    0
                } else {
                    2
                });
            }
            14 => {
                if self.nodes.contains_key(&path) {
                    return status(4);
                }
                self.nodes.insert(path, node(DIR));
                return status(0);
            }
            16 => {
                let mut out = 1u32.to_be_bytes().to_vec();
                text(&mut out, path.as_bytes());
                text(&mut out, b"");
                out.extend(0u32.to_be_bytes());
                return (104, out);
            }
            18 | 200 => {
                let (from, to) = if op == 200 {
                    (str_at(b), str_at(b))
                } else {
                    (path, str_at(b))
                };
                if op == 18 && self.nodes.contains_key(&to) {
                    return status(4);
                }
                let Some(n) = self.nodes.remove(&from) else {
                    return status(2);
                };
                self.nodes.insert(to.clone(), n);
                for name in self.nodes.keys().cloned().collect::<Vec<_>>() {
                    if let Some(rest) = name.strip_prefix(&format!("{from}/")) {
                        let n = self.nodes.remove(&name).unwrap();
                        self.nodes.insert(format!("{to}/{rest}"), n);
                    }
                }
                return status(0);
            }
            _ => return status(8),
        }
        open.insert(path.clone(), 0);
        let mut out = Vec::new();
        text(&mut out, path.as_bytes());
        (102, out)
    }
}
fn frame(kind: u8, id: u32, body: &[u8]) -> Vec<u8> {
    let mut p = (body.len() as u32 + 5).to_be_bytes().to_vec();
    p.push(kind);
    p.extend(id.to_be_bytes());
    p.extend(body);
    p
}
fn packet(from: &mut impl Read) -> Option<Vec<u8>> {
    let mut len = [0; 4];
    from.read_exact(&mut len).ok()?;
    let mut raw = vec![0; u32::from_be_bytes(len) as usize];
    from.read_exact(&mut raw).ok()?;
    Some(raw)
}
fn serve(disk: Shared, mut from: impl Read + Send + 'static, mut to: impl Write + Send + 'static) {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        while let Some(p) = packet(&mut from) {
            if tx.send(p).is_err() {
                break;
            }
        }
    });
    thread::spawn(move || {
        if rx.recv().is_err() {
            return;
        }
        let mut hello = Vec::new();
        if at(&disk).replace {
            text(&mut hello, b"posix-rename@openssh.com");
            text(&mut hello, b"1");
        }
        if to.write_all(&frame(2, 3, &hello)).is_err() {
            return;
        }
        let mut open = HashMap::new();
        while let Ok(first) = rx.recv() {
            let mut group = vec![first];
            let batch = at(&disk).batch;
            while group.len() < batch && matches!(group[0][0], 5 | 6) {
                match rx.recv_timeout(Duration::from_millis(30)) {
                    Ok(p) => group.push(p),
                    Err(_) => break,
                }
            }
            let mut replies = Vec::new();
            let pause = at(&disk).pause;
            if !pause.is_zero() {
                thread::sleep(pause)
            }
            for p in &group {
                let mut disk = at(&disk);
                disk.log.push(p[0]);
                disk.most = disk.most.max(group.len());
                if disk.mute {
                    continue;
                }
                let id = u32::from_be_bytes(p[1..5].try_into().unwrap());
                let (kind, body) = disk.serve(&mut open, p[0], &p[5..]);
                replies.push(frame(kind, id, &body));
            }
            for r in replies.iter().rev() {
                if to.write_all(r).is_err() {
                    return;
                }
            }
        }
    });
}
fn conn(disk: &Shared, limit: Duration) -> Arc<Conn> {
    let (server_in, client_out) = std::io::pipe().unwrap();
    let (client_in, server_out) = std::io::pipe().unwrap();
    serve(disk.clone(), server_in, server_out);
    Conn::start(client_in, client_out, limit, || {})
}
pub(super) fn client(disk: &Shared) -> Sftp {
    Sftp::handshake(conn(disk, Duration::from_secs(5))).unwrap()
}
pub(super) fn sample(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i * 31 % 251) as u8).collect()
}

#[test]
fn lists_with_links_and_attributes() -> Result<()> {
    let disk = disk();
    for i in 0..20 {
        file(&disk, &format!("/home/file{i:02}"), &sample(i));
    }
    folder(&disk, "/home/docs");
    link(&disk, "/home/to-docs", "/home/docs");
    link(&disk, "/home/dangling", "/nowhere");
    let (path, rows) = client(&disk).list(".")?;
    assert_eq!((path.as_str(), rows.len()), ("/home", 23));
    let row = |name: &str| rows.iter().find(|r| r.name == name).unwrap();
    assert_eq!(row("file07").size, Some(7));
    assert_eq!(row("file07").mode, Some(0o644));
    assert!(row("docs").folder && !row("docs").link);
    assert!(row("to-docs").folder && row("to-docs").link);
    assert!(!row("dangling").folder && row("dangling").link);
    Ok(())
}
#[test]
fn transfers_are_pipelined_and_survive_short_reordered_replies() -> Result<()> {
    let disk = disk();
    let bytes = sample(1_000_003);
    at(&disk).batch = 16;
    let mut sftp = client(&disk);
    let progress = Progress::default();
    let n = bytes.len() as u64;
    assert_eq!(
        sftp.upload("/home/a", &mut bytes.as_slice(), n, false, &progress)?,
        n
    );
    assert_eq!(data(&disk, "/home/a").unwrap(), bytes);
    assert_eq!(progress.done.load(Ordering::Relaxed), n);
    assert!(at(&disk).most >= 16, "writes must overlap");
    at(&disk).most = 0;
    let mut out = Vec::new();
    assert_eq!(sftp.download("/home/a", &mut out, &progress)?, n);
    assert!(out == bytes);
    assert!(at(&disk).most >= 16, "reads must overlap");
    at(&disk).batch = 1;
    at(&disk).chunk = 1000;
    let mut out = Vec::new();
    sftp.download("/home/a", &mut out, &progress)?;
    assert!(out == bytes, "short reads must not leave gaps");
    // Empty files and connection reuse after all of the above.
    file(&disk, "/home/empty", b"");
    assert_eq!(sftp.download("/home/empty", &mut Vec::new(), &progress)?, 0);
    Ok(())
}
#[test]
fn reports_server_errors_and_cancel() -> Result<()> {
    let disk = disk();
    file(&disk, "/home/a", &sample(200_000));
    let mut sftp = client(&disk);
    let p = Progress::default();
    let fails = |r: Result<u64>, text: &str| {
        let e = format!("{:#}", r.unwrap_err());
        assert!(e.contains(text), "{e}")
    };
    fails(
        sftp.download("/home/no", &mut Vec::new(), &p),
        "No such file",
    );
    fails(sftp.download("/home", &mut Vec::new(), &p), "folder");
    fails(
        sftp.upload("/home/a", &mut &b"x"[..], 1, false, &p),
        "already exists",
    );
    fails(
        sftp.upload("/home/b", &mut &b"x"[..], 9, false, &p),
        "shorter",
    );
    assert!(data(&disk, "/home/b").is_none(), "no partial file");
    at(&disk).nodes.insert("/home/pipe".into(), node(0o010644));
    fails(
        sftp.download("/home/pipe", &mut Vec::new(), &p),
        "device, pipe",
    );
    p.cancel.store(true, Ordering::Relaxed);
    fails(sftp.download("/home/a", &mut Vec::new(), &p), "Canceled");
    // Replies to the canceled reads must not confuse later requests.
    assert_eq!(sftp.stat("/home/a")?.size, Some(200_000));
    let (_, rows) = sftp.list("/home")?;
    assert_eq!(rows.len(), 2);
    Ok(())
}
#[test]
fn overwrite_keeps_the_old_file_until_the_new_one_is_complete() -> Result<()> {
    let disk = disk();
    file(&disk, "/home/real", b"old");
    link(&disk, "/home/a", "/home/real");
    {
        let mut d = at(&disk);
        let n = d.nodes.get_mut("/home/real").unwrap();
        n.mode = 0o100640;
        n.owner = 33;
        d.quota = 100_000;
    }
    let mut sftp = client(&disk);
    let p = Progress::default();
    let new = sample(150_000);
    let failed = sftp.upload("/home/a", &mut new.as_slice(), 150_000, true, &p);
    assert!(failed.is_err());
    assert_eq!(data(&disk, "/home/real").unwrap(), b"old");
    at(&disk).quota = usize::MAX;
    sftp.upload("/home/a", &mut new.as_slice(), 150_000, true, &p)?;
    let d = at(&disk);
    assert_eq!(d.nodes["/home/a"].mode, LINK, "the link stays a link");
    let n = &d.nodes["/home/real"];
    assert_eq!((n.data.len(), n.mode, n.owner), (150_000, 0o100640, 33));
    assert!(!d.nodes.keys().any(|k| k.contains(".signalmast-")));
    drop(d);

    // Without the extension the file is truncated in place.
    let other = self::disk();
    at(&other).replace = false;
    file(&other, "/home/a", b"a longer old text");
    client(&other).upload("/home/a", &mut &b"new"[..], 3, true, &p)?;
    assert_eq!(data(&other, "/home/a").unwrap(), b"new");
    Ok(())
}
#[test]
fn overwrite_without_the_extension_keeps_the_old_file_until_the_end() {
    let disk = disk();
    file(&disk, "/home/a", b"old");
    {
        let mut d = at(&disk);
        d.replace = false;
        d.quota = 100_000;
        d.nodes.get_mut("/home/a").unwrap().mode = 0o100600;
    }
    let mut sftp = client(&disk);
    let p = Progress::default();
    let new = sample(150_000);
    let mut send = || sftp.upload("/home/a", &mut new.as_slice(), 150_000, true, &p);
    assert!(send().is_err());
    assert_eq!(data(&disk, "/home/a").unwrap(), b"old");
    at(&disk).quota = usize::MAX;
    send().unwrap();
    let d = at(&disk);
    assert_eq!(d.nodes["/home/a"].data, new);
    assert_eq!(d.nodes["/home/a"].mode, 0o100600);
    assert!(!d.nodes.keys().any(|k| k.contains(".signalmast-")));
}
/// Answers the handshake, then sends fixed bytes for every request.
fn hostile(hello: Vec<u8>, reply: impl Fn(u32) -> Vec<u8> + Send + 'static) -> Result<Sftp> {
    let (mut server_in, client_out) = std::io::pipe()?;
    let (client_in, mut server_out) = std::io::pipe()?;
    thread::spawn(move || {
        packet(&mut server_in);
        let _ = server_out.write_all(&hello);
        while let Some(p) = packet(&mut server_in) {
            let id = u32::from_be_bytes(p[1..5].try_into().unwrap());
            if server_out.write_all(&reply(id)).is_err() {
                break;
            }
        }
    });
    Sftp::handshake(Conn::start(
        client_in,
        client_out,
        Duration::from_secs(3),
        || {},
    ))
}
#[test]
fn hostile_replies_fail_without_a_panic() {
    let hello = || frame(2, 3, &[]);
    let banner = hostile(b"Welcome to the server\n".to_vec(), |_| vec![])
        .err()
        .unwrap();
    assert!(banner.to_string().contains(".bashrc"));
    assert!(hostile(frame(2, 2, &[]), |_| vec![]).is_err());
    type Bytes = fn(u32) -> Vec<u8>;
    let replies: [(&str, Bytes); 8] = [
        ("wrong number", |id| frame(101, id + 7, &[0; 12])),
        ("huge packet", |_| vec![0xff; 9]),
        ("tiny packet", |_| vec![0, 0, 0, 1, 101]),
        ("truncated body", |id| {
            frame(104, id, &[0, 0, 0, 1, 0, 0, 1, 0, b'x'])
        }),
        ("empty body", |id| frame(104, id, &[])),
        ("many names", |id| frame(104, id, &[0xff; 4])),
        ("wrong kind", |id| frame(103, id, &[0; 8])),
        ("odd status", |id| frame(101, id, &[0, 0])),
    ];
    for (what, reply) in replies {
        let mut sftp = hostile(hello(), reply).unwrap();
        // The reply is refused at once, and not after waiting for a better one.
        let refused = |e: anyhow::Error| {
            let text = format!("{e:#}");
            assert!(!text.contains("did not respond"), "{what}: {text}");
        };
        refused(sftp.list(".").err().expect(what));
        let mut sftp = hostile(hello(), reply).unwrap();
        let r = sftp.download("/x", &mut Vec::new(), &Progress::default());
        refused(r.err().expect(what));
    }
}
#[test]
fn hostile_folder_and_file_data_is_refused() {
    // Real paths and handles, but a name that leaves the folder and too much file data.
    let reply = |id: u32| {
        // Requests 1 to 3 of a listing are REALPATH, OPENDIR and READDIR.
        let mut b = Vec::new();
        match id {
            1 => {
                b.extend(1u32.to_be_bytes());
                text(&mut b, b"/x");
                frame(104, id, &b)
            }
            2 => {
                text(&mut b, b"h");
                frame(102, id, &b)
            }
            _ => {
                b.extend(1u32.to_be_bytes());
                text(&mut b, b"../../evil");
                text(&mut b, b"");
                b.extend(0u32.to_be_bytes());
                frame(104, id, &b)
            }
        }
    };
    let mut sftp = hostile(frame(2, 3, &[]), reply).unwrap();
    let e = sftp.list(".").unwrap_err().to_string();
    assert!(e.contains("invalid file name"), "{e}");
    for n in [0, 40_000] {
        let mut sftp = hostile(frame(2, 3, &[]), move |id| {
            let mut b = Vec::new();
            match id {
                // STAT without attributes, then OPEN, then READ.
                1 => frame(105, id, &[0; 4]),
                2 => {
                    text(&mut b, b"h");
                    frame(102, id, &b)
                }
                _ => {
                    text(&mut b, &vec![1; n]);
                    frame(103, id, &b)
                }
            }
        })
        .unwrap();
        let e = sftp
            .download("/x", &mut Vec::new(), &Progress::default())
            .unwrap_err();
        assert!(e.to_string().contains("invalid file data"), "{e}");
    }
}
#[test]
fn a_silent_server_times_out_unless_the_user_is_asked() {
    let disk = disk();
    let conn = conn(&disk, Duration::from_millis(400));
    let mut sftp = Sftp::handshake(conn.clone()).unwrap();
    at(&disk).mute = true;
    let hold = conn.hold();
    let start = Instant::now();
    let timer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(900));
        drop(hold)
    });
    let e = sftp.stat("/home").unwrap_err().to_string();
    assert!(e.contains("did not respond"), "{e}");
    assert!(start.elapsed() > Duration::from_millis(1200));
    assert!(conn.dead().is_some());
    timer.join().unwrap();
}

/// Worker threads without a UI.
pub(super) struct Rig {
    pub(super) queue: Arc<Queue>,
    events: Receiver<(u64, Update)>,
    next: u64,
}
impl Rig {
    pub(super) fn new(browse: Box<dyn Remote>, transfer: Option<Box<dyn Remote>>) -> Self {
        let lanes = Lanes {
            browse,
            transfer,
            helpers: Vec::new(),
            health: None,
        };
        Self::start(Box::new(move |_| Ok(lanes)))
    }
    pub(super) fn start(connect: worker::Connect) -> Self {
        let (tx, events) = mpsc::channel();
        let queue = Arc::new(Queue::default());
        let context = Context {
            out: Out {
                tx,
                ctx: Default::default(),
                generation: 1,
            },
            life: Arc::new(Life::default()),
        };
        worker::start(connect, context, queue.clone());
        Self {
            queue,
            events,
            next: 0,
        }
    }
    pub(super) fn sftp(disk: &Shared) -> Self {
        Self::shared(conn(disk, Duration::from_secs(5)))
    }
    /// Like a real SFTP tab, with several lanes for small files.
    fn shared(conn: Arc<Conn>) -> Self {
        let lanes = Lanes {
            browse: Box::new(Sftp::handshake(conn.clone()).unwrap()),
            transfer: Some(Box::new(Sftp::share(&conn))),
            helpers: Sftp::helpers(&conn),
            health: Some(Box::new(move || conn.dead())),
        };
        Self::start(Box::new(move |_| Ok(lanes)))
    }
    pub(super) fn until<T>(&self, mut f: impl FnMut(Update) -> Option<T>) -> T {
        loop {
            let (_, update) = self
                .events
                .recv_timeout(Duration::from_secs(30))
                .expect("no update");
            if let Update::Lost(e) = &update {
                panic!("{e}")
            }
            if let Some(value) = f(update) {
                return value;
            }
        }
    }
    /// Run one transfer and answer its conflicts in order.
    pub(super) fn transfer(&mut self, name: &str, kind: Kind, answers: &[(Choice, bool)]) -> Asked {
        self.next += 1;
        let task = Arc::new(Task::new(self.next, name.into(), kind, Default::default()));
        self.queue.task(task.clone());
        let mut names = Vec::new();
        let result = self.until(|u| match u {
            Update::Clash(c) => {
                let answer = answers.get(names.len()).expect("unexpected conflict");
                names.push(c.name.clone());
                c.reply.send(*answer).unwrap();
                None
            }
            Update::Finished(_, r) => Some(r),
            _ => None,
        });
        assert!(
            result.is_err()
                || task.total.load(Ordering::Relaxed) == task.progress.done.load(Ordering::Relaxed)
        );
        names.sort();
        (result, names)
    }
}
pub(super) type Asked = (Result<String, String>, Vec<String>);
impl Drop for Rig {
    fn drop(&mut self) {
        self.queue.close()
    }
}
pub(super) fn down(remote: &str, folder: bool, to: &Path) -> Kind {
    Kind::Download {
        remote: remote.into(),
        folder,
        size: None,
        modified: None,
        to: to.into(),
    }
}
pub(super) fn up(local: &Path, to: &str) -> Kind {
    Kind::Upload {
        local: local.into(),
        to: to.into(),
    }
}
#[test]
fn folders_round_trip_and_conflicts_follow_the_answers() -> Result<()> {
    let disk = disk();
    let dir = tempfile::tempdir()?;
    let src = dir.path().join("src");
    fs::create_dir_all(src.join("sub/deep"))?;
    fs::write(src.join("a.txt"), "one")?;
    fs::write(src.join("b.txt"), "two")?;
    fs::write(src.join("sub/deep/c.bin"), sample(100_000))?;
    let mut rig = Rig::sftp(&disk);
    let (done, asked) = rig.transfer("src", up(&src, "/home"), &[]);
    assert_eq!((done.unwrap().as_str(), asked.len()), ("3 files", 0));
    assert_eq!(
        data(&disk, "/home/src/sub/deep/c.bin").unwrap(),
        sample(100_000)
    );

    // A second upload meets three files. One answer covers the rest.
    fs::write(src.join("a.txt"), "ONE")?;
    let (done, asked) = rig.transfer("src", up(&src, "/home"), &[(Choice::Skip, true)]);
    assert_eq!(
        (done.unwrap().as_str(), asked.len()),
        ("0 files, 3 skipped", 1)
    );
    assert_eq!(data(&disk, "/home/src/a.txt").unwrap(), b"one");
    let a = src.join("a.txt");
    rig.transfer("a.txt", up(&a, "/home/src"), &[(Choice::Rename, false)])
        .0
        .unwrap();
    assert_eq!(data(&disk, "/home/src/a (2).txt").unwrap(), b"ONE");
    rig.transfer("a.txt", up(&a, "/home/src"), &[(Choice::Overwrite, false)])
        .0
        .unwrap();
    assert_eq!(data(&disk, "/home/src/a.txt").unwrap(), b"ONE");

    let to = dir.path().join("to");
    fs::create_dir(&to)?;
    let get = || down("/home/src", true, &to);
    let (done, _) = rig.transfer("src", get(), &[]);
    assert_eq!(done.unwrap(), "4 files");
    assert_eq!(fs::read(to.join("src/sub/deep/c.bin"))?, sample(100_000));
    fs::write(to.join("src/a.txt"), "mine")?;
    let (_, asked) = rig.transfer(
        "a.txt",
        down("/home/src/a.txt", false, &to.join("src")),
        &[(Choice::Rename, false)],
    );
    assert_eq!(asked, ["a.txt"]);
    assert_eq!(fs::read(to.join("src/a.txt"))?, b"mine");
    assert_eq!(fs::read(to.join("src/a (2).txt"))?.len(), 3);
    rig.transfer("src", get(), &[(Choice::Overwrite, true)])
        .0
        .unwrap();
    assert_eq!(fs::read(to.join("src/a.txt"))?, b"ONE");
    let left = fs::read_dir(to.join("src"))?.filter(|e| {
        e.as_ref()
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains(".part")
    });
    assert_eq!(left.count(), 0);
    Ok(())
}
#[test]
fn hostile_names_stay_inside_the_download_folder() -> Result<()> {
    let disk = disk();
    folder(&disk, "/home/x");
    for name in ["..\\..\\up.txt", "NUL", "a:b", "a?b", "A?B", "dot."] {
        file(&disk, &format!("/home/x/{name}"), name.as_bytes());
    }
    link(&disk, "/home/x/loop", "/home/x");
    let dir = tempfile::tempdir()?;
    let to = dir.path().join("in/side");
    fs::create_dir_all(&to)?;
    let to_folder = to.join(super::names::safe("..", cfg!(windows)));
    let (done, asked) = Rig::sftp(&disk).transfer("..", down("/home/x", true, &to), &[]);
    assert_eq!(done.unwrap(), "6 files, 1 link or special item not copied");
    assert!(
        asked.is_empty(),
        "colliding names must not replace each other"
    );
    assert_eq!(fs::read_dir(dir.path())?.count(), 1);
    assert_eq!(fs::read_dir(dir.path().join("in"))?.count(), 1);
    let to = to_folder;
    assert_eq!(fs::read_dir(&to)?.count(), 6);
    if cfg!(windows) {
        assert_eq!(fs::read(to.join("_NUL"))?, b"NUL");
        assert_eq!(fs::read(to.join("dot_"))?, b"dot.");
    }
    Ok(())
}
#[test]
fn a_failed_download_leaves_no_file_and_a_retry_completes() -> Result<()> {
    let disk = disk();
    folder(&disk, "/home/x");
    file(&disk, "/home/x/good", b"good");
    link(&disk, "/home/x/bad", "/home/gone");
    let dir = tempfile::tempdir()?;
    let mut rig = Rig::sftp(&disk);
    let task = Arc::new(Task::new(
        9,
        "x".into(),
        down("/home/x", true, dir.path()),
        Default::default(),
    ));
    rig.queue.task(task.clone());
    let finish = |rig: &mut Rig| {
        rig.until(|u| match u {
            Update::Finished(_, r) => Some(r),
            Update::Clash(_) => panic!("a retry must skip finished files"),
            _ => None,
        })
    };
    let e = finish(&mut rig).unwrap_err();
    assert!(
        e.starts_with("1 of 2 files failed. bad: No such file"),
        "{e}"
    );
    assert_eq!(fs::read_dir(dir.path().join("x"))?.count(), 1);
    file(&disk, "/home/gone", b"back");
    task.reset();
    rig.queue.task(task);
    assert_eq!(finish(&mut rig).unwrap(), "2 files");
    assert_eq!(fs::read(dir.path().join("x/bad"))?, b"back");
    Ok(())
}
#[test]
fn a_retry_keeps_the_local_names() -> Result<()> {
    let disk = disk();
    folder(&disk, "/home/x");
    file(&disk, "/home/x/A.txt", b"upper");
    link(&disk, "/home/x/a.txt", "/home/gone");
    let dir = tempfile::tempdir()?;
    let rig = Rig::sftp(&disk);
    let kind = down("/home/x", true, dir.path());
    let task = Arc::new(Task::new(9, "x".into(), kind, Default::default()));
    let run = || {
        rig.queue.task(task.clone());
        rig.until(|u| match u {
            Update::Finished(_, r) => Some(r),
            Update::Clash(c) => panic!("{} would replace a finished file", c.name),
            _ => None,
        })
    };
    run().unwrap_err();
    // Only the other file is listed now.
    at(&disk).nodes.remove("/home/x/A.txt");
    file(&disk, "/home/gone", b"lower");
    task.reset();
    assert_eq!(run().unwrap(), "1 file");
    assert_eq!(fs::read(dir.path().join("x/A.txt"))?, b"upper");
    assert_eq!(fs::read(dir.path().join("x/a (2).txt"))?, b"lower");
    Ok(())
}
/// A server folder and an empty local folder for transfers with several lanes.
fn many(count: usize) -> (Shared, tempfile::TempDir) {
    let disk = disk();
    folder(&disk, "/home/x");
    for i in 0..count {
        file(&disk, &format!("/home/x/{i:02}"), &sample(100 + i));
    }
    at(&disk).pause = Duration::from_millis(1);
    (disk, tempfile::tempdir().unwrap())
}
fn task(kind: Kind) -> Arc<Task> {
    Arc::new(Task::new(9, "x".into(), kind, Default::default()))
}
fn parts(dir: &Path) -> usize {
    let names = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name());
    names
        .filter(|n| n.to_string_lossy().contains(".part"))
        .count()
}
#[test]
fn several_small_files_go_at_once_beside_a_large_one() -> Result<()> {
    let (disk, dir) = many(30);
    file(&disk, "/home/x/large", &sample(1_000_000));
    let mut rig = Rig::sftp(&disk);
    let together = |disk: &Shared| {
        let log = std::mem::take(&mut at(disk).log);
        let (mut open, mut most) = (0i32, 0);
        for op in log {
            open += (op == 3) as i32 - (op == 4) as i32;
            most = most.max(open);
        }
        most
    };
    let (done, _) = rig.transfer("x", down("/home/x", true, dir.path()), &[]);
    assert_eq!(done.unwrap(), "31 files");
    let most = together(&disk);
    assert!((3..=6).contains(&most), "{most}");
    let there = dir.path().join("x");
    let (done, _) = rig.transfer("y", up(&there, "/home"), &[]);
    assert_eq!(done.unwrap(), "31 files");
    let most = together(&disk);
    assert!((3..=6).contains(&most), "{most}");
    for i in 0..30 {
        let name = format!("{i:02}");
        assert_eq!(fs::read(there.join(&name))?, sample(100 + i));
        assert_eq!(
            data(&disk, &format!("/home/y/{name}")).unwrap(),
            sample(100 + i)
        );
    }
    assert_eq!(data(&disk, "/home/y/large").unwrap(), sample(1_000_000));
    Ok(())
}
#[test]
fn several_lanes_ask_one_question_at_a_time() -> Result<()> {
    let (disk, dir) = many(12);
    // "Keep both" must not take the name of a file that is still to come.
    file(&disk, "/home/x/00 (2)", b"other");
    let to = dir.path().join("x");
    fs::create_dir(&to)?;
    for i in 0..12 {
        fs::write(to.join(format!("{i:02}")), "mine")?;
    }
    let rig = Rig::sftp(&disk);
    let task = task(down("/home/x", true, dir.path()));
    rig.queue.task(task.clone());
    let mut asked = Vec::new();
    let done = loop {
        let (_, update) = rig.events.recv_timeout(Duration::from_secs(30))?;
        let clash = match update {
            Update::Clash(c) => c,
            Update::Finished(_, r) => break r,
            _ => continue,
        };
        thread::sleep(Duration::from_millis(20));
        assert!(rig.events.try_recv().is_err(), "a second question");
        let n: usize = clash.name.parse()?;
        let choice = [Choice::Rename, Choice::Skip, Choice::Overwrite][n % 3];
        clash.reply.send((choice, false)).unwrap();
        asked.push(n);
    };
    asked.sort();
    assert_eq!(asked, (0..12).collect::<Vec<_>>());
    assert_eq!(done.unwrap(), "9 files, 4 skipped");
    assert_eq!(task.done(), task.total.load(Ordering::Relaxed));
    for i in 0..12 {
        let kept = if i % 3 == 2 {
            sample(100 + i)
        } else {
            b"mine".to_vec()
        };
        assert_eq!(fs::read(to.join(format!("{i:02}")))?, kept, "{i}");
    }
    assert_eq!(fs::read(to.join("00 (2)"))?, b"other");
    assert_eq!(fs::read(to.join("00 (3)"))?, sample(100));
    assert_eq!(fs::read(to.join("03 (2)"))?, sample(103));
    // One answer for all covers the lanes that wait with their own question.
    let (done, asked) = Rig::sftp(&disk).transfer(
        "x",
        down("/home/x", true, dir.path()),
        &[(Choice::Overwrite, true)],
    );
    assert_eq!((done.unwrap().as_str(), asked.len()), ("13 files", 1));
    Ok(())
}
#[test]
fn cancel_stops_all_lanes_and_a_retry_finishes() -> Result<()> {
    let (disk, dir) = many(60);
    let to = dir.path().join("x");
    let rig = Rig::sftp(&disk);
    let task = task(down("/home/x", true, dir.path()));
    let finish = || {
        rig.until(|u| match u {
            Update::Finished(_, r) => Some(r),
            Update::Clash(c) => panic!("question about {}", c.name),
            _ => None,
        })
    };
    rig.queue.task(task.clone());
    while task.finished.load(Ordering::Relaxed) < 5 {
        thread::sleep(Duration::from_millis(1));
    }
    task.cancel();
    assert_eq!(finish().unwrap_err(), "Canceled");
    let count = fs::read_dir(&to)?.count();
    assert!((5..60).contains(&count), "{count}");
    assert_eq!(parts(&to), 0);
    // Finished files are not copied again, so nothing is in the way.
    task.reset();
    rig.queue.task(task.clone());
    assert_eq!(finish().unwrap(), "60 files");
    assert_eq!(fs::read_dir(&to)?.count(), 60);
    assert_eq!(task.done(), task.total.load(Ordering::Relaxed));

    // Closing a question cancels the lanes that wait for it as well.
    task.reset();
    let again = self::task(down("/home/x", true, dir.path()));
    rig.queue.task(again);
    drop(rig.until(|u| match u {
        Update::Clash(c) => Some(c),
        _ => None,
    }));
    assert_eq!(finish().unwrap_err(), "Canceled");
    Ok(())
}
#[test]
fn a_failing_file_does_not_stop_the_other_lanes() -> Result<()> {
    let (disk, dir) = many(20);
    for name in ["05", "11"] {
        link(&disk, &format!("/home/x/{name}"), "/home/gone");
    }
    let rig = Rig::sftp(&disk);
    let task = task(down("/home/x", true, dir.path()));
    let run = || {
        rig.queue.task(task.clone());
        rig.until(|u| match u {
            Update::Finished(_, r) => Some(r),
            Update::Clash(c) => panic!("question about {}", c.name),
            _ => None,
        })
    };
    let e = run().unwrap_err();
    assert!(
        e.starts_with("2 of 20 files failed. 05: No such file"),
        "{e}"
    );
    let to = dir.path().join("x");
    assert_eq!((fs::read_dir(&to)?.count(), parts(&to)), (18, 0));
    assert_eq!(task.done(), task.total.load(Ordering::Relaxed));
    file(&disk, "/home/gone", b"back");
    task.reset();
    assert_eq!(run().unwrap(), "20 files");
    assert_eq!(fs::read(to.join("11"))?, b"back");
    Ok(())
}
#[test]
fn deletion_never_follows_links() {
    let disk = disk();
    for path in ["/home/x", "/home/x/sub", "/keep"] {
        folder(&disk, path);
    }
    file(&disk, "/home/x/a", b"");
    file(&disk, "/home/x/sub/b", b"");
    file(&disk, "/keep/safe", b"safe");
    link(&disk, "/home/x/sub/out", "/keep");
    link(&disk, "/home/swapped", "/keep");
    let rig = Rig::sftp(&disk);
    let target = |path: &str| {
        vec![Target {
            path: path.into(),
            folder: true,
        }]
    };
    rig.queue
        .push(Job::Count(5, target("/home/x"), Default::default()));
    let count = rig.until(|u| match u {
        Update::Counted(5, r) => Some(r),
        _ => None,
    });
    assert_eq!(count, Ok((3, 2)));
    rig.queue
        .push(Job::Delete(target("/home/x"), Default::default()));
    let note = rig.until(|u| match u {
        Update::Changed(note, _) => Some(note),
        _ => None,
    });
    assert_eq!(note, "Deleted 5 items");
    assert!(data(&disk, "/home/x").is_none());
    assert_eq!(data(&disk, "/keep/safe").unwrap(), b"safe");
    // The listing said folder, but it is a link by now.
    rig.queue
        .push(Job::Delete(target("/home/swapped"), Default::default()));
    let e = rig.until(|u| match u {
        Update::Error(e) => Some(e),
        _ => None,
    });
    assert!(e.contains("is a link"), "{e}");
    assert_eq!(data(&disk, "/keep/safe").unwrap(), b"safe");
}
#[test]
fn browsing_works_while_a_transfer_waits() -> Result<()> {
    let disk = disk();
    file(&disk, "/home/a", b"new");
    let dir = tempfile::tempdir()?;
    fs::write(dir.path().join("a"), "old")?;
    let rig = Rig::sftp(&disk);
    rig.queue.task(Arc::new(Task::new(
        1,
        "a".into(),
        down("/home/a", false, dir.path()),
        Default::default(),
    )));
    // The transfer now blocks on this question.
    let clash = rig.until(|u| match u {
        Update::Clash(c) => Some(c),
        _ => None,
    });
    rig.queue.list(7, "/home".into());
    rig.until(|u| matches!(u, Update::Listed(7, Ok(_))).then_some(()));
    drop(clash);
    let e = rig.until(|u| match u {
        Update::Finished(_, r) => r.err(),
        _ => None,
    });
    assert_eq!(e, "Canceled");
    assert_eq!(fs::read(dir.path().join("a"))?, b"old");
    Ok(())
}
#[test]
fn edits_detect_changes_on_the_server() -> Result<()> {
    let disk = disk();
    file(&disk, "/home/note.sh", b"echo 1");
    file(&disk, "/home/bin", b"\x7fELF\0\0");
    let mut sftp = client(&disk);
    let dir = tempfile::tempdir()?;
    let local = dir.path().join("note.sh");
    let p = Progress::default();
    assert!(edit::open(&mut sftp, "/home/bin", &dir.path().join("bin"), &p).is_err());
    let (base, _) = edit::open(&mut sftp, "/home/note.sh", &local, &p)?;
    fs::write(&local, "echo 22")?;
    let Saved::Done { base, .. } =
        edit::save(&mut sftp, "/home/note.sh", &local, Some(base), false)?
    else {
        bail!("not saved")
    };
    assert_eq!(data(&disk, "/home/note.sh").unwrap(), b"echo 22");
    file(&disk, "/home/note.sh", b"theirs");
    fs::write(&local, "echo 333")?;
    let save = |sftp: &mut Sftp, base, copy| edit::save(sftp, "/home/note.sh", &local, base, copy);
    assert!(matches!(
        save(&mut sftp, base, false)?,
        Saved::Changed { gone: false }
    ));
    assert_eq!(data(&disk, "/home/note.sh").unwrap(), b"theirs");
    assert!(matches!(save(&mut sftp, base, true)?, Saved::Copied { .. }));
    assert_eq!(data(&disk, "/home/note (2).sh").unwrap(), b"echo 333");
    at(&disk).nodes.remove("/home/note.sh");
    assert!(matches!(
        save(&mut sftp, base, false)?,
        Saved::Changed { gone: true }
    ));
    assert!(matches!(save(&mut sftp, None, false)?, Saved::Done { .. }));
    assert_eq!(data(&disk, "/home/note.sh").unwrap(), b"echo 333");
    Ok(())
}

#[test]
fn edits_notice_a_change_that_keeps_size_and_time() -> Result<()> {
    let disk = disk();
    let path = "/home/note";
    // Later than every time that this server gives, so that a save does not change it.
    let put = |text: &[u8]| {
        file(&disk, path, text);
        at(&disk).nodes.get_mut(path).unwrap().time = crate::time::now() as u32 / 100 * 100 + 1;
    };
    put(b"mine 1");
    let time = at(&disk).nodes[path].time;
    let mut sftp = client(&disk);
    let dir = tempfile::tempdir()?;
    let local = dir.path().join("note");
    let (base, _) = edit::open(&mut sftp, path, &local, &Progress::default())?;
    let save = |sftp: &mut Sftp, base| edit::save(sftp, path, &local, Some(base), false);
    fs::write(&local, "mine 2")?;
    put(b"theirs");
    at(&disk).nodes.get_mut(path).unwrap().time = time;
    let changed = save(&mut sftp, base)?;
    assert!(matches!(changed, Saved::Changed { gone: false }));
    assert_eq!(data(&disk, path).unwrap(), b"theirs");

    // Without such a change, one save after the other works.
    put(b"mine 1");
    at(&disk).nodes.get_mut(path).unwrap().time = time;
    let Saved::Done { base, .. } = save(&mut sftp, base)? else {
        bail!("not saved")
    };
    at(&disk).clock = time;
    fs::write(&local, "mine 3")?;
    let base = base.unwrap();
    assert!(matches!(save(&mut sftp, base)?, Saved::Done { .. }));
    assert_eq!(data(&disk, path).unwrap(), b"mine 3");
    Ok(())
}
#[test]
fn an_edit_stops_at_the_limit_whatever_the_server_claims() -> Result<()> {
    let disk = disk();
    file(&disk, "/home/big", &sample(200_000));
    at(&disk).nodes.get_mut("/home/big").unwrap().claim = Some(10);
    let mut sftp = client(&disk);
    let dir = tempfile::tempdir()?;
    let local = dir.path().join("big");
    let p = Progress::default();
    let e = edit::fetch(&mut sftp, "/home/big", &local, &p, 100_000).unwrap_err();
    assert!(e.downcast_ref::<edit::Refused>().unwrap().download);
    assert!(!local.exists());
    edit::fetch(&mut sftp, "/home/big", &local, &p, 200_000)?;
    assert_eq!(fs::read(&local)?, sample(200_000));
    Ok(())
}

#[cfg(any(windows, target_os = "linux"))]
#[cfg_attr(windows, ignore = "requires WSL with openssh-sftp-server")]
#[test]
fn local_sftp_server_round_trip() -> Result<()> {
    use std::process::{Command, Stdio};
    #[cfg(target_os = "linux")]
    let Some(server) = [
        "/usr/lib/openssh/sftp-server",
        "/usr/libexec/openssh/sftp-server",
        "/usr/lib/ssh/sftp-server",
    ]
    .into_iter()
    .find(|s| Path::new(s).is_file()) else {
        eprintln!("Skipping SFTP integration test, install openssh-sftp-server");
        return Ok(());
    };
    let dir = tempfile::tempdir()?;
    #[cfg(target_os = "linux")]
    let mut cmd = Command::new(server);
    #[cfg(windows)]
    let mut cmd = Command::new("wsl.exe");
    #[cfg(windows)]
    cmd.args(["--exec", "/usr/lib/openssh/sftp-server"]);
    let mut process = cmd
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let conn = Conn::start(
        process.stdout.take().unwrap(),
        process.stdin.take().unwrap(),
        Duration::from_secs(20),
        || {},
    );
    let mut sftp = Sftp::handshake(conn)?;
    let bytes = sample(3_000_001);
    let n = bytes.len() as u64;
    let p = Progress::default();
    let (home, _) = sftp.list(".")?;
    let name = format!("{home}/file with [spaces] $");
    sftp.upload(&name, &mut bytes.as_slice(), n, false, &p)?;
    assert!(sftp
        .upload(&name, &mut bytes.as_slice(), n, false, &p)
        .is_err());
    sftp.upload(&name, &mut bytes.as_slice(), n, true, &p)?;
    let (_, rows) = sftp.list(".")?;
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].folder, rows[0].size), (false, Some(n)));
    let mut out = Vec::new();
    sftp.download(&name, &mut out, &p)?;
    ensure!(out == bytes, "The download differs");
    sftp.mkdir(&format!("{home}/sub"))?;
    sftp.rename(&name, &format!("{home}/sub/b"))?;
    sftp.remove(&format!("{home}/sub/b"), false)?;
    sftp.remove(&format!("{home}/sub"), true)?;
    drop(sftp);
    process.wait()?;
    Ok(())
}

#[test]
fn a_rename_that_only_changes_case_keeps_another_file() {
    // This server tells the names apart and replaces the target of a rename.
    let fake = Fake::new();
    let other = fake.nodes.lock().unwrap()["/srv/beta.txt"].clone();
    let upper = Entry {
        name: "Beta.txt".into(),
        ..other
    };
    fake.nodes
        .lock()
        .unwrap()
        .insert("/srv/Beta.txt".into(), upper);
    let rig = Rig::new(Box::new(fake.clone()), None);
    let rename = |from: &str, to: &str| {
        rig.queue.push(Job::Rename(from.into(), to.into()));
        rig.until(|u| match u {
            Update::Error(e) => Some(Err(e)),
            Update::Changed(..) => Some(Ok(())),
            _ => None,
        })
    };
    let e = rename("/srv/beta.txt", "/srv/Beta.txt").unwrap_err();
    assert!(e.contains("Beta.txt already exists"), "{e}");
    assert!(fake.has("/srv/beta.txt"));
    rename("/srv/alpha.txt", "/srv/Alpha.txt").unwrap();
    assert!(fake.has("/srv/Alpha.txt"));
}

/// A `Remote` in memory. It has one connection, like FTP.
#[derive(Clone)]
pub(super) struct Fake {
    pub(super) nodes: Arc<Mutex<BTreeMap<String, Entry>>>,
    features: Features,
    pub(super) down: Arc<AtomicUsize>,
    /// Like an object store, which cannot rename folders.
    flat: bool,
}
impl Fake {
    pub(super) fn new() -> Self {
        let mut nodes = BTreeMap::new();
        for (path, folder, size) in [
            ("/srv/zeta", true, 0),
            ("/srv/zeta/inner.txt", false, 5),
            ("/srv/alpha.txt", false, 300),
            ("/srv/beta.txt", false, 20),
            ("/srv/.secret", false, 1),
        ] {
            nodes.insert(
                path.to_owned(),
                Entry {
                    name: path.rsplit('/').next().unwrap().into(),
                    folder,
                    size: Some(size),
                    modified: Some(1_700_000_000 + size as i64),
                    mode: Some(0o644),
                    ..Default::default()
                },
            );
        }
        Self {
            nodes: Arc::new(Mutex::new(nodes)),
            features: Features {
                mkdir: true,
                rename: true,
                remove: true,
                chmod: false,
            },
            down: Default::default(),
            flat: false,
        }
    }
    fn has(&self, path: &str) -> bool {
        self.nodes.lock().unwrap().contains_key(path)
    }
}
impl Remote for Fake {
    fn features(&self) -> Features {
        self.features
    }
    fn list(&mut self, path: &str) -> Result<(String, Vec<Entry>)> {
        if self.down.load(Ordering::Relaxed) != 0 {
            return Err(std::io::Error::from(std::io::ErrorKind::ConnectionReset).into());
        }
        let path = if path == "." { "/srv" } else { path };
        ensure!(path != "/none", "No such folder");
        let prefix = format!("{}/", path.trim_end_matches('/'));
        let nodes = self.nodes.lock().unwrap();
        let rows = nodes
            .iter()
            .filter(|(k, _)| k.strip_prefix(&prefix).is_some_and(|r| !r.contains('/')))
            .map(|(_, e)| e.clone())
            .collect();
        Ok((path.into(), rows))
    }
    fn stat(&mut self, path: &str) -> Result<Entry> {
        let nodes = self.nodes.lock().unwrap();
        nodes.get(path).cloned().ok_or(anyhow::anyhow!("Missing"))
    }
    fn download(&mut self, _: &str, to: &mut dyn Write, p: &Progress) -> Result<u64> {
        to.write_all(b"text")?;
        p.add(4)?;
        Ok(4)
    }
    fn upload(
        &mut self,
        path: &str,
        from: &mut dyn Read,
        size: u64,
        _: bool,
        p: &Progress,
    ) -> Result<u64> {
        std::io::copy(from, &mut std::io::sink())?;
        p.add(size as usize)?;
        let entry = Entry {
            name: path.rsplit('/').next().unwrap().into(),
            size: Some(size),
            ..Default::default()
        };
        self.nodes.lock().unwrap().insert(path.into(), entry);
        Ok(size)
    }
    fn renames_folders(&self) -> bool {
        !self.flat
    }
    fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        let mut nodes = self.nodes.lock().unwrap();
        let mut e = nodes.remove(from).unwrap();
        e.name = to.rsplit('/').next().unwrap().into();
        nodes.insert(to.into(), e);
        Ok(())
    }
    fn remove(&mut self, path: &str, _: bool) -> Result<()> {
        self.nodes.lock().unwrap().remove(path);
        Ok(())
    }
}

mod ui {
    use super::*;
    use eframe::egui::{accesskit::Role, Key, Modifiers};
    use egui_kittest::{
        kittest::{self, Queryable},
        Harness,
    };

    type Ui = Harness<'static, Browser>;
    fn harness(browser: Browser, width: f32) -> Ui {
        Harness::builder()
            .with_size([width, 560.])
            .build_ui_state(|ui, b: &mut Browser| b.show(ui), browser)
    }
    fn fake(fake: &Fake, width: f32) -> Ui {
        let f = fake.clone();
        let mut h = harness(
            Browser::remote(
                "Test",
                Box::new(move |_| Ok(Box::new(f) as Box<dyn Remote>)),
            ),
            width,
        );
        until(&mut h, |h| h.query_by_label("alpha.txt").is_some());
        h
    }
    /// Draw frames until the worker threads caused the expected change.
    #[track_caller]
    fn until(h: &mut Ui, f: impl Fn(&Ui) -> bool) {
        let start = Instant::now();
        while !f(h) {
            assert!(start.elapsed() < Duration::from_secs(60), "timeout");
            thread::sleep(Duration::from_millis(5));
            h.step();
        }
        h.step();
        h.step();
    }
    fn click(h: &mut Ui, label: &str) {
        h.get_by_role_and_label(Role::Button, label)
            .simulate_click();
        h.step();
        h.step();
    }
    fn order(h: &Ui) -> Vec<&'static str> {
        let mut rows: Vec<_> = ["zeta", "alpha.txt", "beta.txt", ".secret"]
            .into_iter()
            .filter_map(|n| {
                let r = h.query_by_role_and_label(Role::Button, n)?.raw_bounds()?;
                Some((r.y0 as i64, n))
            })
            .collect();
        rows.sort();
        rows.into_iter().map(|r| r.1).collect()
    }

    #[test]
    fn lists_sorts_filters_and_opens_folders() {
        let mut h = fake(&Fake::new(), 700.);
        assert_eq!(order(&h), ["zeta", "alpha.txt", "beta.txt"]);
        click(&mut h, "Sort by size");
        assert_eq!(order(&h), ["zeta", "alpha.txt", "beta.txt"]);
        click(&mut h, "Sort by size");
        assert_eq!(order(&h), ["zeta", "beta.txt", "alpha.txt"]);
        // The server does not support permissions, so the action is absent.
        assert!(h.query_by_label("Permissions").is_none());
        assert!(h.query_by_label("Rename").is_some());

        click(&mut h, "beta.txt");
        h.press_key(Key::ArrowUp);
        h.step();
        h.press_key(Key::Enter);
        until(&mut h, |h| h.state().current() == "/srv/zeta");
        assert!(h.query_by_label("inner.txt").is_some());
        h.state_mut().go_to("/srv");
        until(&mut h, |h| h.state().current() == "/srv");
        click(&mut h, "Back");
        until(&mut h, |h| h.state().current() == "/srv/zeta");
        // A folder that does not open keeps the current one and says why.
        h.state_mut().go_to("/none");
        until(&mut h, |h| {
            h.query_by_label_contains("No such folder").is_some()
        });
        assert_eq!(h.state().current(), "/srv/zeta");
    }
    #[test]
    fn renames_the_selected_file() {
        let f = Fake::new();
        let mut h = fake(&f, 700.);
        click(&mut h, "alpha.txt");
        h.press_key(Key::F2);
        h.step();
        h.step();
        h.step();
        // The dialog selects the name without its extension, so typing replaces only that.
        h.input_mut()
            .events
            .push(eframe::egui::Event::Text("gamma".into()));
        h.step();
        h.press_key(Key::Enter);
        until(&mut h, |h| h.query_by_label("gamma.txt").is_some());
        assert!(f.has("/srv/gamma.txt") && !f.has("/srv/alpha.txt"));
    }
    #[test]
    fn a_rename_stays_in_the_folder_where_it_began() {
        let f = Fake::new();
        let inner = f.nodes.lock().unwrap()["/srv/alpha.txt"].clone();
        let other = "/srv/zeta/alpha.txt";
        f.nodes.lock().unwrap().insert(other.into(), inner);
        let mut h = fake(&f, 700.);
        click(&mut h, "alpha.txt");
        h.press_key(Key::F2);
        for _ in 0..3 {
            h.step();
        }
        // The panel follows the terminal while the dialog is open.
        h.state_mut().go_to("/srv/zeta");
        until(&mut h, |h| h.state().current() == "/srv/zeta");
        assert!(h.query_by_label("In /srv").is_some());
        h.input_mut()
            .events
            .push(eframe::egui::Event::Text("gamma".into()));
        h.step();
        h.press_key(Key::Enter);
        until(&mut h, |_| f.has("/srv/gamma.txt") || !f.has(other));
        assert!(f.has(other) && !f.has("/srv/alpha.txt"));
    }
    #[test]
    fn folders_of_an_object_store_keep_their_names() {
        let mut f = Fake::new();
        f.flat = true;
        let rig = Rig::new(Box::new(f.clone()), None);
        rig.queue
            .push(Job::Rename("/srv/zeta/".into(), "/srv/new".into()));
        let e = rig.until(|u| match u {
            Update::Error(e) => Some(e),
            Update::Changed(..) => panic!("renamed"),
            _ => None,
        });
        assert!(e.contains("Folders cannot be renamed here"), "{e}");
        let mut h = fake(&f, 700.);
        click(&mut h, "zeta");
        h.press_key(Key::F2);
        until(&mut h, |h| {
            h.query_by_label_contains("Folders cannot be renamed here")
                .is_some()
        });
        assert!(f.has("/srv/zeta"));
        click(&mut h, "alpha.txt");
        h.press_key(Key::F2);
        h.step();
        h.step();
        assert!(h.query_by_role_and_label(Role::Button, "Cancel").is_some());
    }
    #[test]
    fn deletes_only_after_confirmation_with_a_count() {
        let f = Fake::new();
        let mut h = fake(&f, 700.);
        click(&mut h, "zeta");
        h.press_key(Key::Delete);
        until(&mut h, |h| {
            h.query_by_label("This deletes 1 file and 1 folder.")
                .is_some()
        });
        assert!(h.query_by_label("Delete zeta?").is_some());
        click(&mut h, "Cancel");
        assert!(h.query_by_label("Delete zeta?").is_none());
        assert!(f.has("/srv/zeta/inner.txt"));
        h.press_key(Key::Delete);
        until(&mut h, |h| h.query_by_label("Delete zeta?").is_some());
        h.get_all_by_role_and_label(Role::Button, "Delete")
            .last()
            .unwrap()
            .simulate_click();
        until(&mut h, |h| {
            h.query_by_role_and_label(Role::Button, "zeta").is_none()
        });
        assert!(!f.has("/srv/zeta") && !f.has("/srv/zeta/inner.txt"));
        assert!(f.has("/srv/alpha.txt"));
    }
    #[test]
    fn narrow_panel_hides_columns_and_uploads_dropped_files() -> Result<()> {
        let f = Fake::new();
        let mut h = fake(&f, 300.);
        assert!(h.query_by_label("Sort by size").is_some());
        assert!(h.query_by_label("Sort by modified").is_none());
        for label in ["Upload", "Download", "New folder", "More", "Edit path"] {
            let r = h.get_by_role_and_label(Role::Button, label).raw_bounds();
            assert!(r.is_some_and(|r| r.x1 <= 300.), "{label} must fit");
        }
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("dropped.txt");
        fs::write(&path, "data")?;
        h.input_mut().dropped_files.push(eframe::egui::DroppedFile {
            path: Some(path),
            ..Default::default()
        });
        h.step();
        until(&mut h, |h| h.query_by_label("dropped.txt").is_some());
        assert!(f.has("/srv/dropped.txt"));
        Ok(())
    }
    #[test]
    fn lost_connection_is_explained_and_can_be_reconnected() {
        let f = Fake::new();
        let g = f.clone();
        let make = move || -> crate::remote::Connector {
            let g = g.clone();
            Box::new(move |_| Ok(Box::new(g) as Box<dyn Remote>))
        };
        let mut h = harness(Browser::server("Test", Default::default(), make), 500.);
        until(&mut h, |h| h.query_by_label("alpha.txt").is_some());
        assert!(!h.state_mut().exited());
        f.down.store(1, Ordering::Relaxed);
        click(&mut h, "Refresh");
        until(&mut h, |h| h.query_by_label("Not connected").is_some());
        assert!(h.state_mut().exited());
        f.down.store(0, Ordering::Relaxed);
        click(&mut h, "Reconnect");
        until(&mut h, |h| h.query_by_label("alpha.txt").is_some());
        assert_eq!(h.state().current(), "/srv");
    }
    #[test]
    fn host_key_question_has_trust_and_cancel() {
        let question = "The authenticity of host 'example.invalid' can't be established.\nED25519 key fingerprint is SHA256:abcdef.\nAre you sure you want to continue connecting (yes/no/[fingerprint])? ";
        let start = || {
            let f = Fake::new();
            let connect: crate::remote::Connector = Box::new(move |ask| {
                ensure!(ask.ask(question, false)?.as_str() == "yes", "Refused");
                ensure!(ask.ask("Password: ", true)?.as_str() == "example", "Wrong");
                Ok(Box::new(f) as Box<dyn Remote>)
            });
            let mut h = harness(Browser::remote("Test", connect), 400.);
            until(&mut h, |h| h.query_by_label("Trust").is_some());
            h
        };
        let mut h = start();
        assert!(h.query_by_label("SHA256:abcdef").is_some());
        click(&mut h, "Trust");
        until(&mut h, |h| h.query_by_label_contains("Password:").is_some());
        h.input_mut()
            .events
            .push(eframe::egui::Event::Text("example".into()));
        h.step();
        h.press_key(Key::Enter);
        until(&mut h, |h| h.query_by_label("alpha.txt").is_some());

        let mut h = start();
        click(&mut h, "Cancel");
        until(&mut h, |h| h.query_by_label("Not connected").is_some());
        assert!(h.query_by_label("Canceled").is_some());
    }
    #[test]
    fn only_transfers_in_view_are_drawn() {
        let mut h = fake(&Fake::new(), 700.);
        // None of these files exists, so every row ends with an error.
        h.input_mut().dropped_files = (0..500)
            .map(|i| eframe::egui::DroppedFile {
                path: Some(format!("missing/up{i:03}").into()),
                ..Default::default()
            })
            .collect();
        h.step();
        until(&mut h, |h| !h.state().copying());
        let rows = |h: &Ui| -> Vec<(i64, String)> {
            let all = h.query_all(kittest::by().role(Role::Button).label_contains("Remove up"));
            let row = |n: kittest::Node| (n.raw_bounds().unwrap().y0 as i64, n.label().unwrap());
            all.map(row).collect()
        };
        let first = rows(&h);
        assert!((2..30).contains(&first.len()), "{first:?}");
        assert_eq!(first[0].1, "Remove up000");
        let steps: Vec<_> = first.windows(2).map(|w| w[1].0 - w[0].0).collect();
        let even = steps.iter().all(|s| (s - steps[0]).abs() <= 1);
        assert!(even, "{steps:?}");
        let at = eframe::egui::pos2(300., first[0].0 as f32);
        let wheel = eframe::egui::Event::MouseWheel {
            unit: eframe::egui::MouseWheelUnit::Point,
            delta: eframe::egui::vec2(0., -1e6),
            modifiers: Modifiers::NONE,
        };
        let moved = eframe::egui::Event::PointerMoved(at);
        h.input_mut().events.extend([moved, wheel]);
        until(&mut h, |h| rows(h).iter().any(|r| r.1 == "Remove up499"));
        assert!(rows(&h).len() < 30);
        // A button still belongs to its own row.
        click(&mut h, "Remove up499");
        assert!(rows(&h).iter().all(|r| r.1 != "Remove up499"));
        assert!(rows(&h).iter().any(|r| r.1 == "Remove up498"));
    }
    #[test]
    fn icons_exist_in_the_default_font() {
        let mut h = fake(&Fake::new(), 300.);
        h.step();
        let font = eframe::egui::FontId::proportional(13.);
        for c in crate::sftp::browser::GLYPHS.chars() {
            assert!(h.ctx.fonts(|f| f.has_glyph(&font, c)), "{c}");
        }
    }
    #[test]
    fn range_selection_and_large_folders() {
        // The limit is generous, because other programs may keep this computer busy.
        let frame = |h: &mut Ui| {
            let times = (0..40).map(|_| {
                let start = Instant::now();
                h.step();
                start.elapsed()
            });
            let best = times.min().unwrap();
            assert!(best < Duration::from_millis(200), "{best:?} per frame");
            best
        };
        let f = Fake::new();
        for i in 0..100_000 {
            let name = format!("many{i:06}");
            f.nodes.lock().unwrap().insert(
                format!("/srv/{name}"),
                Entry {
                    name,
                    ..Default::default()
                },
            );
        }
        let mut h = fake(&f, 700.);
        let large = frame(&mut h);
        click(&mut h, "alpha.txt");
        h.press_key_modifiers(Modifiers::SHIFT, Key::End);
        until(&mut h, |h| h.query_by_label("many099999").is_some());
        assert!(h.query_by_label_contains("100002 selected").is_some());
        let chosen = h.state().chosen();
        println!("{large:?} and {:?} per frame", frame(&mut h));
        // Drawing does not collect the selection again.
        assert!(std::rc::Rc::ptr_eq(&chosen, &h.state().chosen()));
    }
}
