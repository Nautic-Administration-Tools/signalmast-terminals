//! Questions and forms that pause the workspace.
use super::*;
use appearance::primary;

pub fn window(title: &str, width: f32) -> egui::Window<'_> {
    egui::Window::new(title)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .default_width(width)
        .collapsible(false)
        .resizable(false)
}
pub use signalmast_core::ui::{breadth, room};
/// Content that scrolls when the window is small. `rest` is the height of what stays in view.
pub fn scroll<R>(ui: &mut egui::Ui, rest: f32, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let most = room(ui.ctx()) - rest;
    egui::ScrollArea::vertical()
        .max_height(most.max(120.))
        .auto_shrink([false, true])
        .show(ui, add)
        .inner
}
pub fn escape(ctx: &egui::Context) -> bool {
    !menu_open(ctx) && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
}
/// A question with one action. Returns Some(true) for the action and Some(false) to cancel.
fn confirm(
    ctx: &egui::Context,
    title: &str,
    action: &str,
    body: impl FnOnce(&mut egui::Ui),
) -> Option<bool> {
    let mut answer = escape(ctx).then_some(false);
    window(title, 380.).show(ctx, |ui| {
        scroll(ui, 50., body);
        ui.add_space(8.);
        ui.horizontal(|ui| {
            if primary(ui, action).clicked() {
                answer = Some(true)
            }
            if ui.button("Cancel").clicked() {
                answer = Some(false)
            }
        });
    });
    answer
}
impl App {
    /// True while a dialog waits for an answer. Terminals get no input then.
    pub fn modal(&self) -> bool {
        self.manager
            || self.recovery
            || self.prompt
            || self.quitting
            || self.manage_macros
            || self.config.is_some()
            || self.pending.is_some()
            || self.approve.is_some()
            || self.plugins.asking()
            || self.agent.asking()
            || self.edit.is_some()
            || self.delete.is_some()
            || !self.closing.is_empty()
            || !self.open_many.is_empty()
            || self.import_path.is_some()
            || self.imported.shown()
            || self.rename.is_some()
            || self.palette.is_some()
            || self.review.is_some()
    }
    /// These dialogs show `error` themselves. Otherwise it becomes a toast.
    pub fn shows_errors(&self) -> bool {
        self.manager
            || self.prompt
            || self.config.is_some()
            || self.pending.is_some()
            || self.plugins.login.is_some()
            || self.edit.is_some()
            || self.import_path.is_some()
    }
    pub fn problem(&self, ui: &mut egui::Ui) {
        if !self.error.is_empty() {
            ui.add_space(4.);
            ui.add(
                egui::Label::new(RichText::new(&self.error).color(ui.visuals().error_fg_color))
                    .wrap(),
            );
        }
    }
    fn import_window(&mut self, ctx: &egui::Context) {
        let Some(mut path) = self.import_path.take() else {
            return;
        };
        let mut done = false;
        let mut open = !escape(ctx);
        window("Import from MobaXterm", 480.)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label("Choose MobaXterm.ini. The portable edition keeps it beside the program, the installed edition in Documents or AppData.");
                ui.add_space(4.);
                ui.horizontal(|ui| {
                    if ui.button("Browse…").clicked() {
                        self.pick(picker::Pick::Import, ctx)
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut path)
                            .hint_text("Path to MobaXterm.ini")
                            .desired_width(f32::INFINITY),
                    );
                });
                ui.weak("Adds bookmarks, except Rsh, XDMCP, File and S3. Existing ones stay as they are. Passwords and commands are left out. Afterwards you see what was not imported.");
                self.imported.choice(ui);
                ui.add_space(8.);
                ui.horizontal(|ui| {
                    let file = path.trim().trim_matches('"').to_owned();
                    let import = ui
                        .add_enabled_ui(!file.is_empty(), |ui| primary(ui, "Import"))
                        .inner;
                    if import.clicked() {
                        match self.merge(std::path::Path::new(&file)) {
                            Ok(()) => {
                                self.error.clear();
                                done = true
                            }
                            Err(e) => self.error = format!("Could not import {file}: {e}"),
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        done = true
                    }
                });
                self.problem(ui);
            });
        if open && !done {
            self.import_path = Some(path)
        }
    }
    fn edit_window(&mut self, ctx: &egui::Context) {
        let Some((mut index, mut p)) = self.edit.take() else {
            return;
        };
        let mut open = !escape(ctx);
        let mut done = false;
        let types = self.plugins.types();
        egui::Window::new("Session settings")
            .default_width((ctx.screen_rect().width() - 60.).clamp(460., 900.))
            .max_width(breadth(ctx))
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .resizable(false)
            .collapsible(false)
            .open(&mut open)
            .show(ctx, |ui| {
                let width = ui.available_width();
                egui::ScrollArea::both()
                    .max_height((ctx.screen_rect().height() - 162.).max(120.))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        // The types of session wrap. Wider rows scroll.
                        ui.set_max_width(width);
                        editor::fields(
                            ui,
                            &mut p,
                            &self.vault,
                            &mut self.manager,
                            &mut self.prompt,
                            &types,
                        );
                    });
                ui.separator();
                ui.horizontal(|ui| {
                    if primary(ui, "Connect").clicked() {
                        self.launch(p.clone());
                        done = self.error.is_empty()
                    }
                    if ui.button("Save session").clicked() {
                        match protocol::validate(&p) {
                            Ok(()) => done = self.save_session(&mut index, &p),
                            Err(e) => self.error = e.to_string(),
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        done = true
                    }
                });
                self.problem(ui);
            });
        if open && !done {
            self.edit = Some((index, p))
        } else {
            self.error.clear()
        }
    }
    fn rename_window(&mut self, ctx: &egui::Context) {
        let Some((id, mut name)) = self.rename.take() else {
            return;
        };
        let mut save = false;
        let mut open = !escape(ctx);
        let mut cancel = false;
        window("Rename tab", 320.).open(&mut open).show(ctx, |ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut name).desired_width(f32::INFINITY));
            save = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if !r.has_focus() && !save {
                r.request_focus()
            }
            ui.weak("Only this tab changes. Leave it empty for the usual name.");
            ui.add_space(6.);
            ui.horizontal(|ui| {
                save |= primary(ui, "Rename").clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if save {
            if let Some(i) = self.index_of(id) {
                let name: String = name.trim().chars().take(80).collect();
                self.tabs[i].name = (!name.is_empty()).then_some(name)
            }
        } else if open && !cancel {
            self.rename = Some((id, name))
        }
    }
    pub fn dialogs(&mut self, ctx: &egui::Context) {
        self.preferences(ctx);
        if self.manager {
            return;
        }
        if self.prompt {
            self.password_dialog(ctx);
            return;
        }
        self.import_window(ctx);
        self.imported_window(ctx);
        self.edit_window(ctx);
        self.rename_window(ctx);
        self.macro_dialogs(ctx);
        self.plugin_dialogs(ctx);
        self.agent_question(ctx);
        if let Some((p, grants)) = &self.approve {
            let answer = confirm(ctx, "Allow this session?", "Allow and connect", |ui| {
                ui.label(appearance::bold(title(p)));
                ui.label(&p.host);
                ui.add_space(4.);
                ui.label("The shared catalog asks for this, and the server gets it:");
                for label in &grants.labels {
                    ui.label(format!("•  {label}"));
                }
                ui.add_space(4.);
                ui.weak("Signalmast asks again when the session changes.");
            });
            if let Some(yes) = answer {
                let Some((p, grants)) = self.approve.take() else {
                    return;
                };
                if yes {
                    self.allow(grants.fingerprint);
                    self.log_in(p)
                } else {
                    self.place = Default::default()
                }
            }
            return;
        }
        if let Some(i) = self.delete {
            let name = self.profiles.get(i).map(title);
            let answer = confirm(ctx, "Remove saved session?", "Remove", |ui| {
                ui.label(name.clone().unwrap_or_default());
                ui.weak("Open tabs keep running.");
            });
            if let Some(yes) = answer {
                self.delete = None;
                if yes && name.is_some() {
                    let mut items = self.profiles.clone();
                    items.remove(i);
                    self.save(items);
                }
            }
        }
        if !self.closing.is_empty() {
            let ids = self.closing.clone();
            let running: Vec<_> = self
                .tabs
                .iter_mut()
                .filter(|t| ids.contains(&t.id))
                .filter_map(|t| (!t.term.exited()).then(|| t.label()))
                .collect();
            let transfers = self.tabs.iter().any(|t| t.goes_with(&ids) && t.transfers());
            let (heading, action) = match running.len() {
                0 if transfers => ("Stop file transfers?", "Stop and close"),
                0 => ("Close without uploading?", "Close anyway"),
                1 => ("End running session?", "End session"),
                _ => ("End running sessions?", "End session"),
            };
            let mut back = false;
            let answer = confirm(ctx, heading, action, |ui| {
                for name in running.iter().take(8) {
                    ui.label(name);
                }
                if running.len() > 8 {
                    ui.weak(format!("and {} more", running.len() - 8));
                }
                self.unsaved_note(ui, |t| t.goes_with(&ids));
                if self.here.is_some_and(|id| ids == [id]) {
                    ui.add_space(4.);
                    back = ui.button("Keep it in the main window").clicked()
                }
            });
            if back {
                self.closing.clear();
                self.attach(ids[0]);
                return;
            }
            if let Some(yes) = answer {
                self.closing.clear();
                if yes {
                    self.close_now(&ids)
                }
            }
        }
        if !self.open_many.is_empty() {
            let n = self.open_many.len();
            let answer = confirm(ctx, "Open all sessions?", "Open all", |ui| {
                ui.label(format!("This starts {n} connections."));
            });
            if let Some(yes) = answer {
                let rows = std::mem::take(&mut self.open_many);
                if yes {
                    self.queue.extend(rows)
                }
            }
        }
        if self.quitting {
            let n = self.running();
            let answer = confirm(
                ctx,
                "Close Signalmast Terminals?",
                "End sessions and close",
                |ui| {
                    match n {
                        0 => {}
                        1 => {
                            ui.label("One session is still running.");
                        }
                        _ => {
                            ui.label(format!("{n} sessions are still running."));
                        }
                    }
                    if !self.apart().is_empty() {
                        ui.label("Tabs in their own window close too.");
                    }
                    self.unsaved_note(ui, |_| true);
                    if self.sync.running() {
                        ui.label("Your changes to the sessions are still being saved.");
                    } else if self.sync.dirty() {
                        ui.colored_label(
                            ui.visuals().warn_fg_color,
                            "Your last changes to the sessions are not saved.",
                        );
                    }
                },
            );
            // Nothing else was in the way.
            let saved = self.save_first;
            self.save_first = self.only_saving(n);
            let done = saved && n == 0 && !self.sync.dirty();
            if let Some(yes) = answer.or(done.then_some(true)) {
                self.save_first = false;
                self.quitting = false;
                if yes {
                    self.quit = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close)
                }
            }
        }
    }
    /// The window only stays open for a save that still runs.
    fn only_saving(&self, sessions: usize) -> bool {
        sessions == 0
            && self.sync.running()
            && self
                .tabs
                .iter()
                .all(|t| t.unsaved().is_empty() && !t.transfers())
    }
    /// Name remote files whose local edits were not uploaded yet, and connections that copy files.
    fn unsaved_note(&self, ui: &mut egui::Ui, pick: impl Fn(&Tab) -> bool) {
        for t in self.tabs.iter().filter(|t| pick(t)) {
            if t.transfers() {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    format!("{} is still copying files.", t.label()),
                );
            }
            for name in t.unsaved() {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    format!("{name} has changes that are not uploaded."),
                );
            }
        }
    }
    /// Closing the window with running sessions asks first.
    pub fn guard_close(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested())
            && !self.quit
            && self.capture.is_none()
            && (self.running() > 0
                || self.sync.dirty()
                || self
                    .tabs
                    .iter()
                    .any(|t| t.transfers() || !t.unsaved().is_empty()))
        {
            self.save_first = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            // One question for all windows, also when another window was asking something.
            self.asker = None;
            self.quitting = true;
            self.raise(None)
        }
    }
    pub fn pending_window(&mut self, ctx: &egui::Context) {
        let Some(p) = self.pending.take() else { return };
        let mut done = escape(ctx);
        let mut all = false;
        let mut connected = false;
        window("Use saved login", 460.).show(ctx, |ui| {
            scroll(ui, 0., |ui| {
                ui.label(appearance::bold(format!(
                    "{}  to  {}   ({})",
                    p.login,
                    p.host,
                    p.kind.label()
                )));
                ui.label(format!(
                    "Port {}     Jump host: {}",
                    p.effective_port(),
                    if p.jump.is_empty() { "none" } else { &p.jump }
                ));
                if p.kind == Kind::Plugin {
                    ui.label(format!("Plugin: {}", p.plugin));
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        "The plugin gets the password or private key itself, and Signalmast cannot \
                         see what it does with it.",
                    );
                    ui.add_space(4.);
                }
                if !self.vault.is_unlocked() {
                    self.vault.show(ui)
                } else {
                    if p.kind == Kind::Sftp
                        && !self
                            .vault
                            .choices(&p)
                            .iter()
                            .any(|(name, _)| name == &p.login)
                    {
                        ui.label("The SSH credential is unavailable for this SFTP connection.");
                        ui.horizontal(|ui| {
                            if primary(ui, "Choose SFTP credentials").clicked() {
                                let mut profile = p.clone();
                                profile.login.clear();
                                self.edit = Some((None, profile));
                                done = true;
                            }
                            if ui.button("Cancel").clicked() {
                                done = true
                            }
                        });
                        return;
                    }
                    if self.vault.protected(&p.login) {
                        ui.label("Item password");
                        let mut field = egui::TextEdit::singleline(&mut *self.item_password)
                            .password(true)
                            .show(ui);
                        field.state.clear_undoer();
                    }
                    if primary(ui, "Connect with this login").clicked() {
                        match self.vault.get(&p.login, &self.item_password) {
                            Ok(c) => {
                                self.connect(p.clone(), Some(c));
                                connected = true;
                                done = true
                            }
                            Err(e) => self.error = e.to_string(),
                        }
                    }
                }
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        done = true
                    }
                    if !self.queue.is_empty()
                        && ui
                            .button(format!("Cancel this and {} more", self.queue.len()))
                            .clicked()
                    {
                        done = true;
                        all = true
                    }
                });
                self.problem(ui);
            })
        });
        if all {
            self.queue.clear()
        }
        if !done {
            self.pending = Some(p)
        } else {
            if !connected {
                self.place = Place::default()
            }
            self.item_password = Default::default();
            self.vault.clear_form()
        }
    }
}
