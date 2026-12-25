//! The window of a shared session list: join one, see who changed what, and decide who has access.
use super::*;
use appearance::{bold, primary};
use catalog::Snapshot;
use std::sync::mpsc::{self, Receiver};
use team::{Change, Me, Person, Role, Version};
use zeroize::Zeroizing;

#[derive(Default, Clone, Copy, PartialEq)]
enum Page {
    #[default]
    History,
    People,
}
enum Ask {
    Restore(Version),
    Key(String),
    Remove(String),
    Leave,
}
#[derive(Default)]
struct Loaded {
    me: Option<Me>,
    history: Vec<Version>,
    people: Vec<Person>,
}
enum Done {
    /// The address and the key that worked.
    Joined(
        String,
        Zeroizing<String>,
        anyhow::Result<(Snapshot, Option<Me>)>,
    ),
    Loaded(anyhow::Result<Loaded>),
    /// The person and the new access key.
    Changed(String, anyhow::Result<Option<Zeroizing<String>>>),
    Restored(anyhow::Result<()>),
}
#[derive(Default)]
pub struct Sharing {
    pub open: bool,
    address: String,
    key: Zeroizing<String>,
    forget: bool,
    page: Page,
    /// The list that `loaded` describes.
    of: String,
    loaded: Loaded,
    job: Option<Receiver<Done>>,
    /// The list in use when the job started. Its result says nothing about another one.
    started: String,
    ask: Option<Ask>,
    /// Asks for another key of the list in use.
    rejoin: bool,
    name: String,
    role: Role,
    made: Option<(String, Zeroizing<String>)>,
    /// Own sessions that can go into an empty shared list.
    offer: Vec<Profile>,
    problem: String,
}
impl Sharing {
    /// `using` is the list in use now.
    fn work(
        &mut self,
        using: &str,
        ctx: &egui::Context,
        work: impl FnOnce() -> Done + Send + 'static,
    ) {
        self.started = using.into();
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        self.job = Some(rx);
        self.problem.clear();
        std::thread::spawn(move || {
            let _ = tx.send(work());
            wake::main(&ctx)
        });
    }
    fn load(&mut self, source: &str, ctx: &egui::Context) {
        let using = source;
        let source = source.to_owned();
        self.work(using, ctx, move || {
            Done::Loaded((|| {
                let me = team::me(&source)?;
                let role = me.as_ref().map_or(Role::Read, |m| m.role);
                Ok(Loaded {
                    history: match role {
                        Role::Read => vec![],
                        _ => team::history(&source)?,
                    },
                    people: match role {
                        Role::Admin => team::people(&source)?,
                        _ => vec![],
                    },
                    me,
                })
            })())
        })
    }
    fn change(&mut self, source: &str, name: &str, change: Change, ctx: &egui::Context) {
        let using = source;
        let (source, name) = (source.to_owned(), name.to_owned());
        self.work(using, ctx, move || {
            let result = team::change(&source, &change);
            Done::Changed(name, result)
        })
    }
    /// Forget what was typed or shown once.
    fn close(&mut self) {
        self.key = Default::default();
        self.made = None;
        self.ask = None;
        self.rejoin = false;
        self.problem.clear()
    }
}
fn what(v: &Version) -> String {
    let parts: Vec<_> = [
        (v.added, "added"),
        (v.changed, "changed"),
        (v.removed, "removed"),
    ]
    .iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, text)| format!("{n} {text}"))
    .collect();
    match parts.is_empty() {
        true if v.by.is_empty() => "First version".into(),
        true => "Order or settings of the list".into(),
        false => parts.join(", "),
    }
}
impl App {
    pub fn on_shared_list(&self) -> bool {
        catalog::remote(&self.settings.source)
    }
    /// The server lets this user open sessions, but not change them.
    pub fn read_only(&self) -> bool {
        self.on_shared_list() && self.snapshot.role == Role::Read
    }
    /// Use another list from now on. The vault stays.
    fn use_list(&mut self, source: &str, s: Snapshot) -> anyhow::Result<()> {
        let mut next = self.settings.clone();
        next.source = source.into();
        next.save()?;
        self.refresh = None;
        self.settings = next;
        self.adopt_snapshot(s);
        self.last = Some(std::time::Instant::now());
        Ok(())
    }
    fn shared_done(&mut self, done: Done, ctx: &egui::Context) -> anyhow::Result<()> {
        match done {
            Done::Joined(source, key, result) => {
                let (snapshot, me) = result?;
                let remember = !self.sharing.forget;
                if source == self.settings.source {
                    team::set_key(&source, &key, remember)?;
                    if self.sync.dirty() {
                        // Edits that the old key could not save.
                        self.save_again()
                    } else {
                        self.use_list(&source, snapshot)?
                    }
                    self.notice = "The new access key works".into()
                } else {
                    anyhow::ensure!(
                        !self.sync.dirty(),
                        "Your last changes are not saved yet. Connect again after that."
                    );
                    let own = (!self.on_shared_list()).then(|| self.settings.source.clone());
                    let rows = self.profiles.clone();
                    if let Some(own) = &own {
                        self.local.own_list = own.clone();
                        self.local.save()?
                    }
                    // The key before the list, so that a failure leaves the list of before.
                    team::set_key(&source, &key, remember)?;
                    self.use_list(&source, snapshot)?;
                    if own.is_some() && self.profiles.is_empty() && !self.read_only() {
                        self.sharing.offer = rows
                    }
                    self.notice = match &me {
                        Some(me) => format!("Welcome {}. You use the shared list now", me.name),
                        None => "You use the shared list now".into(),
                    }
                }
                let s = &mut self.sharing;
                s.key = Default::default();
                s.rejoin = false;
                s.of = source.clone();
                s.load(&source, ctx)
            }
            Done::Loaded(result) => self.sharing.loaded = result?,
            Done::Changed(name, result) => {
                let key = result?;
                let source = self.settings.source.clone();
                self.sharing.name.clear();
                self.sharing.made = key.map(|k| (name, k));
                self.sharing.load(&source, ctx)
            }
            Done::Restored(result) => {
                result?;
                self.notice = "The earlier version is back".into();
                self.sharing.of.clear();
                self.start_refresh(ctx)
            }
        }
        Ok(())
    }
    pub fn sharing_window(&mut self, ctx: &egui::Context) {
        if let Some(done) = self.sharing.job.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.sharing.job = None;
            let same = self.sharing.started == self.settings.source;
            // A new key is shown only once, so it is never dropped.
            if !same && !matches!(done, Done::Changed(..)) {
                self.sharing.problem = "You use another list now, so nothing changed here.".into()
            } else if let Err(e) = self.shared_done(done, ctx) {
                self.sharing.problem = team::explain(&e)
            }
        }
        if !self.sharing.open {
            return;
        }
        let shared = self.on_shared_list();
        let idle = self.sharing.job.is_none() && !self.sync.running();
        if shared && idle && self.capture.is_none() && self.sharing.of != self.settings.source {
            let source = self.settings.source.clone();
            self.sharing.of = source.clone();
            self.sharing.loaded = Default::default();
            self.sharing.load(&source, ctx)
        }
        let mut open = true;
        egui::Window::new("Shared sessions")
            .open(&mut open)
            .default_size([640., 430.])
            .max_width(dialogs::breadth(ctx))
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(ctx.screen_rect().center())
            .collapsible(false)
            .show(ctx, |ui| {
                // Dialogs hold positions in the list, which this window can replace.
                ui.add_enabled_ui(!self.modal(), |ui| {
                    dialogs::scroll(ui, 0., |ui| {
                        if shared && !self.sharing.rejoin {
                            self.shared_list(ui)
                        } else {
                            self.join_form(ui)
                        }
                        if !self.sharing.problem.is_empty() {
                            ui.add_space(4.);
                            let text = RichText::new(&self.sharing.problem)
                                .color(ui.visuals().error_fg_color);
                            ui.add(egui::Label::new(text).wrap());
                        }
                    })
                });
            });
        // Escape may have closed it meanwhile.
        self.sharing.open &= open;
        if !self.sharing.open {
            self.sharing.close()
        }
    }
    fn join_form(&mut self, ui: &mut egui::Ui) {
        if self.sharing.rejoin {
            ui.label(bold("Enter an access key for this list").size(15.));
            ui.weak("An admin of the list can make a new key for you.");
        } else {
            ui.label(bold("Use one session list with your team").size(15.));
            ui.weak(
                "Everybody sees the same servers and folders, and a change reaches the others \
                 by itself. Passwords and keys stay in your own vault.",
            );
        }
        ui.add_space(8.);
        let s = &mut self.sharing;
        let mut go = false;
        egui::Grid::new("join")
            .num_columns(2)
            .spacing([12., 8.])
            .show(ui, |ui| {
                let label = ui.label("Address").id;
                ui.add(
                    egui::TextEdit::singleline(&mut s.address)
                        .hint_text("https://sessions.example.org")
                        .desired_width(360.),
                )
                .labelled_by(label);
                ui.end_row();
                let label = ui.label("Access key").id;
                let r = ui
                    .add(
                        egui::TextEdit::singleline(&mut *s.key)
                            .password(true)
                            .hint_text("signalmast_…")
                            .desired_width(360.),
                    )
                    .labelled_by(label);
                go = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                ui.end_row();
                if team::CAN_REMEMBER {
                    ui.label("");
                    let mut keep = !s.forget;
                    ui.checkbox(&mut keep, "Remember the key on this computer")
                        .on_hover_text("Encrypted by Windows for your account");
                    s.forget = !keep;
                    ui.end_row();
                }
            });
        ui.add_space(6.);
        let mut start = false;
        ui.horizontal(|ui| {
            let ready = s.job.is_none() && !s.address.trim().is_empty() && !s.key.trim().is_empty();
            let button = ui.add_enabled_ui(ready, |ui| primary(ui, "Connect")).inner;
            start = ready && (button.clicked() || go);
            if s.job.is_some() {
                ui.spinner();
                ui.label("Reading the shared list…");
            } else if s.rejoin && ui.button("Cancel").clicked() {
                s.rejoin = false
            }
        });
        if s.rejoin && !start {
            return;
        }
        ui.add_space(8.);
        ui.weak(
            "No server yet? signalmast-share comes with Signalmast and runs on a computer, in Docker or \
             in Kubernetes. The guide docs/sharing.md explains it.",
        );
        ui.weak("Your own list stays on this computer and you can go back to it.");
        if start {
            if self.sync.dirty() && !s.rejoin {
                self.sharing.problem = "Your last changes are not saved yet.".into();
                return;
            }
            match team::address(&s.address) {
                Err(e) => s.problem = e.to_string(),
                Ok(source) if s.rejoin && source != self.settings.source => {
                    s.problem =
                        "This is the address of another list. Choose Use my own list first.".into()
                }
                Ok(source) => {
                    let key = Zeroizing::new(s.key.trim().to_owned());
                    s.work(&self.settings.source, ui.ctx(), move || {
                        let result = team::join(&source, &key);
                        Done::Joined(source, key, result)
                    })
                }
            }
        }
    }
    fn shared_list(&mut self, ui: &mut egui::Ui) {
        let source = self.settings.source.clone();
        let (mut reload, mut copy) = (false, false);
        let role = self.sharing.loaded.me.as_ref().map(|m| m.role);
        let host = url_host(&source);
        ui.horizontal(|ui| {
            ui.label(bold(&host).size(15.));
            if self.sharing.job.is_some() {
                ui.spinner();
            }
        });
        ui.weak(match &self.sharing.loaded.me {
            Some(me) => format!(
                "You are {}. {}. {} sessions.",
                me.name,
                me.role.label(),
                self.profiles.len()
            ),
            None => format!("{} sessions.", self.profiles.len()),
        });
        ui.add_space(2.);
        ui.horizontal(|ui| {
            let idle = self.sharing.job.is_none();
            if ui.add_enabled(idle, egui::Button::new("Refresh")).clicked() {
                reload = true
            }
            if ui
                .add_enabled(idle, egui::Button::new("Use my own list…"))
                .clicked()
            {
                self.sharing.ask = Some(Ask::Leave)
            }
            if ui
                .add_enabled(idle, egui::Button::new("Change key…"))
                .on_hover_text("When yours was lost or replaced")
                .clicked()
            {
                self.sharing.address = source.clone();
                self.sharing.rejoin = true
            }
        });
        if !self.sharing.offer.is_empty() && self.profiles.is_empty() {
            let n = self.sharing.offer.len();
            ui.add_space(6.);
            ui.label(format!(
                "This list is empty. You can put the {n} sessions of your own list in it. \
                 Everybody with access then sees their names, addresses and user names. \
                 Passwords are not included."
            ));
            ui.horizontal(|ui| {
                copy = primary(ui, "Copy my sessions").clicked();
                if ui.button("Start empty").clicked() {
                    self.sharing.offer.clear()
                }
            });
        }
        ui.separator();
        if self.sharing.ask.is_some() {
            self.shared_question(ui, &source)
        } else if let Some((name, key)) = &self.sharing.made {
            let mut done = false;
            ui.label(bold(format!("Access key for {name}")));
            ui.add(egui::Label::new(RichText::new(key.as_str()).monospace()).wrap());
            ui.label("Signalmast shows this key only now. Send it in a safe way.");
            ui.horizontal(|ui| {
                if ui.button("Copy key").clicked() {
                    ui.ctx().copy_text(key.to_string())
                }
                if ui.button("Copy invitation").clicked() {
                    ui.ctx().copy_text(format!(
                        "Open Signalmast Terminals and choose Tools, Shared sessions.\nAddress: \
                         {source}\nAccess key: {}",
                        key.as_str()
                    ))
                }
                done = primary(ui, "Done").clicked()
            });
            if done {
                self.sharing.made = None
            }
        } else {
            match role {
                None if self.sharing.job.is_none() && self.sharing.problem.is_empty() => {
                    ui.label(
                        "This server is older than 0.13. It has one key for everybody, and no \
                         history.",
                    );
                }
                None => {}
                Some(Role::Read) => {
                    ui.label("You can open sessions of this list, but not change them.");
                }
                Some(role) => {
                    if role == Role::Admin {
                        ui.horizontal(|ui| {
                            for (page, name) in
                                [(Page::History, "History"), (Page::People, "People")]
                            {
                                ui.selectable_value(&mut self.sharing.page, page, name);
                            }
                        });
                        ui.add_space(4.);
                    }
                    if role == Role::Admin && self.sharing.page == Page::People {
                        self.shared_people(ui, &source)
                    } else {
                        self.shared_history(ui)
                    }
                }
            }
        }
        if reload {
            self.sharing.load(&source, ui.ctx());
            self.start_refresh(ui.ctx())
        }
        if copy {
            let rows = std::mem::take(&mut self.sharing.offer);
            if let Err(e) = self.merge_rows(rows, 0) {
                self.sharing.problem = format!("{e:#}")
            }
            self.sharing.of.clear()
        }
    }
    fn shared_question(&mut self, ui: &mut egui::Ui, source: &str) {
        let Some(ask) = self.sharing.ask.take() else {
            return;
        };
        let (title, text, action) = match &ask {
            Ask::Restore(v) => (
                format!("Go back to the version of {}?", team::ago(v.time)),
                format!(
                    "The list gets its {} sessions of that moment for everybody. Later changes \
                     disappear from the list, but stay in the history.",
                    v.sessions
                ),
                "Restore",
            ),
            Ask::Key(name) => (
                format!("Make a new access key for {name}?"),
                "The old key stops working at once.".into(),
                "Make new key",
            ),
            Ask::Remove(name) => (
                format!("Take away the access of {name}?"),
                "Their copy of Signalmast cannot read or change the list any more. Sessions they saw \
                 stay known to them, so change passwords where that matters."
                    .into(),
                "Remove",
            ),
            Ask::Leave => (
                "Use your own list again?".into(),
                "The shared list stays as it is. This computer forgets the access key, so keep it \
                 somewhere if you want to come back."
                    .into(),
                "Use my own list",
            ),
        };
        ui.label(bold(title));
        ui.label(text);
        let (mut yes, mut no) = (false, false);
        ui.horizontal(|ui| {
            yes = primary(ui, action).clicked();
            no = ui.button("Cancel").clicked()
        });
        if no {
            return;
        }
        if !yes {
            self.sharing.ask = Some(ask);
            return;
        }
        match ask {
            Ask::Restore(v) => {
                let using = source;
                let source = source.to_owned();
                self.sharing.work(using, ui.ctx(), move || {
                    Done::Restored(team::restore(&source, v.id))
                })
            }
            Ask::Key(name) => {
                let change = Change::Key { name: name.clone() };
                self.sharing.change(source, &name, change, ui.ctx())
            }
            Ask::Remove(name) => {
                let change = Change::Remove { name: name.clone() };
                self.sharing.change(source, &name, change, ui.ctx())
            }
            Ask::Leave => {
                if let Err(e) = self.leave_shared_list() {
                    self.sharing.problem = format!("{e:#}")
                }
            }
        }
    }
    fn leave_shared_list(&mut self) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.sync.dirty(),
            "Your last changes are not saved yet. Save or discard them first."
        );
        let own = match self.local.own_list.as_str() {
            "" => store::file("sessions.json").display().to_string(),
            own => own.to_owned(),
        };
        let s = Snapshot::read(&own)?;
        self.use_list(&own, s)?;
        self.sharing = Sharing {
            open: true,
            address: std::mem::take(&mut self.sharing.address),
            ..Default::default()
        };
        self.notice = "You use your own list again".into();
        team::forget_key()
    }
    fn shared_history(&mut self, ui: &mut egui::Ui) {
        if self.sharing.loaded.history.is_empty() {
            if self.sharing.job.is_none() {
                ui.weak("No changes yet. Earlier versions of the list appear here.");
            }
            return;
        }
        let busy = self.sharing.job.is_some() || self.sync.dirty();
        let mut ask = None;
        egui::ScrollArea::horizontal().show(ui, |ui| {
            egui::Grid::new("shared history")
                .striped(true)
                .num_columns(5)
                .spacing([18., 7.])
                .show(ui, |ui| {
                    for heading in ["When", "Who", "What", "Sessions", ""] {
                        ui.label(bold(heading));
                    }
                    ui.end_row();
                    for (i, v) in self.sharing.loaded.history.iter().enumerate() {
                        ui.label(team::ago(v.time));
                        if v.by.is_empty() {
                            ui.weak("Not known")
                                .on_hover_text("Changed in the file on the server")
                        } else {
                            ui.label(&v.by)
                        };
                        let r = ui.label(what(v));
                        if !v.names.is_empty() {
                            r.on_hover_text(v.names.join("\n"));
                        }
                        ui.label(v.sessions.to_string());
                        if i == 0 {
                            ui.weak("Now");
                        } else if ui
                            .add_enabled(!busy, egui::Button::new("Restore…"))
                            .clicked()
                        {
                            ask = Some(Ask::Restore(v.clone()))
                        }
                        ui.end_row();
                    }
                });
        });
        if ask.is_some() {
            self.sharing.ask = ask
        }
    }
    fn shared_people(&mut self, ui: &mut egui::Ui, source: &str) {
        let s = &mut self.sharing;
        let idle = s.job.is_none();
        let mut change = None;
        ui.horizontal(|ui| {
            let r = ui.add(
                egui::TextEdit::singleline(&mut s.name)
                    .hint_text("Name of a person or computer")
                    .desired_width(220.),
            );
            appearance::named(r, "Name of the new person");
            role_choice(ui, "new role", &mut s.role);
            let ready = idle && !s.name.trim().is_empty();
            if ui
                .add_enabled_ui(ready, |ui| primary(ui, "Give access"))
                .inner
                .clicked()
            {
                let name = s.name.trim().to_owned();
                change = Some((name.clone(), Change::Add { name, role: s.role }))
            }
        });
        ui.add_space(6.);
        if s.loaded.people.is_empty() {
            ui.weak("Only the owner of the server has access.");
        }
        egui::ScrollArea::horizontal().show(ui, |ui| {
            egui::Grid::new("shared people")
                .striped(true)
                .num_columns(4)
                .spacing([18., 7.])
                .show(ui, |ui| {
                    for p in &s.loaded.people {
                        ui.label(&p.name);
                        let mut role = p.role;
                        ui.add_enabled_ui(idle, |ui| role_choice(ui, &p.name, &mut role));
                        if role != p.role {
                            let name = p.name.clone();
                            change = Some((name.clone(), Change::Role { name, role }))
                        }
                        ui.weak(match p.seen {
                            Some(t) => format!("Here {}", team::ago(t)),
                            None => "Not seen lately".into(),
                        })
                        .on_hover_text("Since the server started");
                        ui.add_enabled_ui(idle, |ui| {
                            ui.horizontal(|ui| {
                                if ui.button("New key…").clicked() {
                                    s.ask = Some(Ask::Key(p.name.clone()))
                                }
                                if ui.button("Remove…").clicked() {
                                    s.ask = Some(Ask::Remove(p.name.clone()))
                                }
                            })
                        });
                        ui.end_row();
                    }
                });
        });
        ui.add_space(4.);
        ui.weak("Can view: open sessions. Can edit: also change and restore. Admin: also decide who has access.");
        if let Some((name, c)) = change {
            self.sharing.change(source, &name, c, ui.ctx())
        }
    }
    /// Fictional content for a screenshot.
    pub fn sharing_demo(&mut self, people: bool) {
        self.settings.source = "https://sessions.example.org/sessions.json".into();
        let now = signalmast_core::time::now() as u64;
        let s = &mut self.sharing;
        s.open = true;
        s.page = if people { Page::People } else { Page::History };
        let v = |id, ago, by: &str, added, changed, removed, sessions| Version {
            id,
            time: now - ago,
            by: by.into(),
            added,
            changed,
            removed,
            sessions,
            names: vec![],
        };
        s.loaded = Loaded {
            me: Some(Me {
                name: "Alex".into(),
                role: Role::Admin,
            }),
            history: vec![
                v(5, 240, "Sam", 0, 1, 0, 9),
                v(4, 7300, "Alex", 2, 0, 0, 9),
                v(3, 90_000, "Kim", 0, 3, 1, 7),
                v(2, 180_000, "Alex", 8, 0, 0, 8),
                v(1, 180_000, "", 0, 0, 0, 0),
            ],
            people: [
                ("Alex", Role::Admin, Some(5)),
                ("Kim", Role::Edit, Some(9000)),
                ("Sam", Role::Edit, Some(240)),
                ("Meeting room PC", Role::Read, None),
            ]
            .map(|(name, role, seen)| Person {
                name: name.into(),
                role,
                seen: seen.map(|s| now - s),
            })
            .into(),
        }
    }
}
fn url_host(source: &str) -> String {
    let rest = source.split_once("://").map_or(source, |x| x.1);
    rest.split('/').next().unwrap_or_default().to_owned()
}
fn role_choice(ui: &mut egui::Ui, id: &str, role: &mut Role) {
    egui::ComboBox::from_id_salt(("role", id))
        .width(95.)
        .selected_text(role.label())
        .show_ui(ui, |ui| {
            for r in Role::ALL {
                ui.selectable_value(role, r, r.label());
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{kittest::Queryable, Harness};
    use std::{
        process::{Child, Command},
        time::Instant,
    };

    struct Server(Child, String);
    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    type Window = Harness<'static, App>;
    fn until(h: &mut Window, what: &str, done: impl Fn(&App) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !done(h.state()) {
            assert!(
                Instant::now() < end,
                "{what}: {} {}",
                h.state().sharing.problem,
                h.state().error
            );
            std::thread::sleep(Duration::from_millis(10));
            h.step()
        }
        h.run_steps(3)
    }
    fn press(h: &mut Window, name: &str) {
        // The start page can have a button of the same name below the window.
        h.get_all_by_label(name).last().unwrap().click();
        h.run_steps(3)
    }
    fn idle(a: &App) -> bool {
        a.sharing.job.is_none() && !a.sync.dirty() && a.refresh.is_none()
    }

    /// The window and the real server: join, copy the own sessions, let a viewer in, restore,
    /// replace the key, and go back to the own list.
    #[test]
    fn a_team_list_from_beginning_to_end() {
        let program = std::env::current_exe().unwrap();
        let program = program.ancestors().nth(2).unwrap();
        let program = program.join(format!("signalmast-share{}", std::env::consts::EXE_SUFFIX));
        if !program.exists() {
            return eprintln!("skipped: build signalmast-share first");
        }
        let folder = tempfile::tempdir().unwrap();
        // The listener ends here, so that the server can have its port.
        let at = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .unwrap()
            .to_string();
        let share = |args: &[&str]| {
            let mut c = Command::new(&program);
            c.args(args)
                .env("SIGNALMAST_CATALOG", folder.path().join("list.json"))
                .env("SIGNALMAST_BIND", &at)
                .env_remove("SIGNALMAST_TOKEN");
            c
        };
        let key = |args: &[&str]| {
            let out = share(args).output().unwrap();
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        let first = key(&["people", "add", "Alex", "admin"]);
        let server = Server(share(&[]).spawn().unwrap(), format!("http://{at}"));
        while std::net::TcpStream::connect(&at).is_err() {
            std::thread::sleep(Duration::from_millis(20))
        }

        let own = folder.path().join("own.json").display().to_string();
        let mut h: Window = Harness::builder()
            .with_size([1150., 745.])
            .build_eframe(|cc| {
                let mut a = App {
                    home: true,
                    ..Default::default()
                };
                a.local.hints_seen = true;
                a.settings.source = own.clone();
                a.settings.vault = folder.path().join("v.vault").display().to_string();
                a.reload().unwrap();
                let row = |name: &str| Profile {
                    name: name.into(),
                    host: "example.invalid".into(),
                    ..Default::default()
                };
                assert!(a.save(vec![row("Lab/Web"), row("Lab/Db")]));
                a.display.apply(&cc.egui_ctx);
                a.sharing.open = true;
                a
            });
        h.run_steps(3);
        let source = format!("{}/sessions.json", server.1);
        h.state_mut().sharing.address = server.1.clone();

        *h.state_mut().sharing.key = "signalmast_wrong".into();
        h.run_steps(2);
        press(&mut h, "Connect");
        until(&mut h, "wrong key", |a| !a.sharing.problem.is_empty());
        assert_eq!(
            h.state().settings.source,
            own,
            "a wrong key changes nothing"
        );
        assert_eq!(h.state().profiles.len(), 2);

        *h.state_mut().sharing.key = first;
        h.run_steps(2);
        press(&mut h, "Connect");
        until(&mut h, "join", |a| a.sharing.loaded.me.is_some());
        assert_eq!(h.state().settings.source, source);
        assert!(h.state().profiles.is_empty());
        press(&mut h, "Copy my sessions");
        until(&mut h, "copy", |a| {
            idle(a) && a.sharing.loaded.history.len() == 2
        });
        assert_eq!(h.state().sharing.loaded.history[0].added, 2);

        press(&mut h, "People");
        h.state_mut().sharing.name = "Sam".into();
        h.state_mut().sharing.role = Role::Read;
        h.run_steps(2);
        press(&mut h, "Give access");
        until(&mut h, "new person", |a| {
            idle(a) && a.sharing.loaded.people.len() == 2
        });
        assert!(h.state().sharing.made.is_some());
        press(&mut h, "Done");

        // Only the first version has a button, and it is empty.
        press(&mut h, "History");
        press(&mut h, "Restore…");
        press(&mut h, "Restore");
        until(&mut h, "restore", |a| {
            idle(a) && a.profiles.is_empty() && a.sharing.loaded.history.len() == 3
        });

        // The key is replaced behind our back, right before a save.
        let second = key(&["people", "key", "Alex"]);
        let row = Profile {
            name: "New".into(),
            host: "example.invalid".into(),
            ..Default::default()
        };
        assert!(h.state_mut().save_session(&mut None, &row));
        until(&mut h, "failed save", |a| !a.sync.running());
        assert!(h.state().sync.dirty());
        press(&mut h, "Change key…");
        *h.state_mut().sharing.key = second;
        h.run_steps(2);
        press(&mut h, "Connect");
        until(&mut h, "save again", idle);
        let saved = std::fs::read_to_string(folder.path().join("list.json")).unwrap();
        assert!(saved.contains("\"New\""));

        press(&mut h, "Use my own list…");
        press(&mut h, "Use my own list");
        assert_eq!(h.state().settings.source, own);
        assert_eq!(h.state().profiles.len(), 2);
        assert!(Snapshot::read(&source).is_err(), "the key is gone");
    }
}
