//! Recursive uploads and downloads with conflict handling.
use super::{
    names,
    worker::{lock, Env, Update},
};
use crate::{
    remote::{Entry, Presence, Progress},
    stage,
};
use anyhow::{bail, ensure, Context, Result};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs::{self, File},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, RecvTimeoutError, Sender},
        Arc, Mutex,
    },
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const MAX_FILES: usize = 1_000_000;
/// The time for a smaller file is mostly waiting for replies, so several go at once.
const SMALL: u64 = 256 * 1024;
const MAX_DEPTH: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Choice {
    Overwrite,
    Skip,
    Rename,
}
/// A question about one existing file. Dropping it cancels the transfer.
pub struct Clash {
    pub name: String,
    /// The existing item is a folder, which a file cannot replace.
    pub folder: bool,
    /// The server does not tell whether the file exists.
    pub unseen: bool,
    pub old: (Option<u64>, Option<i64>),
    pub new: (Option<u64>, Option<i64>),
    pub reply: Sender<(Choice, bool)>,
}
#[derive(Debug)]
pub enum Kind {
    Download {
        remote: String,
        folder: bool,
        size: Option<u64>,
        modified: Option<i64>,
        to: PathBuf,
    },
    Upload {
        local: PathBuf,
        to: String,
    },
}
/// An answer for all remaining conflicts of the items that were added together. The second one is
/// for files that the server does not show.
pub type Batch = Arc<Mutex<[Option<Choice>; 2]>>;
pub struct Task {
    pub id: u64,
    pub name: String,
    pub kind: Kind,
    pub batch: Batch,
    /// The bytes of finished files, and the request to cancel. See `done` and `cancel`.
    pub progress: Progress,
    pub total: AtomicU64,
    pub files: AtomicU64,
    pub finished: AtomicU64,
    /// The folder that is being read, or a file on its way.
    pub current: Mutex<String>,
    active: Mutex<Vec<(String, Arc<Progress>)>>,
    /// Held while the user answers a question.
    asking: Mutex<()>,
    /// Finished files. A retry skips them.
    done: Mutex<HashSet<String>>,
    /// Local names of the items in each server folder. A retry must not give the name of a
    /// finished file to another one, whatever the server lists by then.
    names: Mutex<HashMap<String, HashMap<String, String>>>,
}
impl Task {
    pub fn new(id: u64, name: String, kind: Kind, batch: Batch) -> Self {
        Self {
            id,
            name,
            kind,
            batch,
            progress: Progress::default(),
            total: AtomicU64::new(0),
            files: AtomicU64::new(0),
            finished: AtomicU64::new(0),
            current: Default::default(),
            active: Default::default(),
            asking: Default::default(),
            done: Default::default(),
            names: Default::default(),
        }
    }
    pub fn upload(&self) -> bool {
        matches!(self.kind, Kind::Upload { .. })
    }
    pub fn cancel(&self) {
        self.progress.cancel.store(true, Ordering::Relaxed);
        for (_, file) in lock(&self.active).iter() {
            file.cancel.store(true, Ordering::Relaxed)
        }
    }
    /// The bytes that arrived, also those of files that are not finished.
    pub fn done(&self) -> u64 {
        let active = lock(&self.active);
        let part = active.iter().map(|(_, p)| p.done.load(Ordering::Relaxed));
        part.sum::<u64>() + self.progress.done.load(Ordering::Relaxed)
    }
    fn begin(&self, name: String) -> Arc<Progress> {
        let mut active = lock(&self.active);
        let file = Arc::new(Progress::default());
        // The lock orders this with `cancel`.
        let canceled = self.progress.cancel.load(Ordering::Relaxed);
        file.cancel.store(canceled, Ordering::Relaxed);
        lock(&self.current).clone_from(&name);
        active.push((name, file.clone()));
        file
    }
    /// A failed or skipped file counts too, so that the total stays right.
    fn end(&self, file: &Arc<Progress>, size: u64) {
        let mut active = lock(&self.active);
        active.retain(|(_, p)| !Arc::ptr_eq(p, file));
        if let Some((name, _)) = active.last() {
            lock(&self.current).clone_from(name)
        }
        self.progress.done.fetch_add(size, Ordering::Relaxed);
        self.finished.fetch_add(1, Ordering::Relaxed);
    }
    pub fn reset(&self) {
        self.progress.cancel.store(false, Ordering::Relaxed);
        self.progress.done.store(0, Ordering::Relaxed);
        for n in [&self.total, &self.files, &self.finished] {
            n.store(0, Ordering::Relaxed)
        }
    }
    fn plan(&self, size: u64) {
        let total = self.total.fetch_add(size, Ordering::Relaxed) + size;
        self.progress.total.store(total, Ordering::Relaxed);
        self.files.fetch_add(1, Ordering::Relaxed);
    }
}

struct Item {
    remote: String,
    local: PathBuf,
    size: Option<u64>,
    modified: Option<i64>,
    /// The parent folder is new, so nothing can be in the way.
    fresh: bool,
    /// Not a file but a folder that seems to contain itself.
    circle: bool,
}
enum Outcome {
    Done,
    Skipped,
}
pub fn run(env: &mut Env, task: &Task) -> Result<String> {
    let mut notes = 0;
    let items = match &task.kind {
        Kind::Download {
            remote,
            folder,
            size,
            modified,
            to,
        } => {
            let local = to.join(names::safe(&task.name, cfg!(windows)));
            if *folder {
                scan_remote(env, task, remote, local, &mut notes)?
            } else {
                task.plan(size.unwrap_or(0));
                vec![Item {
                    remote: remote.clone(),
                    local,
                    size: *size,
                    modified: *modified,
                    fresh: false,
                    circle: false,
                }]
            }
        }
        Kind::Upload { local, to } => scan_local(env, task, local, to, &mut notes)?,
    };
    let small = |i: &Item| !i.circle && i.size.is_some_and(|n| n <= SMALL);
    let (few, rest): (VecDeque<_>, _) = (0..items.len()).partition(|&i| small(&items[i]));
    let mut helpers = std::mem::take(&mut env.helpers);
    // The first lane works too.
    let count = helpers.len().min(few.len().saturating_sub(1));
    let run = Run {
        task,
        items: &items,
        waiting: Mutex::new([few, rest]),
        alone: count == 0,
        tally: Default::default(),
        taken: Default::default(),
    };
    thread::scope(|s| {
        for helper in &mut helpers[..count] {
            let run = &run;
            s.spawn(move || run.work(helper, false));
        }
        run.work(env, true)
    });
    env.helpers = helpers;
    let tally = run.tally.into_inner().unwrap_or_else(|e| e.into_inner());
    let repairs = |told: &str| {
        let more = tally.repairs.iter().filter(|r| !told.contains(*r));
        more.map(|r| format!(" {r}.")).collect::<String>()
    };
    if let Some(e) = tally.end {
        let more = repairs(&format!("{e:#}"));
        return Err(if more.is_empty() {
            e
        } else {
            let why = format!("{e:#}.{more}");
            e.context(why)
        });
    }
    let (skipped, failed) = (tally.skipped, tally.failed);
    let mut problem = tally.problem.map(|p| p.1).unwrap_or_default();
    let more = repairs(&problem);
    if !more.is_empty() {
        problem += &format!(".{more}")
    }
    ensure!(
        failed == 0,
        "{failed} of {} failed. {problem}",
        plural(items.len() as u64, "file")
    );
    let mut text = plural(items.len() as u64 - skipped, "file");
    if skipped > 0 {
        text += &format!(", {skipped} skipped")
    }
    if notes > 0 {
        text += &format!(", {} not copied", plural(notes, "link or special item"))
    }
    Ok(text)
}
/// The files of one transfer, shared by all lanes.
struct Run<'a> {
    task: &'a Task,
    items: &'a [Item],
    /// Small files, which every lane takes, and the others, which only the first lane takes.
    waiting: Mutex<[VecDeque<usize>; 2]>,
    /// There is one lane, which then keeps the order of the list.
    alone: bool,
    tally: Mutex<Tally>,
    /// Target names of this transfer. "Keep both" must not take one.
    taken: Mutex<HashSet<String>>,
}
#[derive(Default)]
struct Tally {
    skipped: u64,
    failed: u64,
    /// The first file in the list that failed.
    problem: Option<(usize, String)>,
    /// What the user has to put right on the server.
    repairs: Vec<String>,
    /// Why all lanes stop.
    end: Option<anyhow::Error>,
}
impl Run<'_> {
    fn next(&self, first: bool) -> Option<usize> {
        if lock(&self.tally).end.is_some() {
            return None;
        }
        let [small, rest] = &mut *lock(&self.waiting);
        let large = match (small.front(), rest.front()) {
            (_, None) => false,
            (None, _) => true,
            (Some(s), Some(r)) => !self.alone || r < s,
        };
        if first && large {
            rest.pop_front()
        } else {
            small.pop_front()
        }
    }
    fn work(&self, env: &mut Env, first: bool) {
        while let Some(at) = self.next(first) {
            if first {
                env.between()
            }
            if let Err(e) = self.task.progress.add(0) {
                return self.stop(e);
            }
            let item = &self.items[at];
            let progress = self.task.begin(names::shown(names::base(&item.remote)));
            let result = self.copy(env, item, &progress);
            let result = result.map_err(|e| {
                let fatal = self.task.progress.cancel.load(Ordering::Relaxed) || env.check(&e);
                (e, fatal)
            });
            self.task.end(&progress, item.size.unwrap_or(0));
            if let Err((e, _)) = &result {
                let text = format!("{e:#}");
                if stage::matters(&text) {
                    lock(&self.tally).repairs.push(text)
                }
            }
            match result {
                Ok(skipped) => lock(&self.tally).skipped += skipped as u64,
                Err((e, true)) => return self.stop(e),
                Err((e, false)) => {
                    let mut tally = lock(&self.tally);
                    tally.failed += 1;
                    if tally.problem.as_ref().is_none_or(|p| at < p.0) {
                        let name = names::shown(names::base(&item.remote));
                        tally.problem = Some((at, format!("{name}: {e:#}")))
                    }
                }
            }
        }
    }
    /// Returns true when the user skipped the file now.
    fn copy(&self, env: &mut Env, item: &Item, progress: &Progress) -> Result<bool> {
        if lock(&self.task.done).contains(&item.remote) {
            return Ok(false);
        }
        ensure!(
            !item.circle,
            "This folder seems to contain itself through a link, so Signalmast stopped here"
        );
        let outcome = if self.task.upload() {
            upload(env, self, item, progress)
        } else {
            download(env, self, item, progress)
        }?;
        lock(&self.task.done).insert(item.remote.clone());
        Ok(matches!(outcome, Outcome::Skipped))
    }
    fn stop(&self, e: anyhow::Error) {
        // The other lanes stop for the same reason.
        lock(&self.tally).end.get_or_insert(e);
    }
    /// Take a new name, unless a file of this transfer has it.
    fn reserve(&self, name: &str) -> bool {
        let mut taken = lock(&self.taken);
        if taken.is_empty() {
            taken.extend(self.items.iter().map(|i| {
                if self.task.upload() {
                    i.remote.to_lowercase()
                } else {
                    i.local.to_string_lossy().to_lowercase()
                }
            }))
        }
        taken.insert(name.to_lowercase())
    }
}
pub fn plural(n: u64, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

fn scan_remote(
    env: &mut Env,
    task: &Task,
    remote: &str,
    local: PathBuf,
    notes: &mut u64,
) -> Result<Vec<Item>> {
    let mut items = Vec::new();
    // Links can lead back to a folder that is copied already. Some servers show them as folders.
    let mut visited = HashSet::new();
    let root = env.remote.stat(remote).ok().and_then(|e| e.id);
    let chain: Arc<Vec<String>> = Arc::new(root.into_iter().collect());
    let mut stack = vec![(remote.to_owned(), local, chain, Arc::new(Vec::new()))];
    while let Some((path, local, chain, mut seen)) = stack.pop() {
        env.between();
        task.progress.add(0)?;
        ensure!(seen.len() < MAX_DEPTH, "Folders are nested too deeply");
        *lock(&task.current) = names::shown(names::base(&path));
        let (path, rows) = env
            .remote
            .walk(&path)
            .with_context(|| format!("Could not open {}", names::shown(&path)))?;
        if !visited.insert(path.clone()) {
            *notes += 1;
            continue;
        }
        // Windows servers do not tell links at all. The same contents for the third time in one
        // path are a circle.
        let print = fingerprint(&rows);
        if rows.iter().any(|r| r.folder) && seen.iter().filter(|p| **p == print).count() > 1 {
            task.plan(0);
            items.push(Item {
                remote: path,
                local,
                size: None,
                modified: None,
                fresh: false,
                circle: true,
            });
            continue;
        }
        Arc::make_mut(&mut seen).push(print);
        let fresh = make_folder(&local)?;
        // Different server names can become the same local name.
        let mut all = lock(&task.names);
        let given = all.entry(path.clone()).or_default();
        let mut used: HashSet<_> = given.values().map(|n| n.to_lowercase()).collect();
        for row in rows {
            let name = given.entry(row.name.clone()).or_insert_with(|| {
                let wanted = names::safe(&row.name, cfg!(windows));
                let mut name = wanted.clone();
                let mut n = 1;
                while !used.insert(name.to_lowercase()) {
                    n += 1;
                    name = names::numbered(&wanted, n);
                }
                name
            });
            let (remote, local) = (names::join(&path, &row.name), local.join(name));
            let known = row.id.as_ref().is_some_and(|id| chain.contains(id));
            if row.folder && (row.link || known) {
                // A link can point to its own parent.
                *notes += 1;
            } else if row.folder {
                let mut chain = chain.clone();
                if let Some(id) = row.id {
                    Arc::make_mut(&mut chain).push(id)
                }
                stack.push((remote, local, chain, seen.clone()));
            } else {
                ensure!(items.len() < MAX_FILES, "More than {MAX_FILES} files");
                task.plan(row.size.unwrap_or(0));
                items.push(Item {
                    remote,
                    local,
                    size: row.size,
                    modified: row.modified,
                    fresh,
                    circle: false,
                });
            }
        }
    }
    Ok(items)
}
fn fingerprint(rows: &[Entry]) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut all: Vec<_> = rows
        .iter()
        .map(|r| (&r.name, r.folder, r.size, r.modified))
        .collect();
    all.sort();
    let mut hash = DefaultHasher::new();
    all.hash(&mut hash);
    hash.finish()
}
/// Returns true when the folder is new.
fn make_folder(path: &Path) -> Result<bool> {
    match fs::create_dir(path) {
        Ok(()) => Ok(true),
        Err(_) if path.is_dir() => Ok(false),
        Err(e) => Err(e).with_context(|| format!("Could not create {}", path.display())),
    }
}
fn scan_local(
    env: &mut Env,
    task: &Task,
    local: &Path,
    to: &str,
    notes: &mut u64,
) -> Result<Vec<Item>> {
    let mut items = Vec::new();
    // Follow a link that the user chose, but none inside a folder.
    let meta =
        fs::metadata(local).with_context(|| format!("Could not read {}", local.display()))?;
    let mut stack = vec![(
        local.to_owned(),
        names::join(to, &task.name),
        meta,
        false,
        0,
    )];
    while let Some((local, remote, meta, fresh, depth)) = stack.pop() {
        env.between();
        task.progress.add(0)?;
        if meta.is_file() {
            ensure!(items.len() < MAX_FILES, "More than {MAX_FILES} files");
            task.plan(meta.len());
            items.push(Item {
                size: Some(meta.len()),
                modified: meta.modified().ok().map(unix),
                remote,
                local,
                fresh,
                circle: false,
            });
            continue;
        }
        ensure!(depth < MAX_DEPTH, "Folders are nested too deeply");
        *lock(&task.current) = names::shown(names::base(&remote));
        let fresh = fresh_remote(env, &remote, fresh)?;
        let rows =
            fs::read_dir(&local).with_context(|| format!("Could not open {}", local.display()))?;
        for row in rows {
            let row = row?;
            let name = row.file_name();
            let kind = row.file_type()?;
            match (name.to_str(), kind.is_dir() || kind.is_file()) {
                (Some(name), true) => stack.push((
                    row.path(),
                    names::join(&remote, name),
                    row.metadata()?,
                    fresh,
                    depth + 1,
                )),
                _ => *notes += 1,
            }
        }
    }
    // The stack reverses the order. Restore it for people who watch the list.
    items.reverse();
    Ok(items)
}
fn fresh_remote(env: &mut Env, path: &str, parent_fresh: bool) -> Result<bool> {
    // Object stores have no folders to create.
    if !env.remote.features().mkdir {
        return Ok(false);
    }
    if !parent_fresh {
        if let Presence::Found(old) = env.remote.presence(path)? {
            ensure!(
                old.folder,
                "A file named {} is in the way",
                names::shown(names::base(path))
            );
            return Ok(false);
        }
    }
    env.remote
        .mkdir(path)
        .with_context(|| format!("Could not create folder {}", names::shown(path)))?;
    Ok(true)
}
pub fn unix(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Ask what to do. Without `old` the server does not tell whether the file exists.
fn decide(env: &Env, task: &Task, item: &Item, old: Option<&Entry>) -> Result<Choice> {
    let unseen = old.is_none();
    let empty = Entry::default();
    let old = old.unwrap_or(&empty);
    let answered = || {
        let choice = lock(&task.batch)[unseen as usize];
        choice.filter(|c| !(old.folder && *c == Choice::Overwrite))
    };
    if let Some(choice) = answered() {
        return Ok(choice);
    }
    let _one = lock(&task.asking);
    // The answer to the question of another lane can cover this file.
    task.progress.add(0)?;
    if let Some(choice) = answered() {
        return Ok(choice);
    }
    let (reply, answer) = mpsc::channel();
    env.out.send(Update::Clash(Clash {
        name: names::shown(names::base(&item.remote)),
        folder: old.folder,
        unseen,
        old: (old.size, old.modified),
        new: (item.size, item.modified),
        reply,
    }));
    loop {
        match answer.recv_timeout(Duration::from_millis(200)) {
            Ok((choice, all)) => {
                if all {
                    lock(&task.batch)[unseen as usize] = Some(choice)
                }
                ensure!(
                    !(old.folder && choice == Choice::Overwrite),
                    "A folder with this name exists"
                );
                return Ok(choice);
            }
            Err(RecvTimeoutError::Timeout) => task.progress.add(0)?,
            Err(RecvTimeoutError::Disconnected) => {
                task.cancel();
                bail!("Canceled")
            }
        }
    }
}
fn download(env: &mut Env, run: &Run, item: &Item, progress: &Progress) -> Result<Outcome> {
    let mut target = item.local.clone();
    let mut overwrite = false;
    if let Ok(meta) = target.symlink_metadata() {
        let old = Entry {
            folder: target.is_dir(),
            size: Some(meta.len()),
            modified: meta.modified().ok().map(unix),
            ..Default::default()
        };
        match decide(env, run.task, item, Some(&old))? {
            Choice::Overwrite => overwrite = true,
            Choice::Skip => return Ok(Outcome::Skipped),
            Choice::Rename => {
                target = names::free(&target, |p| run.reserve(&p.to_string_lossy()))
                    .context("Could not find a free name")?
            }
        }
    }
    let folder = target.parent().context("Missing target folder")?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".signalmast-").suffix(".part");
    #[cfg(unix)]
    {
        // Temporary files are private by default. A download follows the umask.
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o666));
    }
    let mut temp = builder
        .tempfile_in(folder)
        .with_context(|| format!("Could not write in {}", folder.display()))?;
    env.remote
        .download(&item.remote, temp.as_file_mut(), progress)?;
    let modified = env.remote.modified(&item.remote).or(item.modified);
    if let Some(t) = modified.and_then(|t| u64::try_from(t).ok()) {
        if let Some(t) = UNIX_EPOCH.checked_add(Duration::from_secs(t)) {
            let _ = temp.as_file().set_modified(t);
        }
    }
    if overwrite {
        temp.persist(&target).map_err(|e| e.error)
    } else {
        temp.persist_noclobber(&target).map_err(|e| e.error)
    }
    .with_context(|| format!("Could not save {}", target.display()))?;
    Ok(Outcome::Done)
}
fn upload(env: &mut Env, run: &Run, item: &Item, progress: &Progress) -> Result<Outcome> {
    let mut target = item.remote.clone();
    let mut overwrite = false;
    let there = if item.fresh {
        Presence::Missing
    } else {
        env.remote.presence(&target)?
    };
    let old = match &there {
        Presence::Found(e) => Some(e),
        _ => None,
    };
    if there != Presence::Missing {
        match decide(env, run.task, item, old)? {
            Choice::Overwrite => overwrite = true,
            Choice::Skip => return Ok(Outcome::Skipped),
            Choice::Rename => target = free_name(env.remote.as_mut(), &target, |p| run.reserve(p))?,
        }
    }
    let mut file = File::open(&item.local)
        .with_context(|| format!("Could not open {}", item.local.display()))?;
    let meta = file.metadata()?;
    env.remote
        .upload(&target, &mut file, meta.len(), overwrite, progress)?;
    // Not every server can do this, and the file itself is complete.
    if let Ok(time) = meta.modified() {
        if let Err(e) = env.remote.set_modified(&target, unix(time)) {
            env.check(&e);
        }
    }
    Ok(Outcome::Done)
}
/// `ours` refuses names that others will use.
pub fn free_name(
    remote: &mut dyn crate::remote::Remote,
    path: &str,
    ours: impl Fn(&str) -> bool,
) -> Result<String> {
    let (dir, name) = (names::parent(path), names::base(path).to_owned());
    for n in 2..1000 {
        let next = names::join(&dir, &names::numbered(&name, n));
        match remote.presence(&next)? {
            Presence::Found(_) => {}
            Presence::Missing if ours(&next) => return Ok(next),
            Presence::Missing => {}
            Presence::Unknown => {
                bail!("Signalmast cannot see which names are free on this server. Choose another name")
            }
        }
    }
    bail!("Could not find a free name")
}
