use super::{
    format::{read_key, MAGIC},
    manager, Vault,
};
use anyhow::{ensure, Result};
use eframe::egui;
use zeroize::{Zeroize, Zeroizing};

impl Vault {
    pub fn show(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing.y = 7.;
        if let Err(e) = self.panel(ui) {
            self.message = format!("{e:#}");
        }
        if !self.message.is_empty() {
            ui.colored_label(ui.visuals().error_fg_color, &self.message);
        }
    }

    fn master_panel(&mut self, ui: &mut egui::Ui) -> Result<()> {
        ui.strong("Change master password");
        ui.weak("Choose a long, unique passphrase. Separate item passwords stay the same.");
        secret(
            ui,
            "Current master password or PIN",
            &mut self.form.password,
        );
        secret(ui, "New master password or PIN", &mut self.form.replacement);
        let enter = secret(ui, "Confirm new master password", &mut self.form.confirm);
        let (save, cancel) = ui
            .horizontal(|ui| {
                (
                    ui.button("Change password").clicked(),
                    ui.button("Cancel").clicked(),
                )
            })
            .inner;
        if cancel {
            self.clear_form();
        } else if save || enter {
            ensure!(
                self.form.confirm == self.form.replacement,
                "New passwords do not match"
            );
            let current = Zeroizing::new(std::mem::take(&mut self.form.password));
            let new = Zeroizing::new(std::mem::take(&mut self.form.replacement));
            self.form.confirm.zeroize();
            self.change_master(&current, &new)?;
            self.clear_form();
            self.form.rotated = true;
        }
        Ok(())
    }

    fn panel(&mut self, ui: &mut egui::Ui) -> Result<()> {
        if !self.is_unlocked() {
            return self.unlock_panel(ui);
        }
        if self.form.rotating {
            return self.master_panel(ui);
        }
        if !self.form.editing {
            return self.logins_panel(ui);
        }
        if ui.button("Cancel").clicked() {
            self.clear_form();
            return Ok(());
        }
        if !self.form.loaded {
            return self.load_item_panel(ui);
        }
        self.edit_item_panel(ui)
    }

    fn unlock_panel(&mut self, ui: &mut egui::Ui) -> Result<()> {
        ui.label("Portable vault file");
        ui.monospace(&self.path_text);
        ui.weak("Change this file in Settings.");
        ui.weak("Use a long, unique passphrase. A short PIN is easier to guess offline.");
        let existing = self.path.try_exists()?;
        let enter = secret(ui, "Master password or PIN", &mut self.form.password);
        if !existing {
            secret(ui, "Confirm master password", &mut self.form.confirm);
        }
        if existing && (ui.button("Unlock").clicked() || enter) {
            let password = Zeroizing::new(std::mem::take(&mut self.form.password));
            self.unlock(&password)?;
        } else if !existing && ui.button("Create new vault").clicked() {
            ensure!(
                !self.path_text.trim().is_empty(),
                "Choose a vault file first"
            );
            ensure!(
                self.form.password == self.form.confirm,
                "Passwords do not match"
            );
            let password = Zeroizing::new(std::mem::take(&mut self.form.password));
            self.create(&password)?;
        }
        Ok(())
    }

    fn logins_panel(&mut self, ui: &mut egui::Ui) -> Result<()> {
        if self
            .state
            .as_ref()
            .is_some_and(|s| s.snapshot.starts_with(MAGIC))
        {
            ui.weak("Older vault. Export a backup before editing. The next write requires Signalmast 0.6 or later.");
        }
        self.logins(ui)?;
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.strong("Encrypted configuration file");
            ui.add(egui::Label::new(&self.path_text).truncate())
                .on_hover_text("Change the vault location in Settings → Storage and sharing");
        });
        ui.horizontal(|ui| {
            if ui.button("Master password settings").clicked() {
                self.clear_form();
                self.form.rotating = true;
            }
            if ui.button("Lock vault").clicked() {
                self.lock();
            }
        });
        Ok(())
    }

    fn load_item_panel(&mut self, ui: &mut egui::Ui) -> Result<()> {
        ui.strong(&self.form.alias);
        let protect = self.protected(&self.form.alias);
        if protect {
            secret(ui, "Item password", &mut self.form.item_password);
        }
        if self.form.deleting {
            if ui.button("Permanently delete credential").clicked() {
                let form = std::mem::take(&mut self.form);
                self.remove(&form.alias, &form.item_password)?;
                self.clear_form();
            }
        } else if !protect || ui.button("Unlock credential").clicked() {
            self.form.credential = self.get(&self.form.alias, &self.form.item_password)?;
            self.form.protect = protect;
            self.form.existing = true;
            self.form.loaded = true;
            self.message.clear();
        }
        Ok(())
    }

    fn edit_item_panel(&mut self, ui: &mut egui::Ui) -> Result<()> {
        let existing = self.form.existing;
        let f = &mut self.form;
        ui.label("Name");
        ui.add_enabled(!existing, egui::TextEdit::singleline(&mut f.alias));
        if let Some(t) = &mut f.credential.target {
            manager::target_fields(ui, t);
        }
        ui.label("Username");
        ui.text_edit_singleline(&mut f.credential.username);
        secret(ui, "Password or key passphrase", &mut f.credential.password);
        if f.credential.target.is_none() {
            ui.collapsing("SSH key pair", |ui| {
                ui.label("Private key");
                egui::TextEdit::multiline(&mut f.credential.private_key)
                    .password(true)
                    .desired_rows(2)
                    .show(ui)
                    .state
                    .clear_undoer();
                ui.label("Public key");
                ui.add(egui::TextEdit::multiline(&mut f.credential.public_key).desired_rows(2));
                ui.weak(
                    "Or import from files when saving. Leave paths empty to keep the text above.",
                );
                ui.add(
                    egui::TextEdit::singleline(&mut f.private_path).hint_text("Private key path"),
                );
                ui.add(egui::TextEdit::singleline(&mut f.public_path).hint_text("Public key path"));
            });
            ui.collapsing("Other key or token", |ui| {
                ui.weak("For storage only. Signalmast never passes this text to a session.");
                ui.checkbox(&mut f.show, "Reveal key while editing");
                egui::TextEdit::multiline(&mut f.credential.other_key)
                    .password(!f.show)
                    .desired_rows(3)
                    .show(ui)
                    .state
                    .clear_undoer();
                ui.add(
                    egui::TextEdit::singleline(&mut f.other_path)
                        .hint_text("Or import a UTF-8 key file"),
                );
            });
        }
        ui.checkbox(&mut f.protect, "Require a separate item password");
        if f.protect {
            secret(ui, "Item password", &mut f.replacement);
            secret(ui, "Confirm item password", &mut f.confirm);
            if existing && !f.item_password.is_empty() {
                ui.weak("Leave both blank to keep the current item password.");
            }
        }
        if ui.button("Save credential").clicked() {
            let mut c = f.credential.clone();
            if !f.private_path.is_empty() {
                c.private_key.zeroize();
                c.private_key = read_key(&f.private_path)?;
            }
            if !f.public_path.is_empty() {
                c.public_key = read_key(&f.public_path)?;
            }
            if !f.other_path.is_empty() {
                c.other_key.zeroize();
                c.other_key = read_key(&f.other_path)?;
            }
            let mut protect = Zeroizing::new(String::new());
            if f.protect {
                ensure!(f.replacement == f.confirm, "Item passwords do not match");
                protect.push_str(if f.replacement.is_empty() {
                    &f.item_password
                } else {
                    &f.replacement
                });
                ensure!(!protect.is_empty(), "Choose an item password");
            }
            let form = std::mem::take(&mut self.form);
            if let Err(error) = self.save(
                &form.alias,
                c,
                existing.then_some(form.item_password.as_str()),
                &protect,
            ) {
                self.form = form;
                return Err(error);
            }
            self.clear_form();
        }
        Ok(())
    }
}
pub(super) fn login_row(
    ui: &mut egui::Ui,
    values: &[&str],
    header: bool,
    selected: bool,
) -> egui::Response {
    use egui::{vec2, Align2, FontId, Rect, Sense};
    let (rect, response) = ui.allocate_exact_size(
        vec2(ui.available_width(), 24.),
        if header {
            Sense::hover()
        } else {
            Sense::click()
        },
    );
    let v = ui.visuals();
    let painter = ui.painter();
    let text = if selected {
        painter.rect_filled(rect, 2., v.selection.bg_fill);
        v.selection.stroke.color
    } else if header {
        painter.rect_filled(rect, 2., v.widgets.inactive.weak_bg_fill);
        v.strong_text_color()
    } else if response.hovered() {
        painter.rect_filled(rect, 2., v.widgets.hovered.bg_fill);
        v.widgets.hovered.fg_stroke.color
    } else {
        v.text_color()
    };
    if !header {
        let origin = rect.left_center() + vec2(10., -2.);
        let ink = egui::Color32::from_rgb(220, 143, 13);
        painter.circle_stroke(origin, 3.8, egui::Stroke::new(2.4_f32, ink));
        painter.line_segment(
            [origin + vec2(3., 2.), origin + vec2(10., 9.)],
            egui::Stroke::new(2.4_f32, ink),
        );
        painter.line_segment(
            [origin + vec2(6., 5.), origin + vec2(9., 2.)],
            egui::Stroke::new(2.2_f32, ink),
        );
    }
    let cuts: &[f32] = if values.len() == 4 {
        &[0., 0.19, 0.44, 0.77, 1.]
    } else {
        &[0., 0.4, 0.74, 1.]
    };
    for (i, value) in values.iter().enumerate() {
        let left = rect.left() + cuts[i] * rect.width();
        let right = rect.left() + cuts[i + 1] * rect.width();
        let clip = Rect::from_x_y_ranges(left..=right - 2., rect.y_range());
        painter.with_clip_rect(clip).text(
            clip.left_center() + vec2(if i == 0 && !header { 27. } else { 8. }, 0.),
            Align2::LEFT_CENTER,
            *value,
            FontId::proportional(if header { 12. } else { 13. }),
            text,
        );
    }
    response
}

pub(super) fn secret(ui: &mut egui::Ui, label: &str, value: &mut String) -> bool {
    ui.label(label);
    // Password masking alone leaves plaintext history in egui's widget state.
    let mut field = egui::TextEdit::singleline(value).password(true).show(ui);
    field.state.clear_undoer();
    field.response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
}
