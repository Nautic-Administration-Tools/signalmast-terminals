use super::*;
use vault::SaveMode;
impl App {
    pub fn vault_dialog(&mut self, ctx: &egui::Context) {
        let mut open = !dialogs::escape(ctx);
        let mut done = false;
        egui::Window::new("Passwords and credentials")
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .open(&mut open)
            .collapsible(false)
            .default_width(760.)
            .default_height(530.)
            .max_height(dialogs::room(ctx))
            .max_width(dialogs::breadth(ctx))
            .vscroll(true)
            .show(ctx, |ui| {
                let mut policy = self.display.policy.clone();
                policy.show(ui);
                if policy != self.display.policy && self.capture.is_none() {
                    let mut next = self.display.clone();
                    next.policy = policy;
                    match next.save() {
                        Ok(()) => self.display = next,
                        Err(e) => self.error = e.to_string(),
                    }
                }
                self.vault.show(ui);
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    if let Some((_, p)) = &mut self.edit {
                        let selected = self.vault.chosen(p);
                        if ui
                            .add_enabled(
                                selected.is_some(),
                                egui::Button::new("Use selected credential"),
                            )
                            .clicked()
                        {
                            p.login = selected.unwrap();
                            done = true;
                        }
                        ui.weak(
                            "Only matching passwords and compatible credentials can be selected.",
                        );
                    }
                    if ui.button("OK").clicked() {
                        done = true
                    }
                });
                if !self.error.is_empty() {
                    ui.colored_label(ui.visuals().error_fg_color, &self.error);
                }
            });
        if done || !open {
            self.manager = false;
            self.vault.clear_form()
        }
    }
    /// Let the saved session use its new vault entry the next time. Other edits stay unsaved.
    pub fn keep_login(&mut self, p: &Profile) -> bool {
        let Some(i) = self.edit.as_ref().and_then(|(i, _)| *i) else {
            return false;
        };
        let mut rows = self.profiles.clone();
        match rows.get_mut(i) {
            Some(q) if workspace::same(p, q) && p.port == q.port && p.jump == q.jump => {
                q.login = p.login.clone()
            }
            _ => return false,
        }
        self.save(rows)
    }
    pub fn password_dialog(&mut self, ctx: &egui::Context) {
        let Some((_, p)) = &self.edit else {
            self.prompt = false;
            self.session_secret = Default::default();
            return;
        };
        let mut profile = p.clone();
        // Switching the session type keeps the fields of the other types.
        let ssh = profile.kind.ssh() || profile.kind == Kind::Mosh;
        let key = ssh && !profile.identity.is_empty();
        let grants = self.asks_for(&profile);
        let mut open = !dialogs::escape(ctx);
        let mut connect = false;
        let mut cancel = false;
        let mut save = false;
        egui::Window::new("Session authentication")
            .open(&mut open)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .collapsible(false)
            .default_width(480.)
            .max_height(dialogs::room(ctx))
            .max_width(dialogs::breadth(ctx))
            .vscroll(true)
            .show(ctx, |ui| {
                ui.strong(format!(
                    "{}    {}    {}",
                    profile.kind.label(),
                    profile.host,
                    profile.user
                ));
                if let Some(grants) = &grants {
                    ui.label(format!(
                        "The shared catalog asks for this, and the server gets it: {}",
                        grants.labels.join(", ")
                    ));
                }
                ui.label(if key {
                    "SSH key passphrase"
                } else {
                    "Session password"
                });
                let mut field = egui::TextEdit::singleline(&mut *self.session_secret)
                    .password(true)
                    .show(ui);
                field.state.clear_undoer();
                let policy = &self.display.policy;
                if policy.mode == SaveMode::Ask && (!key || policy.passphrases) {
                    ui.checkbox(
                        &mut self.remember_secret,
                        "Save this password for this server",
                    );
                }
                save = policy.store(self.remember_secret, key);
                ui.weak(if save {
                    "Creates a server-specific entry in the encrypted vault."
                } else {
                    "Used for this connection only."
                });
                if save && !self.vault.is_unlocked() {
                    self.vault.show(ui)
                }
                ui.horizontal(|ui| {
                    connect = ui
                        .add_enabled(
                            !self.session_secret.is_empty() && (!save || self.vault.is_unlocked()),
                            egui::Button::new(if save {
                                "Save and connect"
                            } else {
                                "Connect once"
                            }),
                        )
                        .clicked();
                    cancel = ui.button("Cancel").clicked();
                });
                if !self.error.is_empty() {
                    ui.colored_label(ui.visuals().error_fg_color, &self.error);
                }
            });
        if connect {
            let result = (|| -> anyhow::Result<()> {
                protocol::startable(&profile)?;
                let mut c = vault::Credential::default();
                c.password = self.session_secret.to_string();
                c.username = profile.user.clone();
                anyhow::ensure!(
                    !ssh || profile.jump.trim().is_empty(),
                    "Use an SSH agent when connecting through a jump host"
                );
                if save {
                    profile.login = self
                        .vault
                        .session_password(&profile, &self.session_secret)?;
                    if let Some((_, p)) = &mut self.edit {
                        p.login = profile.login.clone();
                    }
                }
                let kept = !save || self.keep_login(&profile);
                let login = profile.login.clone();
                if let Some(grants) = grants {
                    self.allow(grants.fingerprint)
                }
                self.place = Default::default();
                self.connect(profile, Some(c));
                if !kept && self.error.is_empty() {
                    self.notice = format!(
                        "The password is in the vault as {login}. To use it again, choose it \
                         under Saved login and save the session."
                    )
                }
                Ok(())
            })();
            match result {
                Err(e) => self.error = e.to_string(),
                Ok(()) => {
                    if self.error.is_empty() {
                        self.edit = None
                    }
                    cancel = true;
                }
            }
        }
        if cancel || !open {
            self.prompt = false;
            self.session_secret = Default::default();
            self.remember_secret = false;
            self.vault.clear_form()
        }
    }
}
