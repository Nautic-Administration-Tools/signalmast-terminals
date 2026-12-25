//! Plugins: their window, turning them on, and running their commands. The crate `signalmast-plugins`
//! reads and starts them.
use super::*;
use crate::dialogs::{scroll, window};
use appearance::primary;
use signalmast_plugins::{
    self as plugins, Approvals, Broken, Command, Event, Login, Need, Opens, Plugin, Reply, Request,
    Run, Session, Type,
};
use std::sync::mpsc::{channel, Receiver};

/// Commands that run at the same time.
const MAX_RUNS: usize = 8;

#[derive(Default)]
pub struct Plugins {
    pub open: bool,
    pub list: Vec<Result<Plugin, Broken>>,
    pub approvals: Approvals,
    /// Folders whose files are not the approved ones any more.
    checking: Option<Receiver<Vec<Plugin>>>,
    /// The plugin that the user may turn on.
    pub review: Option<Review>,
    /// A command that waits for a login.
    pub login: Option<Wanted>,
    runs: Vec<Active>,
    shown: Vec<Shown>,
    last: u64,
}
pub struct Review {
    name: String,
    files: Files,
}
enum Files {
    Reading(Receiver<Result<(Plugin, String), String>>),
    /// The plugin as it is on disk now, and the digest of exactly those files.
    Ready(Plugin, String),
    Failed(String),
}
/// The open tab when a command was chosen.
pub struct Wanted {
    plugin: Plugin,
    command: Command,
    profile: Profile,
    terminal: Option<egui::Id>,
    selection: Option<String>,
    output: Option<String>,
}
struct Active {
    id: u64,
    plugin: Plugin,
    command: String,
    /// Where it began. A tab can connect again meanwhile.
    terminal: Option<egui::Id>,
    run: Run,
}
struct Shown {
    id: u64,
    title: String,
    text: String,
}

pub fn off(name: &str) -> String {
    format!("{name} is off. Turn it on in Tools, Plugins")
}
/// What a plugin learns about a session.
pub fn session(p: &Profile) -> Session {
    let kind = serde_json::to_value(p.kind).ok();
    let kind = kind.and_then(|k| k.as_str().map(str::to_owned));
    let own = p.kind == Kind::Plugin;
    Session {
        name: p.name.clone(),
        kind: if own {
            p.plugin.clone()
        } else {
            kind.unwrap_or_default()
        },
        host: if own {
            p.host.trim().into()
        } else {
            p.host.clone()
        },
        port: p.effective_port(),
        user: if own {
            p.user.trim().into()
        } else {
            p.user.clone()
        },
    }
}
/// A login for the server of this session. Another one is refused.
pub fn login(p: &Profile, mut c: vault::Credential) -> anyhow::Result<Login> {
    c.check_for(p)?;
    Ok(Login {
        username: std::mem::take(&mut c.username),
        password: std::mem::take(&mut c.password),
        private_key: std::mem::take(&mut c.private_key),
    })
}
pub fn folder() -> PathBuf {
    store::file("plugins")
}
impl Plugins {
    pub fn reload(&mut self) {
        self.list = plugins::scan(&folder());
        self.approvals = Approvals::read()
    }
    fn on(&self, p: &Plugin) -> bool {
        self.approvals.get(&p.folder).is_some()
    }
    /// Compare the files of all plugins that are on with their approvals.
    fn check(&mut self, ctx: &egui::Context) {
        let on = self.list.iter().flatten().filter(|p| self.on(p)).cloned();
        let on: Vec<_> = on.collect();
        let (approvals, ctx) = (self.approvals.clone(), ctx.clone());
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let changed = |p: &Plugin| {
                let digest = plugins::digest(&p.folder, &|| false).ok();
                digest.as_deref() != approvals.get(&p.folder)
            };
            let _ = tx.send(on.into_iter().filter(changed).collect());
            wake::main(&ctx)
        });
        self.checking = Some(rx)
    }
    /// A window lies over the workspace.
    pub fn floating(&self) -> bool {
        self.open || !self.shown.is_empty()
    }
    pub fn asking(&self) -> bool {
        self.review.is_some() || self.login.is_some()
    }
    /// The types of session of all plugins that are on.
    pub fn types(&self) -> Vec<Type> {
        let on = self.list.iter().flatten().filter(|p| self.on(p));
        on.flat_map(|p| p.types.iter().cloned()).collect()
    }
    /// What opens a session with this `key`. The error tells what the user can do.
    pub fn kind(&self, key: &str) -> anyhow::Result<(&Plugin, &Type)> {
        let mut all = self.list.iter().flatten();
        let id = key.split('/').next().unwrap_or_default();
        let Some(plugin) = all.find(|p| p.id == id) else {
            anyhow::bail!(
                "This session needs the plugin {id}. Put it in the plugins folder and turn it on \
                 in Tools, Plugins"
            )
        };
        anyhow::ensure!(self.on(plugin), off(&plugin.name));
        let kind = plugin.types.iter().find(|t| t.key == key);
        kind.map(|t| (plugin, t))
            .ok_or_else(|| anyhow::anyhow!("{} has no such type of session: {key}", plugin.name))
    }
    fn find(&self, id: &str) -> Option<&Plugin> {
        self.list.iter().flatten().find(|p| p.id == id)
    }
}
impl App {
    #[cfg(all(test, windows))]
    pub fn plugin_on(&self, id: &str) -> bool {
        self.plugins.find(id).is_some_and(|p| self.plugins.on(p))
    }
    /// The commands of all plugins that are on and can work on the open tab.
    pub fn plugin_commands(&self) -> Vec<(&Plugin, &Command)> {
        let on = self.plugins.list.iter().flatten();
        on.filter(|p| self.plugins.on(p))
            .flat_map(|p| p.commands.iter().map(move |c| (p, c)))
            .filter(|(_, c)| self.plugin_fits(c).is_ok())
            .collect()
    }
    /// The error tells what is missing.
    fn plugin_fits(&self, c: &Command) -> Result<(), &'static str> {
        let front = self.front();
        if !c.needs.is_empty() && front.is_none() {
            return Err("Open a session first");
        }
        if (c.needs(Need::Selection) || c.needs(Need::Output)) && !front.is_some_and(Tab::shell) {
            return Err("Works in a terminal only");
        }
        if c.needs(Need::Login) && front.is_none_or(|t| t.profile.login.is_empty()) {
            return Err("The open session has no saved login");
        }
        Ok(())
    }
    pub fn new_plugin_session(&mut self, key: &str) {
        if let Some(window) = self.asks_elsewhere() {
            return self.raise(window);
        }
        if self.modal() {
            return;
        }
        self.error.clear();
        let port = self.plugins.types().into_iter().find(|t| t.key == key);
        self.edit = Some((
            None,
            Profile {
                kind: Kind::Plugin,
                plugin: key.into(),
                port: port.and_then(|t| t.port).unwrap_or(0),
                ..Default::default()
            },
        ))
    }
    pub fn run_plugin(&mut self, id: &str, command: &str, ctx: &egui::Context) {
        if let Some(window) = self.asks_elsewhere() {
            return self.raise(window);
        }
        if self.modal() {
            // One question at a time.
            return;
        }
        self.error.clear();
        let Some(plugin) = self.plugins.find(id).cloned() else {
            return;
        };
        let Some(command) = plugin.commands.iter().find(|c| c.id == command).cloned() else {
            return;
        };
        if let Err(why) = self.plugin_fits(&command) {
            self.error = format!("{}: {why}", command.name);
            return;
        }
        let front = self.front();
        let (mut selection, mut output) = (None, None);
        if let Some(View::Shell(t)) = front.map(|t| &t.term) {
            selection = command.needs(Need::Selection).then(|| t.selected_text());
            output = command.needs(Need::Output).then(|| t.text());
        }
        if selection.as_ref().is_some_and(String::is_empty) {
            self.error = format!("{}: Select text in the terminal first", command.name);
            return;
        }
        let wanted = Wanted {
            profile: front.map(|t| t.profile.clone()).unwrap_or_default(),
            terminal: front.and_then(|t| match &t.term {
                View::Shell(t) => Some(t.identity()),
                _ => None,
            }),
            plugin,
            command,
            selection,
            output,
        };
        if wanted.command.needs(Need::Login) {
            self.item_password = Default::default();
            self.plugins.login = Some(wanted)
        } else {
            self.start_plugin(wanted, None, ctx)
        }
    }
    fn start_plugin(&mut self, w: Wanted, login: Option<Login>, ctx: &egui::Context) {
        if self.plugins.runs.len() >= MAX_RUNS {
            self.error = "Too many plugin commands are running. Stop one in Tools, Plugins".into();
            return;
        }
        // Another running Signalmast may have turned it off.
        self.plugins.approvals = Approvals::read();
        let approved = self.plugins.approvals.get(&w.plugin.folder);
        let Some(approved) = approved.map(str::to_owned) else {
            self.error = off(&w.plugin.name);
            return;
        };
        let session = w.command.needs(Need::Session);
        let session = session.then(|| self::session(&w.profile));
        let request = Request {
            protocol: plugins::PROTOCOL,
            command: w.command.id,
            session,
            selection: w.selection,
            output: w.output,
            login,
        };
        self.plugins.last += 1;
        let wake = ctx.clone();
        let run = plugins::start(w.plugin.clone(), approved, request, move || {
            wake::main(&wake)
        });
        self.plugins.runs.push(Active {
            id: self.plugins.last,
            plugin: w.plugin,
            command: w.command.name,
            terminal: w.terminal,
            run,
        })
    }
    /// Take what the running commands sent.
    fn plugin_events(&mut self) {
        let mut events = vec![];
        for r in &self.plugins.runs {
            events.extend(r.run.events.try_iter().map(|e| (r.id, e)))
        }
        for (id, event) in events {
            let Some(at) = self.plugins.runs.iter().position(|r| r.id == id) else {
                continue;
            };
            let r = &self.plugins.runs[at];
            let (name, terminal) = (r.plugin.name.clone(), r.terminal);
            match event {
                Event::Reply(Reply::Notice { text }) => {
                    self.toasts.push(format!("{name}: {text}"), false)
                }
                Event::Reply(Reply::Error { text }) => {
                    self.toasts.push(format!("{name}: {text}"), true)
                }
                Event::Reply(Reply::Show { title, text }) => {
                    let title = if title.is_empty() { &r.command } else { &title };
                    let title = format!("{name}: {title}");
                    self.plugins.last += 1;
                    self.plugins.shown.push(Shown {
                        id: self.plugins.last,
                        title,
                        text,
                    });
                    // An old result makes room for a new one.
                    if self.plugins.shown.len() > 5 {
                        self.plugins.shown.remove(0);
                    }
                }
                Event::Reply(Reply::Insert { text }) => self.plugin_types(&name, terminal, &text),
                Event::Changed => {
                    let plugin = self.plugins.runs.remove(at).plugin;
                    self.plugin_changed(&plugin)
                }
                Event::Ended(result) => {
                    if let Err(e) = result {
                        self.toasts.push(format!("{name}: {e}"), true)
                    }
                    self.plugins.runs.remove(at);
                }
            }
        }
    }
    fn plugin_changed(&mut self, plugin: &Plugin) {
        self.approve_plugin(plugin, None);
        self.plugins.reload();
        self.toasts.push(
            format!(
                "{} is off, because its files changed. Look at it in Tools, Plugins before you \
                 turn it on again.",
                plugin.name
            ),
            true,
        )
    }
    fn approve_plugin(&mut self, plugin: &Plugin, digest: Option<&str>) {
        match Approvals::set(&plugin.folder, digest) {
            Ok(all) => self.plugins.approvals = all,
            Err(e) => self.error = format!("Could not save which plugins are on: {e:#}"),
        }
    }
    /// Offer text to the terminal where the command began. The user decides there.
    fn plugin_types(&mut self, name: &str, terminal: Option<egui::Id>, text: &str) {
        let at = self
            .tabs
            .iter()
            .position(|t| matches!(&t.term, View::Shell(t) if terminal == Some(t.identity())));
        let offered = at.is_some_and(|i| match &mut self.tabs[i].term {
            View::Shell(t) => t.offer(text, name),
            _ => false,
        });
        match at.filter(|_| offered) {
            Some(i) => self.activate(i),
            None => self.toasts.push(
                format!("{name} has text for a terminal that is closed or busy"),
                true,
            ),
        }
    }
    fn review_plugin(&mut self, plugin: &Plugin, ctx: &egui::Context) {
        let (tx, rx) = channel();
        let (folder, ctx) = (plugin.folder.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(plugins::inspect(&folder).map_err(|e| format!("{e:#}")));
            wake::main(&ctx)
        });
        self.plugins.review = Some(Review {
            name: plugin.name.clone(),
            files: Files::Reading(rx),
        })
    }
    /// The questions of plugins. They cover the workspace like other dialogs.
    pub fn plugin_dialogs(&mut self, ctx: &egui::Context) {
        self.plugin_review(ctx);
        self.plugin_login(ctx)
    }
    fn plugin_review(&mut self, ctx: &egui::Context) {
        let Some(mut review) = self.plugins.review.take() else {
            return;
        };
        if let Files::Reading(rx) = &review.files {
            match rx.try_recv() {
                Ok(Ok((plugin, digest))) => review.files = Files::Ready(plugin, digest),
                Ok(Err(e)) => review.files = Files::Failed(e),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    review.files = Files::Failed("Could not read the files".into())
                }
                Err(_) => {}
            }
        }
        let (mut done, mut yes) = (dialogs::escape(ctx), false);
        window("Turn on this plugin?", 460.).show(ctx, |ui| {
            scroll(ui, 50., |ui| match &review.files {
                Files::Reading(_) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(format!("Reading the files of {}…", review.name))
                    });
                }
                Files::Failed(e) => {
                    ui.colored_label(ui.visuals().error_fg_color, e);
                }
                Files::Ready(p, _) => {
                    ui.label(appearance::bold(format!("{} {}", p.name, p.version)));
                    ui.weak(&p.id);
                    ui.add(
                        egui::Label::new(RichText::new(p.folder.display().to_string()).weak())
                            .wrap(),
                    );
                    ui.add_space(6.);
                    if !p.commands.is_empty() {
                        ui.label("It adds these commands:");
                    }
                    for c in &p.commands {
                        ui.label(format!("•  {}", c.name));
                    }
                    if !p.types.is_empty() {
                        ui.label("It adds these types of session:");
                    }
                    for t in &p.types {
                        ui.label(format!("•  {}", t.name));
                        if let Opens::Program(words) = &t.opens {
                            let line = RichText::new(words.join(" ")).monospace();
                            ui.horizontal_wrapped(|ui| {
                                ui.add_space(12.);
                                ui.label("starts");
                                ui.add(egui::Label::new(line).wrap())
                            });
                        }
                    }
                    let needs = p.needs();
                    if !needs.is_empty() {
                        ui.add_space(6.);
                        ui.label("When you use it, Signalmast can give it:");
                        for n in needs {
                            ui.label(format!("•  {}", n.label()));
                        }
                    }
                    ui.add_space(6.);
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        "A plugin is a program with your rights. It can read your files and use \
                         the network, and Signalmast cannot prevent that. Turn it on only if you trust \
                         its maker.",
                    );
                    ui.weak("Only for you, and only until a file of the plugin changes.");
                }
            });
            ui.add_space(8.);
            ui.horizontal(|ui| {
                let ready = matches!(review.files, Files::Ready(..));
                yes = ui
                    .add_enabled_ui(ready, |ui| primary(ui, "Turn on"))
                    .inner
                    .clicked();
                done |= ui.button("Cancel").clicked()
            })
        });
        if let (true, Files::Ready(plugin, digest)) = (yes, &review.files) {
            self.approve_plugin(plugin, Some(digest));
            self.plugins.reload()
        } else if !done {
            self.plugins.review = Some(review)
        }
    }
    fn plugin_login(&mut self, ctx: &egui::Context) {
        let Some(w) = self.plugins.login.take() else {
            return;
        };
        let (mut done, mut login) = (dialogs::escape(ctx), None);
        window("Give a login to a plugin?", 460.).show(ctx, |ui| {
            scroll(ui, 0., |ui| {
                ui.label(appearance::bold(format!(
                    "{}: {}",
                    w.plugin.name, w.command.name
                )));
                ui.label(format!("Login: {}", w.profile.login));
                ui.label(format!("Session: {}", title(&w.profile)));
                ui.label(format!(
                    "Server: {}, port {}",
                    w.profile.host,
                    w.profile.effective_port()
                ));
                if let Some(more) = destination(&w.profile) {
                    ui.label(more);
                }
                ui.add_space(4.);
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "The plugin gets the password or private key itself, and Signalmast cannot see what \
                     it does with it.",
                );
                ui.add_space(4.);
                if !self.vault.is_unlocked() {
                    self.vault.show(ui)
                } else {
                    if self.vault.protected(&w.profile.login) {
                        ui.label("Item password");
                        let mut field = egui::TextEdit::singleline(&mut *self.item_password)
                            .password(true)
                            .show(ui);
                        field.state.clear_undoer();
                    }
                    if primary(ui, "Give login this time").clicked() {
                        let found = self.vault.get(&w.profile.login, &self.item_password);
                        match found.and_then(|c| self::login(&w.profile, c)) {
                            Ok(c) => login = Some(c),
                            Err(e) => self.error = e.to_string(),
                        }
                    }
                }
                done |= ui.button("Cancel").clicked();
                self.problem(ui)
            })
        });
        if login.is_none() && !done {
            self.plugins.login = Some(w);
            return;
        }
        self.item_password = Default::default();
        self.vault.clear_form();
        self.error.clear();
        if login.is_some() {
            self.start_plugin(w, login, ctx)
        }
    }
    /// The list of plugins and the results of their commands. Call this in every frame.
    pub fn plugin_windows(&mut self, ctx: &egui::Context) {
        self.plugin_events();
        if let Some(changed) = self
            .plugins
            .checking
            .as_ref()
            .and_then(|rx| rx.try_recv().ok())
        {
            self.plugins.checking = None;
            for p in changed {
                self.plugin_changed(&p)
            }
        }
        self.plugins.shown.retain(|s| {
            let mut open = true;
            egui::Window::new(&s.title)
                .id(egui::Id::new(("plugin result", s.id)))
                .default_size([560., 340.])
                .max_height(dialogs::room(ctx))
                .max_width(dialogs::breadth(ctx))
                .collapsible(false)
                .open(&mut open)
                .show(ctx, |ui| {
                    if ui.button("Copy all").clicked() {
                        ctx.copy_text(s.text.clone())
                    }
                    ui.separator();
                    egui::ScrollArea::both()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut s.text.as_str())
                                    .code_editor()
                                    .frame(false)
                                    .desired_width(f32::INFINITY),
                            )
                        });
                });
            open
        });
        if self.plugins.open {
            self.plugin_list(ctx)
        }
    }
    fn plugin_list(&mut self, ctx: &egui::Context) {
        let mut open = true;
        let (mut review, mut off, mut run, mut new) = (None, None, None, None);
        let (mut reload, mut show) = (false, false);
        egui::Window::new("Plugins")
            .default_size([540., 380.])
            .max_height(dialogs::room(ctx))
            .max_width(dialogs::breadth(ctx))
            .collapsible(false)
            .open(&mut open)
            .show(ctx, |ui| {
                if self.modal() {
                    ui.disable()
                }
                ui.horizontal_wrapped(|ui| {
                    show = ui.button("Open plugins folder").clicked();
                    reload = ui.button("Reload").clicked()
                });
                ui.weak("A plugin is a folder in there. Commands of plugins that are on are also in the command palette.");
                for r in &self.plugins.runs {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(format!("{}: {}", r.plugin.name, r.command));
                        if ui.button("Stop").clicked() {
                            r.run.stop()
                        }
                    });
                }
                ui.separator();
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if self.plugins.list.is_empty() {
                            ui.label("No plugins yet.");
                        }
                        for entry in &self.plugins.list {
                            let p = match entry {
                                Ok(p) => p,
                                Err(b) => {
                                    let name = b.folder.file_name().unwrap_or_default();
                                    ui.label(appearance::bold(plugins::shown(&name.to_string_lossy())));
                                    ui.colored_label(ui.visuals().error_fg_color, &b.why);
                                    ui.separator();
                                    continue;
                                }
                            };
                            let on = self.plugins.on(p);
                            ui.horizontal(|ui| {
                                ui.label(appearance::bold(&p.name));
                                ui.weak(format!("{}  {}", p.version, if on { "On" } else { "Off" }));
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let text = if on { "Turn off" } else { "Turn on…" };
                                    let r = appearance::named(ui.button(text), &format!("{text} {}", p.name));
                                    if r.clicked() {
                                        if on {
                                            off = Some(p.clone())
                                        } else {
                                            review = Some(p.clone())
                                        }
                                    }
                                })
                            });
                            for c in &p.commands {
                                ui.horizontal(|ui| {
                                    ui.add_space(12.);
                                    let fits = self.plugin_fits(c);
                                    if on {
                                        let r = ui.add_enabled(fits.is_ok(), egui::Button::new("Run"));
                                        let r = appearance::named(r, &format!("Run {}", c.name));
                                        if r.on_disabled_hover_text(fits.err().unwrap_or_default()).clicked() {
                                            run = Some((p.id.clone(), c.id.clone()))
                                        }
                                    }
                                    ui.label(&c.name)
                                });
                            }
                            for t in &p.types {
                                ui.horizontal(|ui| {
                                    ui.add_space(12.);
                                    if on {
                                        let r = ui.button("New session");
                                        let r = appearance::named(r, &format!("New {} session", t.name));
                                        if r.clicked() {
                                            new = Some(t.key.clone())
                                        }
                                    }
                                    ui.label(&t.name)
                                });
                            }
                            ui.separator();
                        }
                    });
            });
        self.plugins.open &= open;
        if show {
            let place = folder();
            let opened = std::fs::create_dir_all(&place)
                .map_err(Into::into)
                .and_then(|_| {
                    shellopen::open(&Profile {
                        kind: Kind::File,
                        host: place.display().to_string(),
                        ..Default::default()
                    })
                });
            if let Err(e) = opened {
                self.error = format!("Could not open {}: {e:#}", place.display())
            }
        }
        if reload {
            self.plugins.reload();
            self.plugins.check(ctx)
        }
        if let Some(p) = off {
            self.plugins.runs.retain(|r| r.plugin.id != p.id);
            // Its open sessions end as well.
            for t in &mut self.tabs {
                let own = t.profile.kind == Kind::Plugin
                    && t.profile.plugin.split('/').next() == Some(&p.id);
                match (&t.plugin, &mut t.term) {
                    _ if !own => {}
                    (Some(stop), _) => stop.stop(),
                    (None, View::Shell(t)) => t.end(),
                    _ => {}
                }
            }
            self.approve_plugin(&p, None)
        }
        if let Some(key) = new {
            self.plugins.open = false;
            self.new_plugin_session(&key)
        }
        if let Some(p) = review {
            self.review_plugin(&p, ctx)
        }
        if let Some((id, command)) = run {
            self.run_plugin(&id, &command, ctx)
        }
    }
    /// Fictional plugins for screenshots.
    pub fn plugin_demo(&mut self, review: bool) {
        let command = |id: &str, name: &str, needs: &[Need]| Command {
            id: id.into(),
            name: name.into(),
            needs: needs.into(),
        };
        let plugin = |id: &str, name: &str, version: &str, commands| Plugin {
            id: id.into(),
            name: name.into(),
            version: version.into(),
            folder: PathBuf::from("C:/Signalmast/plugins").join(id),
            program: Some("run.exe".into()),
            commands,
            types: vec![],
        };
        let mut containers = plugin("org.example.containers", "Containers", "1.0", vec![]);
        containers.types = vec![Type {
            key: "org.example.containers/docker".into(),
            name: "Docker container".into(),
            opens: Opens::Program(
                ["docker", "exec", "-it", "{address}", "sh"]
                    .map(String::from)
                    .to_vec(),
            ),
            address: Some("Container".into()),
            port: None,
            user: false,
            login: false,
        }];
        let facts = plugin(
            "org.example.facts",
            "Server facts",
            "1.2",
            vec![
                command(
                    "names",
                    "Look up the names of this server",
                    &[Need::Session],
                ),
                command("errors", "Summarize errors in the output", &[Need::Output]),
            ],
        );
        let tickets = plugin(
            "org.example.tickets",
            "Ticket desk",
            "0.4",
            vec![
                command(
                    "new",
                    "New ticket from the selected text",
                    &[Need::Session, Need::Selection],
                ),
                command(
                    "rotate",
                    "Change the password of this login",
                    &[Need::Session, Need::Login],
                ),
            ],
        );
        self.plugins.approvals = Approvals::example(&[&facts.folder, &containers.folder]);
        if review {
            self.plugins.review = Some(Review {
                name: tickets.name.clone(),
                files: Files::Ready(tickets.clone(), String::new()),
            })
        } else {
            self.plugins.open = true
        }
        self.plugins.list = vec![Ok(containers), Ok(facts), Ok(tickets)]
    }
}

/// What else decides where a login goes.
fn destination(p: &Profile) -> Option<String> {
    match p.kind {
        Kind::AwsS3 if p.s3_endpoint.trim().is_empty() => Some("Service: AWS".into()),
        Kind::AwsS3 => Some(format!("Service: {}", p.s3_endpoint.trim())),
        Kind::Ftp if p.ftp_implicit => Some("Encryption: implicit TLS".into()),
        Kind::Ftp if p.ftp_tls => Some("Encryption: explicit TLS".into()),
        Kind::Ftp => Some("Encryption: none".into()),
        _ if !p.jump.trim().is_empty() => Some(format!("Jump host: {}", p.jump.trim())),
        _ => None,
    }
}
