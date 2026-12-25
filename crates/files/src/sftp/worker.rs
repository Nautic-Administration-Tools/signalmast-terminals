//! Worker threads between the browser and a `Remote`.
use super::{
    client::Hold,
    edit, names,
    transfer::{self, Clash, Task},
};
use crate::remote::{Ask, Entry, Features, Inside, Login, Presence, Progress, Remote};
use anyhow::{bail, ensure, Context as _, Result};
use eframe::egui;
use std::{
    collections::VecDeque,
    io::Write,
    net::TcpStream,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Sender},
        Arc, Condvar, Mutex, MutexGuard, OnceLock,
    },
    thread,
};
use zeroize::Zeroizing;

pub const PREVIEW: usize = 256 * 1024;
const MAX_WALK: u64 = 1_000_000;
const MAX_DEPTH: usize = 128;

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub enum Reply {
    Socket(TcpStream, Hold),
    Channel(Sender<Zeroizing<String>>),
}
pub struct Question {
    pub prompt: String,
    pub secret: bool,
    pub reply: Reply,
    /// Remembers the answer for Reconnect.
    pub keep: Option<Login>,
}
impl Question {
    pub fn answer(self, text: Zeroizing<String>) -> Result<()> {
        ensure!(!text.contains(['\n', '\r', '\0']), "Enter a single line");
        if let Some(login) = &self.keep {
            login.offer("", &text)
        }
        match self.reply {
            Reply::Socket(mut socket, _hold) => writeln!(socket, "{}", text.as_str())
                .map_err(|_| anyhow::anyhow!("OpenSSH no longer waits for this answer")),
            Reply::Channel(tx) => tx
                .send(text)
                .map_err(|_| anyhow::anyhow!("The connection no longer waits for this answer")),
        }
    }
}

/// One remote item chosen by the user.
#[derive(Clone, Debug)]
pub struct Target {
    pub path: String,
    /// False for a link, even when it points to a folder.
    pub folder: bool,
}
pub enum Job {
    List(u64, String),
    Mkdir(String),
    /// The old path of a folder ends with a slash.
    Rename(String, String),
    Chmod(Vec<String>, u32),
    Count(u64, Vec<Target>, Arc<Progress>),
    Delete(Vec<Target>, Arc<Progress>),
    Preview(String),
    EditOpen(u64, String, PathBuf, Arc<Progress>),
    EditSave {
        id: u64,
        remote: String,
        local: PathBuf,
        /// None uploads without a check.
        base: Option<edit::Base>,
        copy: bool,
    },
}
pub enum Update {
    Ask(Question),
    Log(String),
    Connected {
        features: Features,
        /// Folders can be renamed too.
        folders: bool,
        /// Transfers and browsing run at the same time.
        parallel: bool,
    },
    Lost(String),
    /// One browse job ended.
    Idle,
    Error(String),
    Listed(u64, Result<(String, Vec<Entry>), String>),
    /// What happened, and the path of the new item.
    Changed(String, Option<String>),
    Counted(u64, Result<(u64, u64), String>),
    Preview(String, String),
    Started(u64),
    Finished(u64, Result<String, String>),
    Clash(Clash),
    Picked(Picked),
    EditReady(u64, Result<(edit::Base, edit::Sig), edit::Refused>),
    EditChanged(u64, edit::Sig),
    EditSaved(u64, Result<edit::Saved, String>),
}
pub enum Picked {
    /// The files and the server folder that was open when the user asked.
    Upload(Vec<PathBuf>, String),
    Download(PathBuf),
    Nothing,
}

/// Sends updates and wakes the UI. The browser ignores updates of an older connection.
/// Generation zero belongs to no connection.
#[derive(Clone)]
pub struct Out {
    pub tx: Sender<(u64, Update)>,
    pub ctx: Arc<OnceLock<egui::Context>>,
    pub generation: u64,
}
impl Out {
    pub fn send(&self, update: Update) -> bool {
        let sent = self.tx.send((self.generation, update)).is_ok();
        if let Some(ctx) = self.ctx.get() {
            crate::wake::all(ctx)
        }
        sent
    }
}
type Hook = Box<dyn FnOnce() + Send>;
/// Lets the UI end a connection at any time, also while it is being made.
#[derive(Default)]
pub struct Life {
    ended: AtomicBool,
    hooks: Mutex<Vec<Hook>>,
}
impl Life {
    pub fn on_end(&self, hook: impl FnOnce() + Send + 'static) {
        lock(&self.hooks).push(Box::new(hook));
        if self.ended.load(Ordering::SeqCst) {
            self.end()
        }
    }
    pub fn end(&self) {
        self.ended.store(true, Ordering::SeqCst);
        let hooks = std::mem::take(&mut *lock(&self.hooks));
        for hook in hooks {
            hook()
        }
    }
}
pub struct Context {
    pub out: Out,
    pub life: Arc<Life>,
}
impl Ask for Context {
    fn ask(&self, question: &str, secret: bool) -> Result<Zeroizing<String>> {
        let (tx, rx) = mpsc::channel();
        self.out.send(Update::Ask(Question {
            prompt: question.into(),
            secret,
            reply: Reply::Channel(tx),
            keep: None,
        }));
        rx.recv().map_err(|_| anyhow::anyhow!("Canceled"))
    }
}
type Health = Box<dyn Fn() -> Option<String> + Send>;
pub struct Lanes {
    pub browse: Box<dyn Remote>,
    /// A second handle that works in parallel. Without it, one thread interleaves the work.
    pub transfer: Option<Box<dyn Remote>>,
    /// More handles for transfers of small files, next to `transfer`.
    pub helpers: Vec<Box<dyn Remote>>,
    /// Returns the reason once the connection is gone.
    pub health: Option<Health>,
}
pub type Connect = Box<dyn FnOnce(&Context) -> Result<Lanes> + Send>;

#[derive(Default)]
struct Jobs {
    browse: VecDeque<Job>,
    tasks: VecDeque<Arc<Task>>,
    closed: bool,
}
#[derive(Default)]
pub struct Queue {
    jobs: Mutex<Jobs>,
    wake: Condvar,
}
enum Next {
    Browse(Job),
    Task(Arc<Task>),
}
impl Queue {
    pub fn push(&self, job: Job) -> bool {
        let mut jobs = lock(&self.jobs);
        if !jobs.closed {
            jobs.browse.push_back(job);
            self.wake.notify_all();
        }
        !jobs.closed
    }
    /// Only the newest folder request matters. Returns how many older ones it replaced.
    pub fn list(&self, id: u64, path: String) -> Option<usize> {
        let mut jobs = lock(&self.jobs);
        if jobs.closed {
            return None;
        }
        let before = jobs.browse.len();
        jobs.browse.retain(|j| !matches!(j, Job::List(..)));
        let replaced = before - jobs.browse.len();
        jobs.browse.push_back(Job::List(id, path));
        self.wake.notify_all();
        Some(replaced)
    }
    /// Take a task back. Returns false when it already runs.
    pub fn withdraw(&self, id: u64) -> bool {
        let mut jobs = lock(&self.jobs);
        let before = jobs.tasks.len();
        jobs.tasks.retain(|t| t.id != id);
        before != jobs.tasks.len()
    }
    pub fn task(&self, task: Arc<Task>) -> bool {
        let mut jobs = lock(&self.jobs);
        if !jobs.closed {
            jobs.tasks.push_back(task);
            self.wake.notify_all();
        }
        !jobs.closed
    }
    pub fn close(&self) {
        let mut jobs = lock(&self.jobs);
        jobs.closed = true;
        jobs.browse.clear();
        jobs.tasks.clear();
        self.wake.notify_all();
    }
    pub fn closed(&self) -> bool {
        lock(&self.jobs).closed
    }
    fn next(&self, lane: Lane) -> Option<Next> {
        let mut jobs = lock(&self.jobs);
        loop {
            if jobs.closed {
                return None;
            }
            if lane != Lane::Transfer {
                if let Some(job) = jobs.browse.pop_front() {
                    return Some(Next::Browse(job));
                }
            }
            if lane != Lane::Browse {
                if let Some(task) = jobs.tasks.pop_front() {
                    return Some(Next::Task(task));
                }
            }
            jobs = self.wake.wait(jobs).unwrap_or_else(|e| e.into_inner());
        }
    }
}
#[derive(Clone, Copy, PartialEq)]
enum Lane {
    Browse,
    Transfer,
    Both,
}

pub fn start(connect: Connect, context: Context, queue: Arc<Queue>) {
    thread::spawn(move || {
        let out = context.out.clone();
        let lanes = match connect(&context) {
            Ok(l) => l,
            Err(e) => {
                queue.close();
                out.send(Update::Lost(format!("{e:#}")));
                return;
            }
        };
        let mut env = Env {
            remote: lanes.browse,
            out: out.clone(),
            queue,
            health: lanes.health.map(|h| Arc::new(Mutex::new(h))),
            lane: Lane::Both,
            place: ".".into(),
            helpers: Vec::new(),
        };
        out.send(Update::Connected {
            features: env.remote.features(),
            folders: env.remote.renames_folders(),
            parallel: lanes.transfer.is_some(),
        });
        if let Some(remote) = lanes.transfer {
            env.lane = Lane::Browse;
            let lane = |remote| Env {
                remote,
                out: out.clone(),
                queue: env.queue.clone(),
                health: env.health.clone(),
                lane: Lane::Transfer,
                place: ".".into(),
                helpers: Vec::new(),
            };
            let mut second = lane(remote);
            second.helpers = lanes.helpers.into_iter().map(lane).collect();
            thread::spawn(move || second.run());
        }
        env.run()
    });
}

pub struct Env {
    pub remote: Box<dyn Remote>,
    pub out: Out,
    queue: Arc<Queue>,
    health: Option<Arc<Mutex<Health>>>,
    lane: Lane,
    /// Last folder that opened, used to test the connection.
    place: String,
    /// They share the connection and work on small files of the same transfer.
    pub helpers: Vec<Env>,
}
impl Env {
    fn run(&mut self) {
        while let Some(next) = self.queue.next(self.lane) {
            match next {
                Next::Browse(job) => self.job(job),
                Next::Task(task) => {
                    self.out.send(Update::Started(task.id));
                    let result = transfer::run(self, &task);
                    let result = result.map_err(|e| {
                        self.check(&e);
                        format!("{e:#}")
                    });
                    self.out.send(Update::Finished(task.id, result));
                }
            }
        }
    }
    /// Work that waits while one connection serves a long operation.
    pub fn between(&mut self) {
        while self.lane == Lane::Both {
            let job = lock(&self.queue.jobs).browse.pop_front();
            let Some(job) = job else { break };
            self.job(job)
        }
    }
    fn lists(&mut self) {
        loop {
            let mut jobs = lock(&self.queue.jobs);
            if !matches!(jobs.browse.front(), Some(Job::List(..) | Job::Preview(_))) {
                break;
            }
            let job = jobs.browse.pop_front();
            drop(jobs);
            if let Some(job) = job {
                self.job(job)
            }
        }
    }
    /// Report a lost connection. Returns true when nothing more can work.
    pub fn check(&mut self, error: &anyhow::Error) -> bool {
        if self.queue.closed() {
            return true;
        }
        let reason = if let Some(health) = &self.health {
            lock(health)()
        } else if network(error) {
            // A failed data connection may leave the session usable. Ask the server.
            let place = self.place.clone();
            self.remote
                .list(&place)
                .err()
                .filter(network)
                .map(|e| format!("{e:#}"))
        } else {
            None
        };
        if let Some(reason) = &reason {
            self.queue.close();
            self.out.send(Update::Lost(reason.clone()));
        }
        reason.is_some()
    }
    fn job(&mut self, job: Job) {
        if let Err(e) = self.work(job) {
            if !self.check(&e) {
                self.out.send(Update::Error(format!("{e:#}")));
            }
        }
        self.out.send(Update::Idle);
    }
    fn work(&mut self, job: Job) -> Result<()> {
        match job {
            Job::List(id, path) => {
                let result = self.remote.list(&path);
                let reply = match result {
                    Ok((path, rows)) => {
                        self.place = path.clone();
                        Ok((path, rows))
                    }
                    Err(e) => {
                        self.check(&e);
                        Err(format!("Could not open {}. {e:#}", names::shown(&path)))
                    }
                };
                self.out.send(Update::Listed(id, reply));
            }
            Job::Mkdir(path) => {
                let name = names::shown(names::base(&path));
                self.remote
                    .mkdir(&path)
                    .with_context(|| format!("Could not create {name}"))?;
                self.changed(format!("Created {name}"), &path);
            }
            Job::Rename(from, to) => {
                let name = names::shown(names::base(&from));
                let folder = from.len() > 1 && from.ends_with('/');
                ensure!(
                    !folder || self.remote.renames_folders(),
                    "Folders cannot be renamed here. Copy the files to a new folder instead"
                );
                let from = if folder {
                    from.trim_end_matches('/').into()
                } else {
                    from
                };
                // Some servers replace an existing target without asking.
                let taken = if from.eq_ignore_ascii_case(&to) {
                    // STAT finds the item itself when the server ignores case.
                    let parent = to.rsplit_once('/').map_or(".", |(p, _)| p);
                    let parent = if parent.is_empty() { "/" } else { parent };
                    let (_, entries) = self.remote.list(parent)?;
                    from != to && entries.iter().any(|e| e.name == names::base(&to))
                } else {
                    match self.remote.presence(&to)? {
                        Presence::Found(_) => true,
                        Presence::Missing => false,
                        Presence::Unknown => bail!(
                            "Signalmast cannot see whether {} already exists on this server. \
                             {name} keeps its name, because renaming could replace that file",
                            names::shown(names::base(&to))
                        ),
                    }
                };
                if taken {
                    bail!("{} already exists", names::shown(names::base(&to)))
                }
                self.remote
                    .rename(&from, &to)
                    .with_context(|| format!("Could not rename {name}"))?;
                self.changed(format!("Renamed {name}"), &to);
            }
            Job::Chmod(paths, mode) => {
                let result = paths.iter().try_for_each(|p| {
                    self.remote.chmod(p, mode).with_context(|| {
                        format!(
                            "Could not change permissions of {}",
                            names::shown(names::base(p))
                        )
                    })
                });
                self.out.send(Update::Changed(
                    format!("Changed permissions to {mode:03o}"),
                    None,
                ));
                result?
            }
            Job::Count(id, targets, progress) => {
                let result = self.count(targets, &progress).map_err(|e| {
                    self.check(&e);
                    format!("{e:#}")
                });
                self.out.send(Update::Counted(id, result));
            }
            Job::Delete(targets, progress) => {
                let result = self.delete(&targets, &progress);
                let n = progress.done.load(Ordering::Relaxed);
                self.out.send(Update::Changed(
                    format!("Deleted {n} item{}", if n == 1 { "" } else { "s" }),
                    None,
                ));
                result.context("Not everything was deleted")?
            }
            Job::Preview(path) => {
                let text = self.preview(&path)?;
                self.out.send(Update::Preview(path, text));
            }
            Job::EditOpen(id, remote, local, progress) => {
                let result = edit::open(self.remote.as_mut(), &remote, &local, &progress);
                let result = result.map_err(|e| {
                    let refused = e.downcast_ref::<edit::Refused>().cloned();
                    refused.unwrap_or_else(|| {
                        self.check(&e);
                        edit::Refused {
                            text: format!("{e:#}"),
                            download: false,
                        }
                    })
                });
                self.out.send(Update::EditReady(id, result));
            }
            Job::EditSave {
                id,
                remote,
                local,
                base,
                copy,
            } => {
                let result = edit::save(self.remote.as_mut(), &remote, &local, base, copy);
                let result = result.map_err(|e| {
                    self.check(&e);
                    format!("{e:#}")
                });
                self.out.send(Update::EditSaved(id, result));
            }
        }
        Ok(())
    }
    fn changed(&self, note: String, path: &str) {
        self.out.send(Update::Changed(note, Some(path.into())));
    }
    fn preview(&mut self, path: &str) -> Result<String> {
        struct Text(Vec<u8>);
        impl Write for Text {
            fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
                if self.0.len() + data.len() > PREVIEW {
                    return Err(std::io::Error::other(
                        "Preview shows files up to 256 KiB. Download or edit the file instead",
                    ));
                }
                self.0.extend(data);
                Ok(data.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut text = Text(Vec::new());
        self.remote
            .download(path, &mut text, &Progress::default())?;
        ensure!(
            !text.0.contains(&0),
            "This is not a text file. Download it to view it"
        );
        String::from_utf8(text.0)
            .context("Preview shows UTF-8 text only. Edit or download the file")
    }
    /// Files and folders inside the targets, themselves included. Links count as files.
    fn count(&mut self, targets: Vec<Target>, progress: &Progress) -> Result<(u64, u64)> {
        let mut stack = Vec::new();
        for t in targets {
            let folder = t.folder && !self.remote.is_link(&t.path)?;
            stack.push((t.path, folder, 0))
        }
        let (mut files, mut folders) = (0, 0);
        while let Some((path, folder, depth)) = stack.pop() {
            progress.add(0)?;
            ensure!(files + folders < MAX_WALK, "More than {MAX_WALK} items");
            if folder {
                folders += 1;
                ensure!(depth < MAX_DEPTH, "Folders are nested too deeply");
                let children = self.children(&path)?;
                stack.extend(children.into_iter().map(|(p, f)| (p, f, depth + 1)));
                self.lists();
            } else {
                files += 1
            }
        }
        Ok((files, folders))
    }
    fn children(&mut self, path: &str) -> Result<Vec<(String, bool)>> {
        let (real, rows) = self.remote.walk(path)?;
        // The folder may have become a link since it was listed. Its contents live elsewhere.
        ensure!(
            real.trim_end_matches('/') == path.trim_end_matches('/'),
            "{} is a link to another folder",
            names::shown(path)
        );
        Ok(rows
            .into_iter()
            .map(|r| (names::join(path, &r.name), r.folder && !r.link))
            .collect())
    }
    fn delete(&mut self, targets: &[Target], progress: &Progress) -> Result<()> {
        enum Step {
            Open(String, usize),
            Remove(String, bool),
        }
        let step = |path: String, folder: bool, depth: usize| {
            if folder {
                Step::Open(path, depth)
            } else {
                Step::Remove(path, false)
            }
        };
        let mut stack: Vec<_> = targets
            .iter()
            .rev()
            .map(|t| step(t.path.clone(), t.folder, 0))
            .collect();
        while let Some(next) = stack.pop() {
            // Check before the removal, so Cancel takes effect at once.
            progress.add(0)?;
            match next {
                Step::Open(path, depth) => {
                    ensure!(depth < MAX_DEPTH, "Folders are nested too deeply");
                    if depth == 0 {
                        // The user may have answered long after the listing.
                        self.remote.is_link(&path)?;
                    }
                    let inside = self
                        .remote
                        .enter(&path)
                        .with_context(|| format!("Could not delete {}", names::shown(&path)))?;
                    if inside == Inside::Removed {
                        let _ = progress.add(1);
                        continue;
                    }
                    let children = self.children(&path)?;
                    stack.push(Step::Remove(path, true));
                    stack.extend(children.into_iter().map(|(p, f)| step(p, f, depth + 1)));
                }
                Step::Remove(path, folder) => {
                    self.remote
                        .remove(&path, folder)
                        .with_context(|| format!("Could not delete {}", names::shown(&path)))?;
                    let _ = progress.add(1);
                }
            }
            self.lists();
        }
        Ok(())
    }
}
/// True for errors of the connection itself, not of one file.
fn network(e: &anyhow::Error) -> bool {
    use std::io::ErrorKind::*;
    e.chain().any(|e| {
        e.downcast_ref::<std::io::Error>().is_some_and(|e| {
            matches!(
                e.kind(),
                BrokenPipe
                    | ConnectionReset
                    | ConnectionAborted
                    | ConnectionRefused
                    | NotConnected
                    | UnexpectedEof
                    | TimedOut
                    | WouldBlock
            )
        })
    })
}
