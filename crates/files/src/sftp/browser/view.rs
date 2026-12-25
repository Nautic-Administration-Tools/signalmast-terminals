//! Layout of the browser: status, questions, navigation, transfers and edits.
use super::{
    edit, names, plural,
    table::{filter_id, ROW},
    Action, Browser, Dialog, Nav, Ordering, Phase, State,
};
use crate::sftp::transfer::Choice;
use eframe::egui::{
    self, vec2, Button, Key, Label, Rect, RichText, TextEdit, Ui, WidgetInfo, WidgetType,
};
use std::time::Duration;

pub fn accent(ui: &Ui) -> egui::Color32 {
    ui.visuals().hyperlink_color
}
#[cfg(test)]
pub const GLYPHS: &str = "⬅➡⬆🏠↻✏×⏶⏷↗…";

/// Height of a progress bar.
const BAR: f32 = 14.;

fn icon(ui: &mut Ui, enabled: bool, glyph: &str, name: &str, keys: &str) -> bool {
    let tip = if keys.is_empty() {
        name.to_owned()
    } else {
        format!("{name} ({keys})")
    };
    let response = ui
        .add_enabled(enabled, Button::new(glyph).min_size(vec2(24., 22.)))
        .on_hover_text(tip);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, name));
    response.clicked()
}
fn small(ui: &mut Ui, text: impl Into<String>) -> egui::Response {
    let text = text.into();
    ui.add(Label::new(RichText::new(&text).small()).truncate())
        .on_hover_text(text)
}

impl Browser {
    pub fn show(&mut self, ui: &mut Ui) {
        self.poll(ui.ctx());
        if self.running() || self.deleting.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(200));
        }
        let area = ui.max_rect().intersect(ui.clip_rect());
        egui::Frame::new()
            .fill(ui.visuals().panel_fill)
            .inner_margin(8)
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                ui.spacing_mut().item_spacing = vec2(5., 4.);
                ui.spacing_mut().button_padding = vec2(7., 4.);
                ui.spacing_mut().interact_size.y = 22.;
                self.headline(ui);
                if !self.questions.is_empty() {
                    self.question(ui);
                    return;
                }
                match &self.phase {
                    Phase::Lost(reason) => {
                        let reason = reason.clone();
                        self.lost(ui, &reason);
                        self.bottom(ui);
                        return;
                    }
                    Phase::Connecting => {
                        if !self.log.is_empty() {
                            small(ui, &self.log);
                        }
                        if ui.button("Cancel").clicked() {
                            self.abandon()
                        }
                        return;
                    }
                    Phase::Ready => {}
                }
                if self.preview.is_some() {
                    self.text(ui);
                    return;
                }
                let action = self.browse(ui);
                self.drops(ui, area);
                if let Some(action) = action {
                    self.act(action, ui.ctx())
                }
                if ui.is_enabled() {
                    self.dialogs(ui.ctx())
                }
            });
    }

    fn headline(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new(&self.title).strong().color(accent(ui)));
            if self.busy > 0 || self.phase == Phase::Connecting {
                ui.spinner();
            }
            if let Some(p) = &self.deleting {
                let done = p.done.load(Ordering::Relaxed);
                if ui.button("Stop").clicked() {
                    p.cancel.store(true, Ordering::Relaxed)
                }
                ui.label(format!("Deleted {}", plural(done, "item")));
            } else {
                let text = self.summary();
                ui.add(Label::new(&text).truncate()).on_hover_text(&text);
            }
        });
        if !self.error.is_empty() {
            ui.horizontal(|ui| {
                let close = icon(ui, true, "×", "Dismiss error", "");
                ui.add(
                    Label::new(RichText::new(&self.error).color(ui.visuals().error_fg_color))
                        .wrap(),
                );
                if close {
                    self.error.clear();
                    self.offer = None
                }
            });
            if self.offer.is_some() && ui.button("Download it instead").clicked() {
                self.wanted = self.offer.take().into_iter().collect();
                self.error.clear();
                self.pick(super::Pick::Target)
            }
        }
    }
    fn summary(&self) -> String {
        if self.phase != Phase::Ready || self.current.is_empty() {
            return self.status.clone();
        }
        if let Some((_, path, nav)) = &self.listing {
            if *nav != Nav::Stay {
                let wait = if self.running() && !self.parallel {
                    // One connection finishes the current file first.
                    " after the current file"
                } else {
                    ""
                };
                return format!("Opening {}{wait}", names::shown(path));
            }
        }
        let (chosen, size) = self.chosen_size();
        if !chosen.is_empty() {
            return format!("{} selected, {}", chosen.len(), names::size(*size));
        }
        let mut text = if self.view.len() == self.rows.len() {
            plural(self.rows.len() as u64, "item")
        } else {
            format!("{} of {} items", self.view.len(), self.rows.len())
        };
        if !self.status.is_empty() {
            text = format!("{}  ·  {text}", self.status)
        }
        text
    }
    fn lost(&mut self, ui: &mut Ui, reason: &str) {
        ui.add_space(4.);
        ui.strong("Not connected");
        ui.add(Label::new(reason).wrap());
        if self.factory.is_some() && ui.button("Reconnect").clicked() {
            self.reconnect()
        }
        if self.login.needs_vault() {
            ui.weak("This needs your saved login from the vault again.");
        }
        ui.add_space(4.);
    }
    fn question(&mut self, ui: &mut Ui) {
        let Some(q) = self.questions.front() else {
            return;
        };
        let trust = crate::askpass::yes_no(&q.prompt);
        let secret = q.secret;
        ui.separator();
        ui.strong(if trust {
            "Do you trust this server?"
        } else {
            "The server asks"
        });
        let prompt: String = q
            .prompt
            .lines()
            .filter(|l| !(trust && crate::askpass::yes_no(l)))
            .map(|l| names::shown(l) + "\n")
            .collect();
        egui::ScrollArea::vertical()
            .id_salt("remote-question")
            .max_height((ui.available_height() - 110.).max(60.))
            .show(ui, |ui| {
                ui.add(Label::new(prompt.trim()).wrap());
            });
        let mut reply = None;
        let mut cancel = false;
        if trust {
            if let Some(print) = q
                .prompt
                .split_whitespace()
                .find(|w| w.starts_with("SHA256:"))
            {
                ui.add(
                    Label::new(
                        RichText::new(names::shown(print.trim_end_matches('.')))
                            .monospace()
                            .strong(),
                    )
                    .wrap(),
                );
            }
            ui.weak("Trust it only if this fingerprint matches the one from the administrator.");
            ui.horizontal(|ui| {
                if ui.button("Trust").clicked() {
                    reply = Some("yes".to_owned().into())
                }
                cancel = ui.button("Cancel").clicked();
            });
        } else {
            let mut field = TextEdit::singleline(&mut *self.answer)
                .password(secret)
                .desired_width(f32::INFINITY)
                .hint_text("Answer")
                .show(ui);
            // The undo history would keep copies of the password.
            field.state.clear_undoer();
            field.state.store(ui.ctx(), field.response.id);
            // Do not take the keyboard from a terminal next to this panel.
            if ui.memory(|m| m.focused().is_none()) && !field.response.lost_focus() {
                field.response.request_focus()
            }
            let enter = field.response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            ui.horizontal(|ui| {
                if ui.button("Continue").clicked() || enter {
                    reply = Some(std::mem::take(&mut self.answer))
                }
                cancel = ui.button("Cancel").clicked();
            });
        }
        if cancel {
            self.abandon()
        } else if let Some(reply) = reply {
            if let Some(q) = self.questions.pop_front() {
                if let Err(e) = q.answer(reply) {
                    self.error = e.to_string()
                }
            }
        }
    }
    fn text(&mut self, ui: &mut Ui) {
        let Some((path, text)) = &self.preview else {
            return;
        };
        let close = ui
            .horizontal(|ui| {
                let close = ui.button("Back to files").clicked();
                ui.weak("Read-only");
                close
            })
            .inner;
        small(ui, names::shown(path));
        egui::ScrollArea::both()
            .id_salt("text-preview")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add(
                    Label::new(RichText::new(text).monospace())
                        .extend()
                        .selectable(true),
                );
            });
        if close {
            self.preview = None;
            self.refocus = true;
        }
    }

    fn browse(&mut self, ui: &mut Ui) -> Option<Action> {
        let mut action = None;
        let wide = ui.available_width() >= 560.;
        ui.horizontal(|ui| {
            if icon(ui, !self.back.is_empty(), "⬅", "Back", "Alt+Left") {
                self.go_back()
            }
            if icon(ui, !self.forward.is_empty(), "➡", "Forward", "Alt+Right") {
                self.go_forward()
            }
            if icon(ui, self.current != "/", "⬆", "Up", "Backspace") {
                self.go_up()
            }
            if icon(ui, !self.home.is_empty(), "🏠", "Home", "") {
                self.open(self.home.clone(), Nav::Go)
            }
            if icon(ui, true, "↻", "Refresh", "F5") {
                self.refresh()
            }
            if wide {
                self.path(ui)
            }
        });
        if !wide {
            ui.horizontal(|ui| self.path(ui));
        }
        ui.horizontal_wrapped(|ui| {
            let chosen = self.chosen().len();
            ui.menu_button("Upload", |ui| {
                for (label, a) in [
                    ("Files…", Action::UploadFiles),
                    ("Folder…", Action::UploadFolder),
                ] {
                    if ui.button(label).clicked() {
                        action = Some(a);
                        ui.close_menu()
                    }
                }
            });
            let mut button = |ui: &mut Ui, on: bool, label: &str, tip: &str, a: Action| {
                if ui
                    .add_enabled(on, Button::new(label))
                    .on_hover_text(tip)
                    .on_disabled_hover_text(if a == Action::Rename && chosen == 1 {
                        "Folders cannot be renamed here"
                    } else {
                        "Select an item first"
                    })
                    .clicked()
                {
                    action = Some(a)
                }
            };
            button(
                ui,
                chosen > 0,
                "Download",
                "Save the selected items in a local folder",
                Action::Download,
            );
            let f = self.features;
            if f.mkdir {
                button(
                    ui,
                    true,
                    "New folder",
                    "Create a folder here",
                    Action::NewFolder,
                );
            }
            if wide {
                if f.rename {
                    let one = chosen == 1 && self.renamable(self.chosen()[0]);
                    button(ui, one, "Rename", "Rename (F2)", Action::Rename);
                }
                if f.remove {
                    button(ui, chosen > 0, "Delete", "Delete (Del)", Action::Delete);
                }
                if f.chmod {
                    button(
                        ui,
                        chosen > 0,
                        "Permissions",
                        "Change permissions",
                        Action::Permissions,
                    );
                }
            }
            ui.menu_button("More", |ui| {
                let hidden = ui.checkbox(&mut self.hidden, "Show hidden files");
                ui.separator();
                if hidden.changed() {
                    self.arrange()
                }
                if let Some(a) = self.menu(ui) {
                    action = Some(a)
                }
            });
        });
        ui.horizontal(|ui| {
            let filled = !self.filter.is_empty();
            let width = ui.available_width() - if filled { 32. } else { 0. };
            let field = ui.add(
                TextEdit::singleline(&mut self.filter)
                    .id(filter_id())
                    .desired_width(width - 8.)
                    .hint_text("Filter by name"),
            );
            let clear = filled && icon(ui, true, "×", "Clear filter", "");
            if clear {
                self.filter.clear()
            }
            if clear || field.changed() {
                self.arrange();
                self.scroll = Some(0);
            }
            // Enter moves on to the first match.
            if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                self.select(0, egui::Modifiers::NONE);
                self.refocus = true;
            }
        });
        // The transfer list keeps its natural height, up to a share of the panel.
        let below = self.bottom_height(ui.available_height());
        let height = (ui.available_height() - below).max(ROW * 3.);
        let top = ui.cursor().min;
        let table = ui.scope(|ui| self.files(ui, height - 4.)).inner;
        let used = ui.cursor().min.y - top.y;
        ui.add_space((height - used).max(0.));
        self.bottom(ui);
        action.or(table)
    }
    fn path(&mut self, ui: &mut Ui) {
        if let Some(text) = &mut self.typed {
            let field = ui.add(
                TextEdit::singleline(text)
                    .desired_width((ui.available_width() - 48.).max(60.))
                    .hint_text("Folder path"),
            );
            if std::mem::take(&mut self.type_focus) {
                field.request_focus()
            }
            let go = ui.button("Go").clicked()
                || field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            let escape = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Escape));
            if go {
                let path = self.resolve(text_of(&self.typed));
                self.typed = None;
                if !path.is_empty() {
                    self.open(path, Nav::Go)
                }
                self.refocus = true;
            } else if escape {
                self.typed = None
            }
            return;
        }
        // Show the end of the path. A menu holds the folders that do not fit.
        let mut parts = vec![("/".to_owned(), "/".to_owned())];
        let mut path = String::new();
        for name in self.current.split('/').filter(|s| !s.is_empty()) {
            path = format!("{path}/{name}");
            parts.push((names::shown(name), path.clone()));
        }
        let font = egui::TextStyle::Button.resolve(ui.style());
        let mut room = ui.available_width() - 34. - 34.;
        let mut first = parts.len();
        while first > 0 {
            let text = parts[first - 1].0.clone();
            let width = ui.fonts(|f| {
                f.layout_no_wrap(text, font.clone(), egui::Color32::WHITE)
                    .size()
                    .x
            }) + 14.;
            if width > room && first < parts.len() {
                break;
            }
            room -= width;
            first -= 1;
        }
        let mut go = None;
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.x = 2.;
            ui.spacing_mut().button_padding.x = 4.;
            if first > 0 {
                ui.menu_button("…", |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(300.)
                        .show(ui, |ui| {
                            for (name, path) in &parts[..first] {
                                if ui.button(name).clicked() {
                                    go = Some(path.clone());
                                    ui.close_menu()
                                }
                            }
                        });
                })
                .response
                .on_hover_text("Parent folders");
            }
            for (name, path) in &parts[first..] {
                let width = (ui.available_width() - 32.).max(20.);
                let button = Button::new(name).frame(false).truncate();
                let response = ui
                    .scope(|ui| {
                        ui.set_max_width(width);
                        ui.add(button)
                    })
                    .inner
                    .on_hover_text(names::shown(path));
                response.widget_info(|| {
                    WidgetInfo::labeled(WidgetType::Link, true, format!("Go to {name}"))
                });
                if response.clicked() {
                    go = Some(path.clone())
                }
                if path != "/" && *path != self.current {
                    ui.weak("/");
                }
            }
            if icon(ui, true, "✏", "Edit path", "") {
                self.typed = Some(self.current.clone());
                self.type_focus = true;
            }
        });
        if let Some(path) = go {
            self.crumb(path)
        }
    }

    fn bottom_height(&self, available: f32) -> f32 {
        let mut height = 0.;
        if self.clash.is_some() {
            height += 160.
        }
        height += self.edits.len().min(3) as f32 * 28.;
        if !self.items.is_empty() {
            height += 34. + self.items.len().min(4) as f32 * 40.
        }
        height.min(available * 0.6)
    }
    fn bottom(&mut self, ui: &mut Ui) {
        if self.clash.is_none() && self.edits.is_empty() && self.items.is_empty() {
            return;
        }
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt("remote-transfers")
            .auto_shrink([false, true])
            .max_height(ui.available_height().max(40.))
            .show(ui, |ui| {
                self.conflict(ui);
                self.editing(ui);
                self.transfers(ui);
            });
    }
    fn conflict(&mut self, ui: &mut Ui) {
        let Some(clash) = &self.clash else { return };
        let mut choice = None;
        let unseen = clash.unseen;
        ui.add(
            Label::new(
                RichText::new(if unseen {
                    format!("{} may already exist", clash.name)
                } else {
                    format!("{} already exists", clash.name)
                })
                .strong(),
            )
            .wrap(),
        );
        let about = |(size, time): (Option<u64>, Option<i64>)| {
            let size = size.map(names::size).unwrap_or("unknown size".into());
            let time = time.map(names::time).unwrap_or("unknown date".into());
            format!("{size}, {time}")
        };
        if unseen {
            ui.add(
                Label::new(
                    "Signalmast cannot see whether this file exists, because the server does not \
                     show it. Uploading replaces the file if it is there.",
                )
                .wrap(),
            );
        } else if clash.folder {
            small(ui, "The existing item is a folder");
        } else {
            small(ui, format!("Existing: {}", about(clash.old)));
        }
        small(ui, format!("New: {}", about(clash.new)));
        ui.horizontal(|ui| {
            for (label, c, on) in [
                (
                    if unseen { "Upload anyway" } else { "Overwrite" },
                    Choice::Overwrite,
                    !clash.folder,
                ),
                ("Skip", Choice::Skip, true),
                ("Keep both", Choice::Rename, !unseen),
            ] {
                if ui.add_enabled(on, Button::new(label)).clicked() {
                    choice = Some(c)
                }
            }
        });
        ui.checkbox(
            &mut self.clash_all,
            if unseen {
                "Do this for all files that Signalmast cannot see"
            } else {
                "Do this for all conflicts"
            },
        );
        if let Some(choice) = choice {
            if let Some(clash) = self.clash.take() {
                let _ = clash.reply.send((choice, self.clash_all));
            }
        }
    }
    fn editing(&mut self, ui: &mut Ui) {
        let mut close = None;
        let mut save = None;
        for (at, e) in self.edits.iter().enumerate() {
            let name = names::shown(names::base(&e.remote));
            ui.horizontal(|ui| {
                let watching = !matches!(e.state, edit::State::Opening | edit::State::Uploading);
                if watching && icon(ui, true, "×", &format!("Stop editing {name}"), "") {
                    close = Some(at)
                }
                match &e.state {
                    edit::State::Opening => {
                        ui.spinner();
                        if icon(ui, true, "×", &format!("Cancel opening {name}"), "") {
                            e.progress.cancel.store(true, Ordering::Relaxed)
                        }
                        let done = names::size(e.progress.done.load(Ordering::Relaxed));
                        small(ui, format!("Opening {name}… {done}"));
                        ui.ctx().request_repaint_after(Duration::from_millis(300));
                    }
                    edit::State::Uploading => {
                        ui.spinner();
                        small(ui, format!("Uploading {name}…"));
                    }
                    edit::State::Watching => {
                        small(ui, format!("Editing {name}. Each save uploads it"));
                    }
                    edit::State::Failed(reason) => {
                        if ui.button("Retry").clicked() {
                            save = Some((at, true, false))
                        }
                        ui.add(
                            Label::new(
                                RichText::new(format!("{name} is not uploaded. {reason}"))
                                    .small()
                                    .color(ui.visuals().error_fg_color),
                            )
                            .truncate(),
                        )
                        .on_hover_text(format!("{reason}\nLocal copy: {}", e.local.display()));
                    }
                    edit::State::Clash { gone } => {
                        ui.vertical(|ui| {
                            let what = if *gone { "was deleted" } else { "changed" };
                            ui.add(
                                Label::new(format!(
                                    "{name} {what} on the server after you opened it"
                                ))
                                .wrap(),
                            );
                            ui.horizontal(|ui| {
                                if ui.button("Overwrite").clicked() {
                                    save = Some((at, false, false))
                                }
                                if ui.button("Save as copy").clicked() {
                                    save = Some((at, true, true))
                                }
                                if ui.button("Not now").clicked() {
                                    save = Some((at, true, false))
                                }
                            });
                        });
                    }
                }
            });
        }
        if let Some((at, check, copy)) = save {
            if check && !copy && matches!(self.edits[at].state, edit::State::Clash { .. }) {
                self.edits[at].state = edit::State::Failed("You kept the server version".into())
            } else {
                self.save(at, check, copy)
            }
        }
        if let Some(at) = close {
            self.close_edit(at)
        }
    }
    fn transfers(&mut self, ui: &mut Ui) {
        if self.items.is_empty() {
            return;
        }
        let open = self
            .items
            .iter()
            .filter(|i| matches!(i.state, State::Waiting | State::Running));
        let (mut done, mut total, mut speed, mut left) = (0u64, 0u64, 0., 0);
        for i in open {
            done = done.saturating_add(i.task.done());
            total = total.saturating_add(i.task.total.load(Ordering::Relaxed));
            if i.state == State::Running {
                speed += i.speed
            }
            left += 1;
        }
        ui.horizontal(|ui| {
            let text = if left == 0 {
                "Transfers finished".into()
            } else {
                let mut text = format!(
                    "{} · {} of {}",
                    plural(left, "transfer"),
                    names::size(done),
                    names::size(total)
                );
                if speed > 0. {
                    text += &format!(" · {}/s", names::size(speed as u64));
                    let secs = (total.saturating_sub(done) as f64 / speed) as u64;
                    if secs > 0 && secs < 360_000 {
                        text += &format!(" · {}:{:02} left", secs / 60, secs % 60)
                    }
                }
                text
            };
            let label = if left == 0 { "Clear" } else { "Cancel all" };
            if ui.button(label).clicked() {
                if left == 0 {
                    self.items.clear()
                } else {
                    for at in 0..self.items.len() {
                        if matches!(self.items[at].state, State::Waiting | State::Running) {
                            self.cancel(at)
                        }
                    }
                }
            }
            small(ui, text);
        });
        let (mut cancel, mut retry, mut remove) = (None, None, None);
        // Thousands of files can wait here. All rows have the same height, so only those in view
        // need a layout.
        let line = ui.text_style_height(&egui::TextStyle::Small);
        let height = (line + 1. + line.max(BAR)).max(22.);
        let step = height + ui.spacing().item_spacing.y;
        let count = self.items.len();
        let size = vec2(ui.available_width(), step * count as f32);
        let (_, area) = ui.allocate_space(size);
        let view = ui.clip_rect();
        let row = |y: f32| ((y - area.top()) / step).max(0.);
        let last = (row(view.bottom()).ceil() as usize).min(count);
        for at in row(view.top()) as usize..last {
            let item = &self.items[at];
            let task = &item.task;
            let name = names::shown(&task.name);
            let min = area.min + vec2(0., step * at as f32);
            let builder = egui::UiBuilder::new()
                .id_salt(("transfer", task.id))
                .max_rect(Rect::from_min_size(min, vec2(area.width(), height)))
                .layout(egui::Layout::left_to_right(egui::Align::Center));
            let ui = &mut ui.new_child(builder);
            {
                match &item.state {
                    State::Waiting | State::Running => {
                        if icon(ui, true, "×", &format!("Cancel {name}"), "") {
                            cancel = Some(at)
                        }
                    }
                    state => {
                        if icon(ui, true, "×", &format!("Remove {name}"), "") {
                            remove = Some(at)
                        }
                        if !matches!(state, State::Done(_))
                            && self.phase == Phase::Ready
                            && icon(ui, true, "↻", &format!("Retry {name}"), "")
                        {
                            retry = Some(at)
                        }
                    }
                }
                let files = task.files.load(Ordering::Relaxed);
                let finished = task.finished.load(Ordering::Relaxed);
                let way = if task.upload() { "Upload" } else { "Download" };
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.;
                    small(ui, format!("{way} {name}"));
                    match &item.state {
                        State::Waiting => {
                            small(ui, "Waiting");
                        }
                        State::Running => {
                            let (done, total) = (task.done(), task.total.load(Ordering::Relaxed));
                            let share = if total == 0 {
                                0.
                            } else {
                                (done as f64 / total as f64).min(1.) as f32
                            };
                            let text = if files > 1 {
                                let current = task.current.lock().map(|c| c.clone());
                                format!("{finished} of {files} · {}", current.unwrap_or_default())
                            } else {
                                format!(
                                    "{} · {}/s",
                                    names::size(done),
                                    names::size(item.speed as u64)
                                )
                            };
                            ui.add(
                                egui::ProgressBar::new(share)
                                    .desired_height(BAR)
                                    .text(RichText::new(text).small()),
                            );
                        }
                        State::Done(text) => {
                            small(ui, format!("Done: {text}"));
                        }
                        State::Canceled => {
                            small(ui, "Canceled");
                        }
                        State::Failed(text) => {
                            let color = ui.visuals().error_fg_color;
                            ui.add(Label::new(RichText::new(text).small().color(color)).truncate())
                                .on_hover_text(text);
                        }
                    }
                });
            }
        }
        if let Some(at) = cancel {
            self.cancel(at)
        }
        if let Some(at) = retry {
            self.retry(at)
        }
        if let Some(at) = remove {
            self.items.remove(at);
        }
    }

    /// Files dropped from the desktop go into the folder on screen.
    fn drops(&mut self, ui: &mut Ui, area: Rect) {
        let busy = matches!(self.dialog, Some(Dialog::Name { .. }));
        let (hovering, dropped) = ui.input(|i| {
            (
                !i.raw.hovered_files.is_empty(),
                !i.raw.dropped_files.is_empty(),
            )
        });
        if !ui.is_enabled() || busy || !(hovering || dropped) || !over(ui, area) {
            return;
        }
        if dropped {
            // Take the files, so that no other panel handles them as well.
            let files = ui.input_mut(|i| std::mem::take(&mut i.raw.dropped_files));
            let to = self.current.clone();
            self.upload(files.into_iter().filter_map(|f| f.path).collect(), to);
            return;
        }
        let p = ui.ctx().layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("remote-drop"),
        ));
        p.rect_filled(area, 4., ui.visuals().panel_fill.gamma_multiply(0.85));
        p.rect_stroke(
            area.shrink(3.),
            4.,
            egui::Stroke::new(2_f32, accent(ui)),
            egui::StrokeKind::Inside,
        );
        p.text(
            area.center(),
            egui::Align2::CENTER_CENTER,
            format!("Drop to upload to\n{}", names::shown(&self.current)),
            egui::FontId::proportional(15.),
            ui.visuals().strong_text_color(),
        );
        ui.ctx().request_repaint();
    }
}
fn text_of(text: &Option<String>) -> &str {
    text.as_deref().unwrap_or_default().trim()
}
/// Windows sends no pointer events during a drag from another program, so ask for the position.
#[cfg(windows)]
fn over(ui: &Ui, area: Rect) -> bool {
    use windows::Win32::{Foundation::POINT, UI::WindowsAndMessaging::GetCursorPos};
    let mut p = POINT::default();
    // SAFETY: the pointer is valid for the duration of the call.
    let known = unsafe { GetCursorPos(&mut p) }.is_ok();
    let scale = ui.ctx().pixels_per_point();
    match ui.input(|i| i.viewport().inner_rect) {
        Some(window) if known => {
            let at = egui::pos2(p.x as f32, p.y as f32) / scale;
            area.contains(at - window.min.to_vec2())
        }
        _ => ui.input(|i| i.pointer.hover_pos().is_none_or(|p| area.contains(p))),
    }
}
#[cfg(not(windows))]
fn over(ui: &Ui, area: Rect) -> bool {
    ui.input(|i| i.pointer.hover_pos().is_none_or(|p| area.contains(p)))
}
