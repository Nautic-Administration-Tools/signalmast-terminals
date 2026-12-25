//! Panels over the pane: a warning, the question before a paste and the search bar.
use super::{pane::BAR, *};
use eframe::egui::{pos2, vec2, Key, Rect, Sense};

impl Terminal {
    pub(super) fn warning(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let Some(text) = lock(&self.shared.warning).clone() else {
            return;
        };
        let place = Rect::from_min_size(
            pos2(rect.min.x + 6., rect.max.y - 40.),
            vec2((rect.width() - BAR - 130.).max(120.), 32.),
        );
        let mut dismiss = false;
        overlay(ui, place, self.widget.with("warning"), |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                dismiss = ui.button("Dismiss").clicked();
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(&text).truncate())
                        .on_hover_text(&text);
                });
            });
        });
        if dismiss {
            *lock(&self.shared.warning) = None;
        }
    }

    pub(super) fn paste_panel(&mut self, ui: &mut egui::Ui, rect: Rect, terminal: &egui::Response) {
        let Some(pending) = &self.paste else { return };
        let line = ui.text_style_height(&egui::TextStyle::Monospace) + ui.spacing().item_spacing.y;
        let mut notes = vec![];
        if pending.controls > 0 {
            notes.push(format!(
                "Control characters found and removed: {}.",
                pending.controls
            ));
        }
        if pending.hidden > 0 {
            notes.push(format!(
                "Invisible characters found: {}. They can disguise a command.",
                pending.hidden
            ));
        }
        let height = 72. + line * (pending.preview.len() + notes.len()) as f32;
        let size = vec2(560., height).min(rect.size() - vec2(24., 16.));
        let place = Rect::from_min_size(
            pos2(rect.center().x - size.x / 2., rect.max.y - size.y - 12.),
            size,
        );
        let mut choice = None;
        overlay(ui, place, self.widget.with("paste"), |ui| {
            ui.vertical(|ui| {
                let lines = match pending.lines {
                    1 => "1 line".to_owned(),
                    n => format!("{n} lines"),
                };
                ui.strong(match &pending.from {
                    Some(from) => format!("{from} wants to type {lines}. Allow it?"),
                    None => format!("Paste {lines}?"),
                });
                for note in &notes {
                    ui.colored_label(ui.visuals().warn_fg_color, note);
                }
                let room = (ui.available_height() - 34.).max(20.);
                egui::ScrollArea::both()
                    .id_salt("preview")
                    .max_height(room)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for text in &pending.preview {
                            ui.add(
                                egui::Label::new(egui::RichText::new(text).monospace())
                                    .extend()
                                    .selectable(false),
                            );
                        }
                    });
                ui.horizontal(|ui| {
                    let yes = match pending.from {
                        Some(_) => ui.button("Type it"),
                        None => ui.button("Paste").on_hover_text("Enter"),
                    };
                    if yes.clicked() {
                        choice = Some(true);
                    }
                    if ui.button("Cancel").on_hover_text("Escape").clicked() {
                        choice = Some(false);
                    }
                });
            });
        });
        if let Some(accept) = choice {
            self.finish_paste(accept);
            terminal.request_focus();
        }
    }

    pub(super) fn find_bar(&mut self, ui: &mut egui::Ui, rect: Rect, terminal: &egui::Response) {
        let width = 440_f32.min(rect.width() - BAR - 12.).max(100.);
        let place = Rect::from_min_size(
            pos2(rect.max.x - BAR - 6. - width, rect.min.y + 6.),
            vec2(width, 34.),
        );
        let (mut close, mut step) = (false, None);
        let find = &mut self.find;
        overlay(ui, place, self.widget.with("find"), |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                close = ui
                    .button("Close")
                    .on_hover_text("Close search (Escape)")
                    .clicked();
                if ui
                    .button("Next")
                    .on_hover_text("Next match (Shift+Enter)")
                    .clicked()
                {
                    step = Some(true);
                }
                if ui
                    .button("Previous")
                    .on_hover_text("Previous match (Enter)")
                    .clicked()
                {
                    step = Some(false);
                }
                ui.toggle_value(&mut find.case, "Aa")
                    .on_hover_text("Match upper and lower case");
                let count = match (find.query.is_empty(), find.index()) {
                    (true, _) => String::new(),
                    (_, Some(i)) => format!("{} of {}", i + 1, find.matches.len()),
                    _ => format!("{} found", find.matches.len()),
                };
                ui.label(count);
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut find.query)
                        .hint_text("Find")
                        .desired_width(ui.available_width()),
                );
                edit.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::TextEdit, true, "Find in terminal")
                });
                if std::mem::take(&mut find.focus) {
                    edit.request_focus();
                }
                let (enter, escape, shift) = ui.input(|i| {
                    (
                        i.key_pressed(Key::Enter),
                        i.key_pressed(Key::Escape),
                        i.modifiers.shift,
                    )
                });
                // One line editors give up focus on both keys.
                if edit.has_focus() || edit.lost_focus() {
                    if escape {
                        close = true;
                    } else if enter {
                        step = Some(shift);
                        edit.request_focus();
                    }
                }
                if edit.changed() {
                    ui.ctx().request_repaint();
                }
            });
        });
        if let Some(forward) = step {
            self.find.step(&mut self.shared.view(), forward);
            ui.ctx().request_repaint();
        }
        if close {
            self.close_find();
            terminal.request_focus();
        }
    }
}

/// A small panel over the terminal that keeps clicks away from it.
fn overlay(ui: &mut egui::Ui, rect: Rect, id: egui::Id, add: impl FnOnce(&mut egui::Ui)) {
    ui.interact(rect, id, Sense::click_and_drag());
    let visuals = ui.visuals();
    ui.painter().rect(
        rect,
        4.,
        visuals.window_fill,
        visuals.window_stroke,
        egui::StrokeKind::Inside,
    );
    let mut child = ui.new_child(egui::UiBuilder::new().id_salt(id).max_rect(rect.shrink(6.)));
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    add(&mut child);
}
