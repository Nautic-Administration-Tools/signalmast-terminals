//! The file browser. All server and disk work runs on worker threads.
mod dialogs;
mod table;
mod view;
use super::{
    edit::{self, Edit, Saved},
    names, ssh,
    transfer::{plural, Batch, Clash, Kind, Task},
    worker::{
        self, Connect, Context, Job, Lanes, Life, Out, Picked, Question, Queue, Target, Update,
    },
};
use crate::{
    askpass,
    block_on::block_on,
    protocol::Profile,
    remote::{Connector, Entry, Features, Login, Progress},
};
use anyhow::Result;
use dialogs::Dialog;
use eframe::egui;
use std::{
    collections::{HashSet, VecDeque},
    path::PathBuf,
    sync::{
        atomic::Ordering,
        mpsc::{self, Receiver},
        Arc,
    },
    time::Instant,
};
use table::{Column, Row, Selection};
#[cfg(test)]
pub use view::GLYPHS;
use zeroize::Zeroizing;

#[derive(PartialEq)]
enum Phase {
    Connecting,
    Ready,
    Lost(String),
}
#[derive(Clone, Copy, PartialEq)]
enum Nav {
    Go,
    Back,
    Forward,
    Stay,
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Open,
    Edit,
    Preview,
    Download,
    UploadFiles,
    UploadFolder,
    NewFolder,
    Rename,
    Delete,
    Permissions,
    CopyPath,
    Properties,
    Refresh,
    SelectAll,
}
#[derive(Clone, PartialEq)]
enum State {
    Waiting,
    Running,
    Done(String),
    Failed(String),
    Canceled,
}
struct Item {
    task: Arc<Task>,
    state: State,
    sample: (Instant, u64),
    speed: f64,
}
type Factory = Box<dyn Fn() -> Connect>;

pub struct Browser {
    title: String,
    /// Makes the next connection. Without it, only the app can reconnect.
    factory: Option<Factory>,
    /// The connection that starts at the first poll.
    first: Option<Connect>,
    login: Login,
    /// Reconnect needs the vault, which only the app can open.
    wants_login: bool,
    life: Arc<Life>,
    queue: Arc<Queue>,
    out: Out,
    events: Receiver<(u64, Update)>,
    phase: Phase,
    features: Features,
    /// The server renames folders too.
    folders: bool,
    /// Transfers have their own channel, so browsing does not wait for them.
    parallel: bool,
    busy: usize,
    status: String,
    error: String,
    /// A file that cannot be edited here. Downloading it is the way out.
    offer: Option<(Entry, String)>,
    log: String,
    questions: VecDeque<Question>,
    answer: Zeroizing<String>,

    home: String,
    current: String,
    rows: Vec<Row>,
    view: Vec<usize>,
    filter: String,
    hidden: bool,
    sort: (Column, bool),
    selected: Selection,
    /// Row index of the keyboard position and of the start of a range.
    cursor: Option<usize>,
    anchor: Option<usize>,
    scroll: Option<usize>,
    offset: f32,
    typed: Option<String>,
    type_focus: bool,
    listing: Option<(u64, String, Nav)>,
    back: Vec<String>,
    forward: Vec<String>,
    /// A folder requested before the connection was ready.
    follow: Option<String>,
    refused: String,
    reveal: Option<String>,
    stale: bool,

    dialog: Option<Dialog>,
    refocus: bool,
    preview: Option<(String, String)>,
    deleting: Option<Arc<Progress>>,
    items: Vec<Item>,
    clash: Option<Clash>,
    clash_all: bool,
    wanted: Vec<(Entry, String)>,
    folder: Option<PathBuf>,
    picking: bool,
    edits: Vec<Edit>,
    next: u64,
}

impl Browser {
    pub fn new(p: &Profile, login: Login) -> Result<Self> {
        let start = ssh::subsystem(p)?;
        let expected = askpass::Expected::new(p, &start.0, &start.1);
        let kept = login.clone();
        let factory: Factory = Box::new(move || {
            let (start, login, expected) = (start.clone(), kept.clone(), expected.clone());
            Box::new(move |link| ssh::connect(start, login, expected, link))
        });
        Ok(Self::with("SFTP", Some(factory), None, login))
    }
    /// Browse any server that implements `Remote`. Connects on the worker thread.
    pub fn remote(title: &str, connect: Connector) -> Self {
        Self::with(title, None, Some(single(connect)), Login::default())
    }
    /// The same with a Reconnect button. The connector of `make` uses `login`.
    pub fn server(title: &str, login: Login, make: impl Fn() -> Connector + 'static) -> Self {
        let factory: Factory = Box::new(move || single(make()));
        Self::with(title, Some(factory), None, login)
    }
    /// Connect in the way of `other`, which did not start yet. This keeps the folder, the
    /// transfers and the edited files.
    pub fn resume(&mut self, mut other: Self) {
        if self.phase == Phase::Connecting || self.phase == Phase::Ready {
            self.abandon()
        }
        self.factory = other.factory.take();
        self.login = std::mem::take(&mut other.login);
        self.first = other.first.take();
        self.wants_login = false;
        self.phase = Phase::Connecting;
        self.status = "Connecting…".into();
    }
    /// The vault is locked. Forget a login that came from it. True when nothing uses it now.
    pub fn vault_locked(&mut self) -> bool {
        self.login.forget_vault() && self.phase != Phase::Connecting
    }
    /// True once after the user chose Reconnect and the vault has to provide the login.
    pub fn wants_login(&mut self) -> bool {
        std::mem::take(&mut self.wants_login)
    }
    fn with(title: &str, factory: Option<Factory>, connect: Option<Connect>, login: Login) -> Self {
        let (tx, events) = mpsc::channel();
        let first = connect.or_else(|| factory.as_ref().map(|f| f()));
        Self {
            title: title.into(),
            factory,
            first,
            login,
            wants_login: false,
            life: Default::default(),
            queue: Default::default(),
            out: Out {
                tx,
                ctx: Default::default(),
                generation: 0,
            },
            events,
            phase: Phase::Connecting,
            features: Features::default(),
            folders: true,
            parallel: false,
            busy: 0,
            status: "Connecting…".into(),
            error: String::new(),
            offer: None,
            log: String::new(),
            questions: VecDeque::new(),
            answer: Default::default(),
            home: String::new(),
            current: String::new(),
            rows: Vec::new(),
            view: Vec::new(),
            filter: String::new(),
            hidden: false,
            sort: (Column::Name, true),
            selected: Selection::default(),
            cursor: None,
            anchor: None,
            scroll: None,
            offset: 0.,
            typed: None,
            type_focus: false,
            listing: None,
            back: Vec::new(),
            forward: Vec::new(),
            follow: None,
            refused: String::new(),
            reveal: None,
            stale: false,
            dialog: None,
            refocus: false,
            preview: None,
            deleting: None,
            items: Vec::new(),
            clash: None,
            clash_all: false,
            wanted: Vec::new(),
            folder: None,
            picking: false,
            edits: Vec::new(),
            next: 0,
        }
    }
    fn connect(&mut self, connect: Connect) {
        self.life = Default::default();
        self.queue = Default::default();
        self.out.generation += 1;
        self.phase = Phase::Connecting;
        self.busy = 0;
        self.status = "Connecting…".into();
        self.error.clear();
        self.log.clear();
        let path = if self.current.is_empty() {
            ".".into()
        } else {
            self.current.clone()
        };
        self.open(path, Nav::Stay);
        let context = Context {
            out: self.out.clone(),
            life: self.life.clone(),
        };
        worker::start(connect, context, self.queue.clone());
    }
    /// The folder on screen. Empty until the first listing arrives.
    pub fn current(&self) -> &str {
        &self.current
    }
    /// Show a folder, such as the one of the terminal. Safe to call on every frame.
    pub fn go_to(&mut self, path: &str) {
        let path = path.trim();
        if path.is_empty() || path.contains('\0') {
            return;
        }
        if self.phase != Phase::Ready || self.current.is_empty() {
            self.follow = Some(path.into());
            return;
        }
        let path = self.resolve(path);
        if path.trim_end_matches('/') == self.current.trim_end_matches('/')
            || path == self.refused
            || self.listing.as_ref().is_some_and(|l| l.1 == path)
        {
            return;
        }
        self.open(path, Nav::Go)
    }
    /// Local copies with changes that are not on the server yet.
    pub fn unsaved_edits(&self) -> Vec<String> {
        self.edits
            .iter()
            .filter(|e| e.unsaved())
            .map(|e| names::shown(names::base(&e.remote)))
            .collect()
    }
    #[cfg(any(test, feature = "testing"))]
    pub fn copies(&self) -> Vec<PathBuf> {
        self.edits.iter().map(|e| e.local.clone()).collect()
    }
    /// Closing the browser now would cut off an upload or a download.
    pub fn copying(&self) -> bool {
        self.running()
            || self
                .edits
                .iter()
                .any(|e| matches!(e.state, edit::State::Uploading))
    }
    #[cfg(any(test, feature = "testing"))]
    pub fn waiting_transfer(&mut self) {
        let kind = Kind::Upload {
            local: "big.iso".into(),
            to: "/".into(),
        };
        self.add("big.iso".into(), kind, &Batch::default())
    }
    /// The browser offers Reconnect itself and keeps its folder and transfers.
    pub fn can_reconnect(&self) -> bool {
        self.factory.is_some()
    }
    pub fn exited(&mut self) -> bool {
        matches!(self.phase, Phase::Lost(_))
    }
    pub fn demo_preview(&mut self) {
        if let Some(i) = self
            .rows
            .iter()
            .position(|r| r.entry.name == "README.md" && !r.entry.folder)
        {
            self.job(Job::Preview(self.path_of(i)));
        }
    }

    fn resolve(&self, path: &str) -> String {
        if path == "~" {
            self.home.clone()
        } else if let Some(rest) = path.strip_prefix("~/") {
            names::join(&self.home, rest)
        } else if path.starts_with('/') || self.current.is_empty() {
            path.into()
        } else {
            names::join(&self.current, path)
        }
    }
    fn path_of(&self, row: usize) -> String {
        names::join(&self.current, &self.rows[row].entry.name)
    }
    fn renamable(&self, row: usize) -> bool {
        let e = &self.rows[row].entry;
        self.features.rename && (self.folders || !e.folder || e.link)
    }
    fn job(&mut self, job: Job) {
        if self.queue.push(job) {
            self.busy += 1
        }
    }
    fn open(&mut self, path: String, nav: Nav) {
        self.next += 1;
        if let Some(replaced) = self.queue.list(self.next, path.clone()) {
            self.busy = (self.busy + 1).saturating_sub(replaced);
            self.listing = Some((self.next, path, nav));
        }
    }
    fn go_back(&mut self) {
        if let Some(path) = self.back.last().cloned() {
            self.open(path, Nav::Back)
        }
    }
    fn go_forward(&mut self) {
        if let Some(path) = self.forward.last().cloned() {
            self.open(path, Nav::Forward)
        }
    }
    fn go_up(&mut self) {
        if self.current.trim_end_matches('/').contains('/') {
            self.open(names::parent(&self.current), Nav::Go)
        }
    }
    fn refresh(&mut self) {
        if !self.current.is_empty() {
            self.open(self.current.clone(), Nav::Stay)
        }
    }

    /// Handle finished work. `show` calls this. Call it for hidden tabs too, so that a save in an
    /// external editor is uploaded while another tab is on screen.
    pub fn poll(&mut self, ctx: &egui::Context) {
        let _ = self.out.ctx.set(ctx.clone());
        if let Some(connect) = self.first.take() {
            self.connect(connect)
        }
        while let Ok((generation, update)) = self.events.try_recv() {
            if generation == 0 || generation == self.out.generation {
                self.update(update)
            }
        }
        if self.stale && self.listing.is_none() && self.phase == Phase::Ready {
            self.stale = false;
            self.refresh()
        }
        for item in &mut self.items {
            let elapsed = item.sample.0.elapsed().as_secs_f64();
            if item.state == State::Running && elapsed >= 0.5 {
                let done = item.task.done();
                let rate = done.saturating_sub(item.sample.1) as f64 / elapsed;
                item.speed = if item.speed == 0. {
                    rate
                } else {
                    item.speed * 0.6 + rate * 0.4
                };
                item.sample = (Instant::now(), done);
            }
        }
    }
    fn update(&mut self, update: Update) {
        match update {
            Update::Ask(q) => self.questions.push_back(q),
            Update::Log(line) => self.log = line,
            Update::Connected {
                features,
                folders,
                parallel,
            } => {
                self.parallel = parallel;
                self.folders = folders;
                self.features = features;
                self.phase = Phase::Ready;
                self.status = "Connected".into();
                self.log.clear();
                // Saves that could not be uploaded while there was no connection.
                for at in 0..self.edits.len() {
                    if std::mem::take(&mut self.edits[at].offline) && self.edits[at].unsaved() {
                        self.save(at, true, false)
                    }
                }
            }
            Update::Lost(reason) => self.lose(reason),
            Update::Idle => self.busy = self.busy.saturating_sub(1),
            Update::Error(text) => {
                self.error = text;
                self.offer = None
            }
            Update::Listed(id, result) => self.listed(id, result),
            Update::Changed(note, reveal) => {
                self.status = note;
                self.deleting = None;
                self.stale = true;
                // Another folder can hold an unrelated item with this name.
                if let Some(path) = reveal.filter(|p| names::parent(p) == self.current) {
                    self.reveal = Some(names::base(&path).into())
                }
            }
            Update::Counted(id, result) => {
                if let Some(Dialog::Delete { id: i, count, .. }) = &mut self.dialog {
                    if *i == id {
                        *count = Some(result)
                    }
                }
            }
            Update::Preview(path, text) => self.preview = Some((path, text)),
            Update::Started(id) => {
                if let Some(item) = self.items.iter_mut().find(|i| i.task.id == id) {
                    item.state = State::Running;
                    item.sample = (Instant::now(), 0);
                    item.speed = 0.;
                }
            }
            Update::Finished(id, result) => {
                self.clash = None;
                if let Some(item) = self.items.iter_mut().find(|i| i.task.id == id) {
                    item.state = match result {
                        Ok(text) => State::Done(text),
                        // The user must know about a file on the server that needs a repair.
                        Err(text)
                            if item.task.progress.cancel.load(Ordering::Relaxed)
                                && !crate::stage::matters(&text) =>
                        {
                            State::Canceled
                        }
                        Err(text) => State::Failed(text),
                    };
                    if matches!(&item.task.kind, Kind::Upload { to, .. } if *to == self.current) {
                        self.stale = true
                    }
                }
            }
            Update::Clash(clash) => {
                self.clash = Some(clash);
                self.clash_all = false;
            }
            Update::Picked(picked) => {
                self.picking = false;
                match picked {
                    Picked::Upload(paths, to) => {
                        self.folder = paths.first().and_then(|p| p.parent()).map(PathBuf::from);
                        self.upload(paths, to)
                    }
                    Picked::Download(to) => {
                        self.folder = Some(to.clone());
                        self.download(to)
                    }
                    Picked::Nothing => {}
                }
            }
            Update::EditReady(id, result) => {
                let out = self.lasting();
                let Some(at) = self.edits.iter().position(|e| e.id == id) else {
                    return;
                };
                match result {
                    Ok((base, sig)) => {
                        let e = &mut self.edits[at];
                        e.base = Some(base);
                        e.synced = Some(sig);
                        e.state = edit::State::Watching;
                        edit::watch(id, e.local.clone(), sig, e.stop.clone(), out);
                        self.status = "Save in your editor to upload the file".into();
                    }
                    Err(refused) => {
                        let e = self.edits.remove(at);
                        if e.progress.cancel.load(Ordering::Relaxed) {
                            return;
                        }
                        self.error = format!(
                            "Could not edit {}. {refused}",
                            names::shown(names::base(&e.remote))
                        );
                        let entry = Entry {
                            name: names::base(&e.remote).into(),
                            ..Default::default()
                        };
                        self.offer = refused.download.then(|| (entry, e.remote.clone()));
                    }
                }
            }
            Update::EditChanged(id, sig) => {
                let Some(at) = self.edits.iter().position(|e| e.id == id) else {
                    return;
                };
                if self.edits[at].synced == Some(sig) {
                    return;
                }
                match self.edits[at].state {
                    edit::State::Uploading => self.edits[at].again = true,
                    // The user still has to answer. The answer uploads the newest version.
                    edit::State::Clash { .. } => {}
                    _ => self.save(at, true, false),
                }
            }
            Update::EditSaved(id, result) => {
                let Some(at) = self.edits.iter().position(|e| e.id == id) else {
                    return;
                };
                let e = &mut self.edits[at];
                let name = names::shown(names::base(&e.remote));
                match result {
                    Ok(Saved::Done { base, sig }) => {
                        // Without an answer, keep the old version. The next save then asks before
                        // it replaces the file, instead of not looking at all.
                        e.base = base.or(e.base);
                        e.synced = Some(sig);
                        e.state = edit::State::Watching;
                        self.status = format!("Uploaded {name}");
                        self.stale |= names::parent(&e.remote) == self.current;
                        if std::mem::take(&mut e.again) && e.unsaved() {
                            self.save(at, true, false)
                        }
                    }
                    Ok(Saved::Copied { name, sig }) => {
                        e.synced = Some(sig);
                        e.again = false;
                        e.state = edit::State::Watching;
                        self.status = format!("Saved a copy as {name}");
                        self.stale |= names::parent(&e.remote) == self.current;
                    }
                    Ok(Saved::Changed { gone }) => e.state = edit::State::Clash { gone },
                    Err(text) => e.state = edit::State::Failed(text),
                }
            }
        }
    }
    /// Updates sent with this survive a reconnect.
    fn lasting(&self) -> Out {
        Out {
            generation: 0,
            ..self.out.clone()
        }
    }
    fn lose(&mut self, reason: String) {
        self.phase = Phase::Lost(reason);
        self.queue.close();
        self.end();
        self.busy = 0;
        self.status.clear();
        self.listing = None;
        self.questions.clear();
        self.answer = Default::default();
        self.clash = None;
        self.dialog = None;
        self.deleting = None;
        self.stale = false;
        for item in &mut self.items {
            if matches!(item.state, State::Waiting | State::Running) {
                item.task.cancel();
                item.state = State::Failed("The connection was lost. Reconnect and retry".into())
            }
        }
        self.edits
            .retain(|e| !matches!(e.state, edit::State::Opening));
        for e in &mut self.edits {
            if matches!(e.state, edit::State::Uploading) {
                e.offline = true;
                e.state = edit::State::Failed("The connection was lost".into())
            }
        }
    }
    /// End the connection now, whatever its worker is doing.
    fn abandon(&mut self) {
        self.lose("Canceled".into());
        // Late updates belong to the connection that just ended.
        self.out.generation += 1;
    }
    fn end(&self) {
        // Ending the OpenSSH process waits for its exit, so do that elsewhere.
        let life = self.life.clone();
        std::thread::spawn(move || life.end());
    }
    fn reconnect(&mut self) {
        if self.login.needs_vault() {
            self.wants_login = true;
            return;
        }
        self.login.retry();
        if let Some(connect) = self.factory.as_ref().map(|f| f()) {
            self.connect(connect)
        }
    }

    fn listed(&mut self, id: u64, result: Result<(String, Vec<Entry>), String>) {
        let Some((_, asked, nav)) = self.listing.take_if(|l| l.0 == id) else {
            return;
        };
        let (path, rows) = match result {
            Ok(r) => r,
            Err(text) => {
                self.refused = asked;
                self.error = text;
                // The start folder must open before anything else works. It may be gone after
                // a reconnect.
                if self.home.is_empty() {
                    self.home = "/".into();
                    self.current = "/".into();
                }
                return;
            }
        };
        self.refused.clear();
        if self.home.is_empty() {
            self.home = path.clone()
        }
        let same = path == self.current;
        let old = std::mem::replace(&mut self.current, path);
        let mut keep = HashSet::new();
        let mut cursor = self.reveal.take();
        match nav {
            Nav::Back => drop(self.back.pop()),
            Nav::Forward => drop(self.forward.pop()),
            _ => {}
        }
        if same {
            keep = self
                .selected
                .iter()
                .map(|&i| self.rows[i].entry.name.clone())
                .collect();
            if cursor.is_some() {
                keep.clear()
            }
            cursor = cursor.or_else(|| self.cursor.map(|i| self.rows[i].entry.name.clone()));
        } else {
            self.error.clear();
            match nav {
                Nav::Back => self.forward.push(old.clone()),
                Nav::Forward => self.back.push(old.clone()),
                _ if !old.is_empty() => {
                    self.back.push(old.clone());
                    self.forward.clear();
                }
                _ => {}
            }
            if self.back.len() > 200 {
                self.back.remove(0);
            }
            self.filter.clear();
            self.scroll = Some(0);
            if !old.is_empty() && names::parent(&old) == self.current {
                cursor = cursor.or_else(|| Some(names::base(&old).into()))
            }
        }
        self.rows = rows.into_iter().map(Row::new).collect();
        self.selected.clear();
        self.cursor = None;
        self.anchor = None;
        for (i, row) in self.rows.iter().enumerate() {
            if keep.contains(&row.entry.name) {
                self.selected.insert(i);
            }
            if cursor.as_deref() == Some(row.entry.name.as_str()) {
                self.cursor = Some(i);
            }
        }
        if let Some(i) = self.cursor {
            if keep.is_empty() {
                self.selected.insert(i);
            }
            self.anchor = Some(i);
        }
        self.arrange();
        if !same {
            self.scroll = self
                .cursor
                .and_then(|c| self.view.iter().position(|&i| i == c))
                .or(Some(0));
        }
        if self.status == "Connected" || self.status.starts_with("Connecting") {
            self.status.clear()
        }
        if let Some(path) = self.follow.take() {
            self.go_to(&path)
        }
    }

    fn act(&mut self, action: Action, ctx: &egui::Context) {
        let chosen = self.chosen();
        match (action, &*chosen) {
            (Action::Refresh, _) => self.refresh(),
            (Action::SelectAll, _) => *self.selected = self.view.iter().copied().collect(),
            (Action::UploadFiles, _) => self.pick(Pick::Files(self.current.clone())),
            (Action::UploadFolder, _) => self.pick(Pick::Folders(self.current.clone())),
            (Action::NewFolder, _) if self.features.mkdir => {
                self.dialog = Some(Dialog::name(&self.current, None))
            }
            (Action::Open, &[i]) => {
                if self.rows[i].entry.folder {
                    self.open(self.path_of(i), Nav::Go)
                } else {
                    self.edit(i)
                }
            }
            (Action::Edit, &[i]) if !self.rows[i].entry.folder => self.edit(i),
            (Action::Preview, &[i]) if !self.rows[i].entry.folder => {
                self.job(Job::Preview(self.path_of(i)))
            }
            (Action::Rename, &[i]) if self.renamable(i) => {
                self.dialog = Some(Dialog::name(&self.current, Some(&self.rows[i].entry)))
            }
            (Action::Rename, &[_]) if self.features.rename => {
                self.error = "Folders cannot be renamed here. Copy the files to a new folder \
                              instead"
                    .into();
                self.offer = None
            }
            (Action::Properties, &[i]) => {
                self.dialog = Some(Dialog::Properties(
                    self.rows[i].entry.clone(),
                    self.path_of(i),
                ))
            }
            (_, []) => {}
            (Action::CopyPath, all) => {
                let paths: Vec<_> = all
                    .iter()
                    .map(|&i| names::shown(&self.path_of(i)))
                    .collect();
                ctx.copy_text(paths.join("\n"));
                self.status = format!("Copied {}", plural(paths.len() as u64, "path"));
            }
            // The items of a dialog that is still open must not change.
            (Action::Download, all) if !self.picking => {
                self.wanted = all
                    .iter()
                    .map(|&i| (self.rows[i].entry.clone(), self.path_of(i)))
                    .collect();
                self.pick(Pick::Target)
            }
            (Action::Permissions, all) if self.features.chmod => {
                let mode = self.rows[all[0]].entry.mode.unwrap_or(0o644);
                self.dialog = Some(Dialog::permissions(
                    all.iter().map(|&i| self.path_of(i)).collect(),
                    mode,
                ))
            }
            (Action::Delete, all) if self.features.remove => {
                let targets: Vec<_> = all
                    .iter()
                    .map(|&i| Target {
                        path: self.path_of(i),
                        folder: self.rows[i].entry.folder && !self.rows[i].entry.link,
                    })
                    .collect();
                self.next += 1;
                let id = self.next;
                let cancel = Arc::new(Progress::default());
                let count = if targets.iter().any(|t| t.folder) {
                    self.job(Job::Count(id, targets.clone(), cancel.clone()));
                    None
                } else {
                    Some(Ok((targets.len() as u64, 0)))
                };
                self.dialog = Some(Dialog::Delete {
                    id,
                    targets,
                    count,
                    cancel,
                })
            }
            _ => {}
        }
    }
    fn edit(&mut self, row: usize) {
        let remote = self.path_of(row);
        if let Some(e) = self.edits.iter().find(|e| e.remote == remote) {
            if !matches!(e.state, edit::State::Opening) {
                let (local, out) = (e.local.clone(), self.lasting());
                std::thread::spawn(move || {
                    if let Err(e) = edit::launch(&local) {
                        out.send(Update::Error(format!("{e:#}")));
                    }
                });
            }
            return;
        }
        self.next += 1;
        match Edit::new(self.next, remote.clone()) {
            Ok(e) => {
                self.job(Job::EditOpen(
                    e.id,
                    remote,
                    e.local.clone(),
                    e.progress.clone(),
                ));
                self.edits.push(e);
            }
            Err(e) => self.error = format!("Could not create a temporary file. {e}"),
        }
    }
    fn save(&mut self, at: usize, check: bool, copy: bool) {
        let e = &mut self.edits[at];
        if self.phase != Phase::Ready {
            e.offline = !copy;
            e.state = edit::State::Failed("Not connected. Reconnect uploads it".into());
            return;
        }
        e.state = edit::State::Uploading;
        let job = Job::EditSave {
            id: e.id,
            remote: e.remote.clone(),
            local: e.local.clone(),
            base: e.base.filter(|_| check),
            copy,
        };
        self.job(job)
    }
    fn close_edit(&mut self, at: usize) {
        let e = self.edits.remove(at);
        if e.unsaved() {
            self.status = format!("Kept your local copy at {}", e.local.display())
        }
    }

    fn pick(&mut self, what: Pick) {
        if self.picking {
            return;
        }
        self.picking = true;
        let mut dialog = rfd::AsyncFileDialog::new();
        if let Some(folder) = &self.folder {
            dialog = dialog.set_directory(folder)
        }
        let out = self.lasting();
        let target = match &what {
            Pick::Files(to) | Pick::Folders(to) => Some(to.clone()),
            Pick::Target => None,
        };
        // macOS must create the dialog here. Every system waits for it elsewhere.
        let send = move |files: Option<Vec<rfd::FileHandle>>| {
            let paths: Vec<_> = files
                .unwrap_or_default()
                .iter()
                .map(|f| f.path().to_owned())
                .collect();
            out.send(Update::Picked(match (target, paths.first()) {
                (_, None) => Picked::Nothing,
                (None, Some(to)) => Picked::Download(to.clone()),
                (Some(target), _) => Picked::Upload(paths, target),
            }));
        };
        match what {
            Pick::Files(_) => {
                let f = dialog.set_title("Choose files to upload").pick_files();
                std::thread::spawn(move || send(block_on(f)));
            }
            Pick::Folders(_) => {
                let f = dialog.set_title("Choose folders to upload").pick_folders();
                std::thread::spawn(move || send(block_on(f)));
            }
            Pick::Target => {
                let f = dialog.set_title("Choose the download folder").pick_folder();
                std::thread::spawn(move || send(block_on(f).map(|h| vec![h])));
            }
        }
    }
    fn download(&mut self, to: PathBuf) {
        let batch = Batch::default();
        for (entry, remote) in std::mem::take(&mut self.wanted) {
            let kind = Kind::Download {
                remote,
                folder: entry.folder,
                size: entry.size,
                modified: entry.modified,
                to: to.clone(),
            };
            self.add(entry.name, kind, &batch)
        }
    }
    fn upload(&mut self, paths: Vec<PathBuf>, to: String) {
        if to.is_empty() || self.phase != Phase::Ready {
            return;
        }
        let batch = Batch::default();
        for local in paths {
            match local.file_name().and_then(|n| n.to_str()) {
                Some(name) => {
                    let to = to.clone();
                    self.add(name.into(), Kind::Upload { local, to }, &batch)
                }
                None => self.error = format!("Cannot upload {}", local.display()),
            }
        }
    }
    fn add(&mut self, name: String, kind: Kind, batch: &Batch) {
        self.next += 1;
        let task = Arc::new(Task::new(self.next, name, kind, batch.clone()));
        let state = if self.queue.task(task.clone()) {
            State::Waiting
        } else {
            State::Failed("Not connected".into())
        };
        self.items.push(Item {
            task,
            state,
            sample: (Instant::now(), 0),
            speed: 0.,
        });
    }
    fn cancel(&mut self, at: usize) {
        let item = &mut self.items[at];
        item.task.cancel();
        if self.queue.withdraw(item.task.id) {
            item.state = State::Canceled
        }
    }
    fn retry(&mut self, at: usize) {
        let item = &mut self.items[at];
        item.task.reset();
        if self.queue.task(item.task.clone()) {
            item.state = State::Waiting
        }
    }
    fn running(&self) -> bool {
        self.items
            .iter()
            .any(|i| matches!(i.state, State::Waiting | State::Running))
    }
}
impl Drop for Browser {
    fn drop(&mut self) {
        self.login.clear();
        for edit in &self.edits {
            edit.progress.cancel.store(true, Ordering::Relaxed)
        }
        for item in &self.items {
            item.task.cancel()
        }
        if let Some(progress) = &self.deleting {
            progress.cancel.store(true, Ordering::Relaxed)
        }
        if let Some(Dialog::Delete { cancel, .. }) = &self.dialog {
            cancel.cancel.store(true, Ordering::Relaxed)
        }
        self.queue.close();
        self.end()
    }
}
fn single(connect: Connector) -> Connect {
    Box::new(move |link| {
        Ok(Lanes {
            browse: connect(link)?,
            transfer: None,
            helpers: Vec::new(),
            health: None,
        })
    })
}
#[test]
fn chosen_files_go_to_the_folder_where_the_dialog_opened() {
    let mut b = Browser::remote("Test", Box::new(|_| anyhow::bail!("not used")));
    b.phase = Phase::Ready;
    b.current = "/other".into();
    let picked = Picked::Upload(vec!["a.txt".into()], "/first".into());
    b.update(Update::Picked(picked));
    let kind = &b.items[0].task.kind;
    assert!(matches!(kind, Kind::Upload { to, .. } if to == "/first"));
}
#[test]
fn a_canceled_upload_still_reports_a_damaged_file() {
    let mut b = Browser::remote("Test", Box::new(|_| anyhow::bail!("not used")));
    let why = anyhow::anyhow!("Canceled");
    for (text, shown) in [
        (why.to_string(), false),
        (format!("{:#}", crate::stage::damaged("/a", why)), true),
    ] {
        b.waiting_transfer();
        let item = b.items.last().unwrap();
        item.task.progress.cancel.store(true, Ordering::Relaxed);
        b.update(Update::Finished(item.task.id, Err(text)));
        let failed = matches!(b.items.last().unwrap().state, State::Failed(_));
        assert_eq!(failed, shown);
    }
}
#[test]
fn a_save_without_a_version_does_not_switch_the_check_off() {
    let mut b = Browser::remote("Test", Box::new(|_| anyhow::bail!("not used")));
    let mut e = Edit::new(1, "/a".into()).unwrap();
    e.base = Some(Default::default());
    b.edits.push(e);
    let sig = (1, std::time::SystemTime::now());
    b.update(Update::EditSaved(1, Ok(Saved::Done { base: None, sig })));
    assert!(b.edits[0].base.is_some());
}
enum Pick {
    /// The server folder for the upload.
    Files(String),
    Folders(String),
    Target,
}
