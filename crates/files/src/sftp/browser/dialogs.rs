//! Rename, new folder, delete, permission and property dialogs.
use super::{names, plural, Action, Browser, Entry, Job, Ordering, Progress, Target};
use eframe::egui::{self, Id, Key, Modal, RichText, TextEdit, Ui};
use std::sync::Arc;

pub enum Dialog {
    Name {
        /// The folder of the item. Another one can be on screen when the user confirms.
        dir: String,
        /// None creates a folder.
        old: Option<String>,
        /// The item is a folder.
        folder: bool,
        text: String,
        fresh: bool,
    },
    Delete {
        id: u64,
        targets: Vec<Target>,
        /// Files and folders in total. None while counting.
        count: Option<Result<(u64, u64), String>>,
        cancel: Arc<Progress>,
    },
    Permissions {
        paths: Vec<String>,
        mode: u32,
        text: String,
    },
    Properties(Entry, String),
}
enum End {
    Open,
    Cancel,
    Confirm,
}
impl Dialog {
    pub fn name(dir: &str, old: Option<&Entry>) -> Self {
        let folder = old.is_some_and(|e| e.folder && !e.link);
        let old = old.map(|e| e.name.clone());
        Self::Name {
            dir: dir.into(),
            folder,
            text: old.clone().unwrap_or_default(),
            old,
            fresh: true,
        }
    }
    pub fn permissions(paths: Vec<String>, mode: u32) -> Self {
        Self::Permissions {
            paths,
            mode,
            text: format!("{mode:03o}"),
        }
    }
}
fn buttons(ui: &mut Ui, label: &str, enabled: bool) -> End {
    ui.add_space(6.);
    ui.horizontal(|ui| {
        if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
            End::Confirm
        } else if ui.button("Cancel").clicked() {
            End::Cancel
        } else {
            End::Open
        }
    })
    .inner
}
pub fn octal(text: &str) -> Option<u32> {
    let text = text.trim();
    if text.is_empty() || text.len() > 4 {
        return None;
    }
    u32::from_str_radix(text, 8).ok()
}

impl Browser {
    pub(super) fn dialogs(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let modal = Modal::new(Id::new("remote-dialog")).show(ctx, |ui| {
            ui.set_width((ctx.screen_rect().width() - 30.).min(330.));
            match &mut dialog {
                Dialog::Name {
                    dir,
                    old,
                    text,
                    fresh,
                    ..
                } => self.name(ui, dir, old.as_deref(), text, fresh),
                Dialog::Delete { targets, count, .. } => delete(ui, targets, count.as_ref()),
                Dialog::Permissions { paths, mode, text } => permissions(ui, paths, mode, text),
                Dialog::Properties(entry, path) => properties(ui, entry, path),
            }
        });
        let end = if matches!(modal.inner, End::Open) && modal.should_close() {
            End::Cancel
        } else {
            modal.inner
        };
        match end {
            End::Open => self.dialog = Some(dialog),
            End::Cancel => {
                self.refocus = true;
                if let Dialog::Delete { cancel, .. } = dialog {
                    cancel.cancel.store(true, Ordering::Relaxed)
                }
            }
            End::Confirm => {
                self.refocus = true;
                match dialog {
                    Dialog::Name {
                        dir,
                        old,
                        folder,
                        text,
                        ..
                    } => {
                        let to = names::join(&dir, &text);
                        let end = if folder { "/" } else { "" };
                        self.job(match old {
                            Some(old) => Job::Rename(names::join(&dir, &old) + end, to),
                            None => Job::Mkdir(to),
                        })
                    }
                    Dialog::Delete {
                        targets, cancel, ..
                    } => {
                        // Stops a count that still runs.
                        cancel.cancel.store(true, Ordering::Relaxed);
                        let progress = Arc::new(Progress::default());
                        self.status = "Deleting…".into();
                        self.deleting = Some(progress.clone());
                        self.job(Job::Delete(targets, progress))
                    }
                    Dialog::Permissions { paths, mode, .. } => self.job(Job::Chmod(paths, mode)),
                    Dialog::Properties(..) => self.act(Action::CopyPath, ctx),
                }
            }
        }
    }
    fn name(
        &self,
        ui: &mut Ui,
        dir: &str,
        old: Option<&str>,
        text: &mut String,
        fresh: &mut bool,
    ) -> End {
        ui.heading(if old.is_some() {
            "Rename"
        } else {
            "New folder"
        });
        let mut field = TextEdit::singleline(text)
            .desired_width(f32::INFINITY)
            .hint_text("Name")
            .show(ui);
        if std::mem::take(fresh) {
            field.response.request_focus();
            // Select the name without its extension.
            let end = match text.rfind('.') {
                Some(i) if i > 0 => text[..i].chars().count(),
                _ => text.chars().count(),
            };
            let range = egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(end),
            );
            field.state.cursor.set_char_range(Some(range));
            field.state.store(ui.ctx(), field.response.id);
        }
        // The rows on screen say nothing about another folder. The worker checks the name anyway.
        let here = dir == self.current;
        if !here {
            ui.weak(format!("In {}", names::shown(dir)));
        }
        let taken =
            here && Some(text.as_str()) != old && self.rows.iter().any(|r| r.entry.name == *text);
        let problem = match names::check(text) {
            Err(e) => Some(e),
            Ok(()) if taken => Some("This name exists already"),
            _ => None,
        };
        if let Some(problem) = problem.filter(|_| !text.is_empty()) {
            ui.colored_label(ui.visuals().warn_fg_color, problem);
        }
        let valid = problem.is_none() && Some(text.as_str()) != old;
        let enter = field.response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        match buttons(ui, if old.is_some() { "Rename" } else { "Create" }, valid) {
            End::Open if enter && valid => End::Confirm,
            end => end,
        }
    }
}
fn delete(ui: &mut Ui, targets: &[Target], count: Option<&Result<(u64, u64), String>>) -> End {
    ui.heading(match targets {
        [one] => format!("Delete {}?", names::shown(names::base(&one.path))),
        many => format!("Delete {} items?", many.len()),
    });
    if targets.len() > 1 {
        for t in targets.iter().take(8) {
            ui.add(egui::Label::new(names::shown(names::base(&t.path))).truncate());
        }
        if targets.len() > 8 {
            ui.weak(format!("and {} more", targets.len() - 8));
        }
    }
    if targets.iter().any(|t| t.folder) {
        match count {
            None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Counting the contents…")
                });
            }
            Some(Ok((files, folders))) => {
                ui.label(format!(
                    "This deletes {} and {}.",
                    plural(*files, "file"),
                    plural(*folders, "folder")
                ));
            }
            Some(Err(e)) => {
                ui.label(format!("Could not count the contents. {e}"));
            }
        }
    }
    ui.label(RichText::new("You cannot undo this.").strong());
    buttons(ui, "Delete", true)
}
fn permissions(ui: &mut Ui, paths: &[String], mode: &mut u32, text: &mut String) -> End {
    ui.heading("Permissions");
    ui.add(
        egui::Label::new(match paths {
            [one] => names::shown(names::base(one)),
            many => format!("{} items", many.len()),
        })
        .truncate(),
    );
    let before = *mode;
    let bit = |ui: &mut Ui, mode: &mut u32, bit: u32, label: &str| {
        let mut on = *mode & bit != 0;
        if ui.checkbox(&mut on, label).changed() {
            *mode ^= bit
        }
    };
    egui::Grid::new("remote-mode")
        .spacing([16., 6.])
        .show(ui, |ui| {
            for (who, shift) in [("Owner", 6), ("Group", 3), ("Others", 0)] {
                ui.label(who);
                bit(ui, mode, 4 << shift, "Read");
                bit(ui, mode, 2 << shift, "Write");
                bit(ui, mode, 1 << shift, "Execute");
                ui.end_row();
            }
            ui.label("Special");
            bit(ui, mode, 0o4000, "Set user");
            bit(ui, mode, 0o2000, "Set group");
            bit(ui, mode, 0o1000, "Sticky");
            ui.end_row();
        });
    if before != *mode {
        *text = format!("{mode:03o}")
    }
    ui.horizontal(|ui| {
        let label = ui.label("Octal");
        let field = ui
            .add(TextEdit::singleline(text).desired_width(60.))
            .labelled_by(label.id);
        if field.changed() {
            if let Some(m) = octal(text) {
                *mode = m
            }
        }
        ui.monospace(&names::mode(*mode, false, false)[1..]);
    });
    if octal(text).is_none() {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            "Enter up to four digits from 0 to 7",
        );
    }
    buttons(ui, "Apply", octal(text).is_some())
}
fn properties(ui: &mut Ui, entry: &Entry, path: &str) -> End {
    ui.heading("Properties");
    egui::Grid::new("remote-properties")
        .num_columns(2)
        .spacing([14., 6.])
        .show(ui, |ui| {
            let mut line = |name: &str, value: String| {
                ui.label(name);
                ui.add(egui::Label::new(value).wrap());
                ui.end_row();
            };
            line("Name", names::shown(&entry.name));
            line("Path", names::shown(path));
            let kind = match (entry.link, entry.folder) {
                (true, true) => "Link to a folder",
                (true, false) => "Link",
                (false, true) => "Folder",
                _ => "File",
            };
            line("Type", kind.into());
            if let (Some(n), false) = (entry.size, entry.folder) {
                line("Size", format!("{} ({n} bytes)", names::size(n)));
            }
            if let Some(t) = entry.modified {
                line("Modified", names::time(t));
            }
            if let Some(m) = entry.mode {
                line(
                    "Permissions",
                    format!("{} ({m:03o})", names::mode(m, entry.folder, entry.link)),
                );
            }
        });
    ui.add_space(6.);
    ui.horizontal(|ui| {
        if ui.button("Copy path").clicked() {
            End::Confirm
        } else if ui.button("Close").clicked() {
            End::Cancel
        } else {
            End::Open
        }
    })
    .inner
}
