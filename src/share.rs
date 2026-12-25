//! The server of a shared session list. It builds alone, because its container copies only this
//! file and the folder `share`.
#[path = "share/history.rs"]
mod history;
#[path = "share/http.rs"]
mod http;
#[path = "share/people.rs"]
mod people;
use anyhow::{bail, ensure, Context, Result};
use history::History;
use http::Request;
use people::{Asker, Change, People, Role, OWNER};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex, MutexGuard,
    },
    time::{Duration, Instant, SystemTime},
};
use subtle::ConstantTimeEq;

/// The largest list, and the largest request about a person.
const LIST: usize = 8 << 20;
const SMALL: usize = 4096;
/// Connections at one moment. More are closed at once.
const CONNECTIONS: usize = 64;
static STOP: AtomicBool = AtomicBool::new(false);

pub fn now() -> u64 {
    let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    since.map_or(0, |d| d.as_secs())
}
pub fn tag(b: &[u8]) -> String {
    format!("\"{:x}\"", Sha256::digest(b))
}
/// Replace a file at once, so that a crash leaves the old or the new one.
pub fn write(file: &Path, b: &[u8]) -> Result<()> {
    let folder = file.parent().filter(|p| !p.as_os_str().is_empty());
    let mut f = tempfile::NamedTempFile::new_in(folder.unwrap_or(Path::new(".")))?;
    f.write_all(b)?;
    f.as_file().sync_all()?;
    f.persist(file)?;
    Ok(())
}

struct Caller {
    name: String,
    role: Role,
}
struct Answer {
    code: u16,
    body: Vec<u8>,
    headers: Vec<(&'static str, String)>,
}
impl Answer {
    fn empty(code: u16) -> Self {
        Self {
            code,
            body: vec![],
            headers: vec![],
        }
    }
    fn json(code: u16, value: Value) -> Self {
        Self {
            body: value.to_string().into_bytes(),
            ..Self::empty(code)
        }
    }
    fn problem(code: u16, text: impl std::fmt::Display) -> Self {
        Self::json(code, json!({ "error": text.to_string() }))
    }
    fn header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }
}

struct Share {
    file: PathBuf,
    /// Full access without an entry in the list of people.
    token: Option<String>,
    people: People,
    history: History,
    /// One request at a time reads or writes the list.
    turn: Mutex<()>,
    /// When each person was last here, since the start of the server.
    seen: Mutex<HashMap<String, u64>>,
}
fn held<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
impl Share {
    fn caller(&self, req: &Request) -> Result<Option<Caller>> {
        let Some(key) = req.header("authorization").strip_prefix("Bearer ") else {
            return Ok(None);
        };
        if let Some(token) = &self.token {
            if bool::from(key.as_bytes().ct_eq(token.as_bytes())) {
                return Ok(Some(Caller {
                    name: OWNER.into(),
                    role: Role::Admin,
                }));
            }
        }
        let person = self.people.find(key)?;
        Ok(person.map(|p| Caller {
            name: p.name,
            role: p.role,
        }))
    }
    fn answer(&self, req: &mut Request) -> Result<Answer> {
        let get = req.method == "GET";
        let path = req.path.clone();
        if path == "/health" {
            // For a container platform. It tells nothing about the list.
            let fine = fs::File::open(&self.file).is_ok();
            return Ok(Answer::empty(if fine { 200 } else { 503 }));
        }
        let Some(who) = self.caller(req)? else {
            return Ok(Answer::empty(401));
        };
        held(&self.seen).insert(who.name.clone(), now());
        let may = |role: Role| who.role >= role;
        match path.as_str() {
            "/sessions.json" => return self.list(req, &who),
            "/me" if get => {
                return Ok(Answer::json(
                    200,
                    json!({
                        "name": who.name,
                        "role": who.role,
                        "version": env!("CARGO_PKG_VERSION"),
                    }),
                ))
            }
            "/history" if get && may(Role::Edit) => {
                let _turn = held(&self.turn);
                let mut all = self.history.list()?;
                all.reverse();
                return Ok(Answer::json(200, serde_json::to_value(all)?));
            }
            "/people" if may(Role::Admin) => return self.manage(req, &who),
            "/people" => return Ok(Answer::empty(403)),
            "/me" | "/history" => return Ok(Answer::empty(if get { 403 } else { 405 })),
            _ => {}
        }
        if let Some(id) = path.strip_prefix("/history/").and_then(|i| i.parse().ok()) {
            if !get || !may(Role::Edit) {
                return Ok(Answer::empty(if get { 403 } else { 405 }));
            }
            let _turn = held(&self.turn);
            return Ok(match self.history.read(id)? {
                Some(body) => Answer {
                    body,
                    ..Answer::empty(200)
                },
                None => Answer::empty(404),
            });
        }
        Ok(Answer::empty(404))
    }
    fn list(&self, req: &mut Request, who: &Caller) -> Result<Answer> {
        let put = match req.method.as_str() {
            "GET" => false,
            "PUT" => true,
            _ => return Ok(Answer::empty(405)),
        };
        if put && who.role < Role::Edit {
            return Ok(Answer::problem(403, "You can only read this list"));
        }
        let expected = req.header("if-match").to_owned();
        let sent = if !put {
            None
        } else if let Some(sent) = req.body(LIST)? {
            Some(sent)
        } else {
            return Ok(Answer::empty(413));
        };
        let _turn = held(&self.turn);
        // A desktop on this computer may change the file as well. Hold its lock from here on.
        let _guard = if put {
            match guard(&self.file)? {
                Lock::Busy => return Ok(Answer::empty(503).header("Retry-After", "2")),
                Lock::Held(lock) => Some(lock),
                Lock::Alone => None,
            }
        } else {
            None
        };
        let mut data = fs::read(&self.file)?;
        if put {
            // Someone can lose the right while the body is on its way.
            if self.caller(req)?.is_none_or(|w| w.role < Role::Edit) {
                return Ok(Answer::empty(403));
            }
            if expected != tag(&data) {
                return Ok(Answer::empty(412));
            }
            let sent = sent.filter(|b| {
                matches!(serde_json::from_slice(b), Ok(Value::Array(rows)) if rows.iter().all(Value::is_object))
            });
            let Some(sent) = sent else {
                return Ok(Answer::empty(400));
            };
            if sent != data {
                // First make sure that the list of now can come back, whatever happens next.
                if let Err(e) = self.history.keep(&data) {
                    eprintln!("Cannot keep the earlier version: {e:#}")
                }
                write(&self.file, &sent)?;
                // The list is saved. Trouble with the history must not look like a failed save.
                if let Err(e) = self.history.add(&data, &sent, &who.name) {
                    eprintln!("Cannot add this version to the history: {e:#}")
                }
                data = sent
            }
        }
        let answer = Answer {
            headers: vec![
                ("ETag", tag(&data)),
                ("Harbor-Role", who.role.name().into()),
            ],
            code: 200,
            body: data,
        };
        Ok(answer)
    }
    fn manage(&self, req: &mut Request, who: &Caller) -> Result<Answer> {
        match req.method.as_str() {
            "GET" => {
                let seen = held(&self.seen);
                let rows = self.people.list()?.into_iter().map(|p| {
                    json!({
                        "name": p.name,
                        "role": p.role,
                        "added": p.added,
                        "seen": seen.get(&p.name),
                    })
                });
                Ok(Answer::json(200, rows.collect()))
            }
            "POST" => {
                let Some(sent) = req.body(SMALL)? else {
                    return Ok(Answer::empty(413));
                };
                let change = match serde_json::from_slice::<Change>(&sent) {
                    Ok(change) => change,
                    Err(e) => return Ok(Answer::problem(400, e)),
                };
                Ok(match self.people.change(change, self.asker(req, who)) {
                    Ok(key) => Answer::json(200, json!({ "key": key })),
                    Err(e) => Answer::problem(409, e),
                })
            }
            _ => Ok(Answer::empty(405)),
        }
    }
    /// The key that has to be valid still when the change happens.
    fn asker<'a>(&self, req: &'a Request, who: &Caller) -> Asker<'a> {
        let key = req.header("authorization").strip_prefix("Bearer ");
        match who.name == OWNER {
            true => Asker::Owner,
            false => Asker::Admin {
                key: key.unwrap_or_default(),
                spare: self.token.is_some(),
            },
        }
    }
    fn handle(&self, stream: TcpStream) -> Result<()> {
        let Some(mut req) = Request::read(stream)? else {
            return Ok(());
        };
        let answer = self.answer(&mut req).unwrap_or_else(|e| {
            eprintln!("Catalog error: {e:#}");
            Answer::empty(500)
        });
        let headers = answer.headers.iter().map(|(n, v)| (*n, v.as_str()));
        req.respond(answer.code, &headers.collect::<Vec<_>>(), &answer.body)
    }
}

enum Lock {
    Held(fs::File),
    /// Another program is writing the catalog.
    Busy,
    /// There is no folder for locks, so nobody else can hold one.
    Alone,
}
/// The desktop gives up on a request after 8 seconds. It must hear the answer before that, or it
/// would not know whether its change was saved.
const PATIENCE: Duration = Duration::from_secs(3);
/// The lock that the desktop and the command line use, see `guard` in store.rs. This file also
/// builds alone, and a container has neither a temporary folder nor other writers.
fn guard(file: &Path) -> Result<Lock> {
    let temp = std::env::temp_dir();
    if !temp.is_dir() {
        return Ok(Lock::Alone);
    }
    let name = file.file_name().context("Missing file name")?;
    let folder = file.parent().filter(|p| !p.as_os_str().is_empty());
    let folder = folder.unwrap_or(Path::new(".")).canonicalize()?;
    let mut id = folder.join(name).to_string_lossy().into_owned();
    if cfg!(windows) {
        id = id.to_lowercase()
    }
    let name = format!("harbor-{:x}.lock", Sha256::digest(id.as_bytes()));
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(temp.join(name));
    let lock = match lock {
        Ok(lock) => lock,
        // It can belong to another user who writes this catalog too.
        Err(e) => {
            eprintln!("Cannot open the lock of the catalog: {e}");
            return Ok(Lock::Busy);
        }
    };
    let end = Instant::now() + PATIENCE;
    while lock.try_lock().is_err() {
        if Instant::now() > end {
            return Ok(Lock::Busy);
        }
        std::thread::sleep(Duration::from_millis(5))
    }
    Ok(Lock::Held(lock))
}
const HELP: &str = "signalmast-share [CATALOG]                  Serve the list
signalmast-share people list                 Show who has access
signalmast-share people add NAME ROLE        Give access. ROLE is read, edit or admin
signalmast-share people role NAME ROLE       Change what someone may do
signalmast-share people key NAME             Replace a lost access key
signalmast-share people remove NAME          Take access away
signalmast-share health                      Check a server that runs here

CATALOG is sessions.json in this folder, or the path in SIGNALMAST_CATALOG. SIGNALMAST_BIND is the
address, 127.0.0.1:8787 if it is not set. SIGNALMAST_HISTORY is the number of earlier versions to
keep, 100 if it is not set and 0 for none. SIGNALMAST_TOKEN, or a file named by SIGNALMAST_TOKEN_FILE,
is an optional access key with every right.";

fn setting(name: &str) -> Option<String> {
    // Before 0.15 the names started with HARBOR_.
    let old = name.replace("SIGNALMAST_", "HARBOR_");
    let value = std::env::var(name).or_else(|_| std::env::var(old));
    value.ok().filter(|v| !v.trim().is_empty())
}
fn catalog(arg: Option<String>) -> PathBuf {
    let path = arg.or_else(|| setting("SIGNALMAST_CATALOG"));
    path.map_or_else(|| "sessions.json".into(), PathBuf::from)
}
fn token() -> Result<Option<String>> {
    let token = match (
        setting("SIGNALMAST_TOKEN"),
        setting("SIGNALMAST_TOKEN_FILE"),
    ) {
        (Some(token), _) => token,
        (None, Some(file)) => fs::read_to_string(&file)
            .with_context(|| format!("Cannot read {file}"))?
            .trim()
            .to_owned(),
        (None, None) => return Ok(None),
    };
    ensure!(
        token.len() >= 32,
        "Set SIGNALMAST_TOKEN to a long random token"
    );
    Ok(Some(token))
}
fn manage(args: &[String]) -> Result<()> {
    let people = People::new(&catalog(None));
    let words: Vec<_> = args.iter().map(String::as_str).collect();
    let change = match words[..] {
        ["list"] => {
            for p in people.list()? {
                println!("{:<6} {}", p.role.name(), p.name)
            }
            return Ok(());
        }
        ["add", name, role] => Change::Add {
            name: name.into(),
            role: role.parse()?,
        },
        ["role", name, role] => Change::Role {
            name: name.into(),
            role: role.parse()?,
        },
        ["key", name] => Change::Key { name: name.into() },
        ["remove", name] => Change::Remove { name: name.into() },
        _ => bail!("{HELP}"),
    };
    // Whoever can run this on the server can always give access again.
    if let Some(key) = people.change(change, Asker::Owner)? {
        eprintln!("The access key. It is not stored and not shown again:");
        println!("{key}")
    }
    Ok(())
}
fn address() -> String {
    setting("SIGNALMAST_BIND").unwrap_or_else(|| "127.0.0.1:8787".into())
}
/// A container without a shell or curl needs its own check.
fn health() -> Result<()> {
    let mut at: SocketAddr = address()
        .parse()
        .context("SIGNALMAST_BIND has no IP address")?;
    if at.ip().is_unspecified() {
        at.set_ip(match at {
            SocketAddr::V4(_) => std::net::Ipv4Addr::LOCALHOST.into(),
            SocketAddr::V6(_) => std::net::Ipv6Addr::LOCALHOST.into(),
        })
    }
    let mut s = TcpStream::connect_timeout(&at, PATIENCE)?;
    s.set_read_timeout(Some(PATIENCE))?;
    s.write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")?;
    let mut first = [0u8; 12];
    s.read_exact(&mut first)?;
    ensure!(first.ends_with(b" 200"), "The server has a problem");
    Ok(())
}
/// The first process of a container gets no default for this signal, so stopping would wait for
/// the platform to lose its patience.
#[cfg(unix)]
fn stop_on_signal() -> Result<()> {
    for signal in [2, 15] {
        // SAFETY: storing an atomic is allowed in a signal handler.
        unsafe { signal_hook_registry::register(signal, || STOP.store(true, Ordering::Relaxed)) }?;
    }
    Ok(())
}
#[cfg(not(unix))]
fn stop_on_signal() -> Result<()> {
    Ok(())
}
fn serve(file: PathBuf) -> Result<()> {
    let keep = match setting("SIGNALMAST_HISTORY") {
        Some(n) => n
            .trim()
            .parse()
            .context("SIGNALMAST_HISTORY is not a number")?,
        None => 100,
    };
    let share = Share {
        token: token()?,
        people: People::new(&file),
        history: History::new(&file, keep),
        file,
        turn: Default::default(),
        seen: Default::default(),
    };
    if !share.file.exists() {
        fs::File::create_new(&share.file)?.write_all(b"[]")?;
    }
    if share.people.list()?.is_empty() && share.token.is_none() {
        eprintln!("Nobody has access yet. Add yourself: signalmast-share people add NAME admin")
    }
    stop_on_signal()?;
    let listener = TcpListener::bind(address())?;
    let share = Arc::new(share);
    let active = Arc::new(AtomicUsize::new(0));
    let running = active.clone();
    std::thread::spawn(move || {
        while !STOP.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(200))
        }
        // Let a save end, but do not wait for a client that hangs.
        let end = Instant::now() + Duration::from_secs(5);
        while running.load(Ordering::SeqCst) > 0 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20))
        }
        std::process::exit(0)
    });
    for stream in listener.incoming() {
        let stream = match stream {
            Ok(stream) => stream,
            Err(e) => {
                eprintln!("Cannot take a connection: {e}");
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
        };
        if active.fetch_add(1, Ordering::SeqCst) >= CONNECTIONS {
            active.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let place = Place(active.clone());
        let share = share.clone();
        let started = std::thread::Builder::new().spawn(move || {
            let _place = place;
            // Port scans and lost connections are not worth a line in the log.
            let _ = share.handle(stream);
        });
        if let Err(e) = started {
            eprintln!("Cannot start a thread: {e}")
        }
    }
    Ok(())
}
/// Counts one connection, also when its thread panics.
struct Place(Arc<AtomicUsize>);
impl Drop for Place {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}
fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("people") => manage(&args[1..]),
        Some("health") => health(),
        Some("help" | "--help" | "-h") => {
            println!("{HELP}");
            Ok(())
        }
        _ => serve(catalog(args.into_iter().next())),
    }
}
