#[cfg(test)]
use super::format::{seal, MAGIC};
use super::panel::{login_row, secret};
use super::*;
use eframe::egui::{self, Button, Ui};
use std::io::Write;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub enum SaveMode {
    Always,
    Never,
    #[default]
    Ask,
}
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Policy {
    pub mode: SaveMode,
    pub passphrases: bool,
}
impl Policy {
    pub fn show(&mut self, ui: &mut Ui) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong("Save session passwords");
                ui.radio_value(&mut self.mode, SaveMode::Always, "Always");
                ui.radio_value(&mut self.mode, SaveMode::Never, "Never");
                ui.radio_value(&mut self.mode, SaveMode::Ask, "Ask");
                ui.separator();
                ui.checkbox(&mut self.passphrases, "Save SSH key passphrases too");
            });
        });
    }
    pub fn store(&self, ask: bool, key: bool) -> bool {
        (!key || self.passphrases)
            && match self.mode {
                SaveMode::Always => true,
                SaveMode::Never => false,
                SaveMode::Ask => ask,
            }
    }
}
impl Credential {
    pub fn check_for(&self, p: &Profile) -> Result<()> {
        self.check_for_target(p.kind, &Target::from(p))
    }

    fn check_for_target(&self, kind: Kind, expected: &Target) -> Result<()> {
        ensure!(
            expected.accepts(self.target.as_ref()),
            "This password belongs to another protocol, server, port or transport"
        );
        ensure!(
            !self.password.is_empty() || !self.private_key.trim().is_empty(),
            "This entry has no password or SSH private key"
        );
        ensure!(
            kind != Kind::Rdp || self.private_key.trim().is_empty(),
            "Choose a password credential for RDP"
        );
        Ok(())
    }
    fn description(&self) -> &'static str {
        if !self.private_key.is_empty() {
            "SSH key"
        } else if !self.password.is_empty() {
            "Password"
        } else if !self.other_key.is_empty() {
            "Other key"
        } else {
            "Public key"
        }
    }
}
impl Item {
    fn target(&self) -> Option<&Target> {
        match self {
            Item::Standard(c) => c.target.as_ref(),
            Item::Protected { target, .. } => target.as_ref(),
        }
    }
    fn fits(&self, kind: Kind, expected: &Target) -> bool {
        match self {
            Item::Standard(c) => c.check_for_target(kind, expected).is_ok(),
            Item::Protected { target, .. } => expected.accepts(target.as_ref()),
        }
    }
}
pub(super) fn target_fields(ui: &mut Ui, t: &mut Target) {
    ui.horizontal_wrapped(|ui| {
        egui::ComboBox::from_id_salt("protocol")
            .selected_text(&t.protocol)
            .show_ui(ui, |ui| {
                for k in Kind::ALL.into_iter().filter(|k| crate::auth::supports(*k)) {
                    if ui
                        .selectable_value(&mut t.protocol, k.vault_name().into(), k.label())
                        .changed()
                    {
                        t.identity.clear();
                        t.port = k.default_port();
                        if k == Kind::Ftp {
                            t.identity = FTP_PLAIN.into();
                        }
                    }
                }
            });
        ui.label("Server");
        ui.text_edit_singleline(&mut t.server);
        if t.protocol != Kind::Plugin.vault_name() {
            t.server.make_ascii_lowercase();
        }
        if t.protocol != Kind::AwsS3.vault_name() {
            ui.label("Port");
            ui.add(egui::DragValue::new(&mut t.port).range(
                if t.protocol == Kind::Plugin.vault_name() {
                    0
                } else {
                    1
                }..=65535,
            ));
        }
    });
    if t.protocol == Kind::Ftp.vault_name() {
        let modes = [
            (FTP_PLAIN, "Plain FTP"),
            (FTP_EXPLICIT, "Explicit TLS"),
            (FTP_IMPLICIT, "Implicit TLS"),
        ];
        let mode = modes.iter().find(|(value, _)| t.identity == *value);
        egui::ComboBox::from_id_salt("ftp_transport")
            .selected_text(mode.map_or("Choose the FTP transport", |(_, label)| *label))
            .show_ui(ui, |ui| {
                for (value, label) in modes {
                    if ui
                        .selectable_value(&mut t.identity, value.into(), label)
                        .changed()
                    {
                        let profile = Profile {
                            kind: Kind::Ftp,
                            ftp_implicit: value == FTP_IMPLICIT,
                            ..Profile::default()
                        };
                        t.port = profile.effective_port();
                    }
                }
            });
    } else if t.protocol == Kind::AwsS3.vault_name() {
        let mut endpoint = t
            .identity
            .strip_prefix(S3_ENDPOINT)
            .unwrap_or_default()
            .to_owned();
        ui.label("S3 endpoint (leave blank for AWS)");
        if ui.text_edit_singleline(&mut endpoint).changed() {
            t.identity = format!("{S3_ENDPOINT}{endpoint}");
        }
    } else if let Some(plugin) = t.identity.strip_prefix(PLUGIN) {
        ui.label(format!("Plugin   {plugin}"));
    } else if !t.identity.is_empty() {
        ui.label(format!("SSH key file   {}", t.identity));
    }
}
/// What people and programs may know about a login without its secrets.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Login {
    pub name: String,
    /// None when the entry has a password of its own that hides it.
    pub username: Option<String>,
    /// What the entry holds, such as a password or an SSH key.
    pub holds: String,
    pub protected: bool,
    /// The only place this login may go to. None is a login for any server.
    pub server: Option<Place>,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub protocol: String,
    pub host: String,
    pub port: u16,
}
impl Vault {
    /// Every login without its secrets.
    pub fn list(&self) -> Vec<Login> {
        let items = self.state.iter().flat_map(|s| &s.items);
        items
            .map(|(name, item)| {
                let (username, holds, protected) = match item {
                    Item::Standard(c) => (Some(c.username.clone()), c.description(), false),
                    Item::Protected { .. } => (None, "Hidden", true),
                };
                Login {
                    name: name.clone(),
                    username,
                    holds: holds.into(),
                    protected,
                    server: item.target().map(|t| Place {
                        protocol: t.protocol.clone(),
                        host: t.server.clone(),
                        port: t.port,
                    }),
                }
            })
            .collect()
    }
    /// Why a session cannot use a login. A protected one shows only where it belongs.
    pub fn suits(&self, name: &str, p: &Profile) -> Result<()> {
        let state = self.state.as_ref().context("Vault locked")?;
        let item = state.items.get(name);
        match item.with_context(|| format!("The vault has no login called {name}"))? {
            Item::Standard(c) => crate::auth::check(p, c),
            item => {
                ensure!(
                    crate::auth::supports(p.kind),
                    "This session type does not use vault logins"
                );
                ensure!(
                    item.fits(p.kind, &Target::from(p)),
                    "This password belongs to another protocol, server, port or transport"
                );
                Ok(())
            }
        }
    }
    pub fn choices(&self, p: &Profile) -> Vec<(String, String)> {
        let Some(state) = &self.state else {
            return vec![];
        };
        let expected = Target::from(p);
        state
            .items
            .iter()
            .filter(|(_, item)| item.fits(p.kind, &expected))
            .map(|(alias, item)| {
                let detail = match item {
                    Item::Protected { .. } => "Protected".to_owned(),
                    Item::Standard(c) => format!("{}  ·  {}", c.username, c.description()),
                };
                (alias.clone(), detail)
            })
            .collect()
    }
    pub fn chosen(&self, p: &Profile) -> Option<String> {
        if self.form.editing || self.form.rotating || self.form.bulk || self.form.exporting {
            return None;
        }
        self.state
            .as_ref()?
            .items
            .get(&self.form.selected)?
            .fits(p.kind, &Target::from(p))
            .then(|| self.form.selected.clone())
    }
    pub fn session_password(&mut self, p: &Profile, secret: &str) -> Result<String> {
        let mut c = Credential::default();
        c.target = Some(Target::from(p));
        c.username = p.user.clone();
        c.password = secret.into();
        let base = format!("{} {}", p.kind.label(), p.host.trim());
        let mut alias = base.clone();
        let mut i = 1;
        while self
            .state
            .as_ref()
            .context("Unlock the vault first")?
            .items
            .contains_key(&alias)
        {
            i += 1;
            alias = format!("{base} ({i})")
        }
        self.save(&alias, c, None, "")?;
        Ok(alias)
    }
    fn export(&self, path: &Path) -> Result<()> {
        let state = self.state.as_ref().context("Vault locked")?;
        ensure!(
            !state.snapshot.is_empty(),
            "Example data cannot be exported"
        );
        ensure!(path.is_absolute(), "Enter an absolute path for the backup");
        let mut file =
            tempfile::NamedTempFile::new_in(path.parent().context("Choose a filename")?)?;
        file.write_all(&state.snapshot)?;
        file.as_file().sync_all()?;
        file.persist_noclobber(path)
            .context("Choose a new backup filename")?;
        Ok(())
    }
    fn clear_tab(&mut self, password: &str) -> Result<()> {
        let s = self.state.as_mut().context("Vault locked")?;
        ensure!(s.snapshot.len() >= 24, "Demo vault");
        let mut items: Items = open(
            &derive(password, &s.salt)?,
            &s.snapshot[..24],
            &s.snapshot[24..],
        )?;
        items.retain(|_, item| {
            item.target().is_some() != self.passwords || matches!(item, Item::Protected { .. })
        });
        s.commit(&self.path, items)
    }
    pub(super) fn logins(&mut self, ui: &mut Ui) -> Result<()> {
        if self.form.bulk {
            ui.strong("Delete all unprotected entries on this tab?");
            ui.label("This includes filtered rows. Individually protected entries must be deleted separately.");
            secret(ui, "Confirm master password", &mut self.form.password);
            if ui
                .button("Permanently delete all unprotected entries")
                .clicked()
            {
                let pass = Zeroizing::new(std::mem::take(&mut self.form.password));
                self.clear_tab(&pass)?;
                self.clear_form()
            } else if ui.button("Cancel").clicked() {
                self.clear_form()
            }
            return Ok(());
        }
        if self.form.exporting {
            ui.label("Export an encrypted backup of the entire vault, including both tabs.");
            ui.add(
                egui::TextEdit::singleline(&mut self.form.export_path)
                    .desired_width(490.)
                    .hint_text("New absolute backup path"),
            );
            if ui.button("Export encrypted file").clicked() {
                self.export(Path::new(&self.form.export_path))?;
                self.clear_form();
                self.message = "Encrypted backup saved".into()
            } else if ui.button("Cancel").clicked() {
                self.clear_form()
            }
            return Ok(());
        }
        ui.horizontal(|ui| {
            if ui.selectable_label(self.passwords, "Passwords").clicked() {
                self.clear_form();
                self.passwords = true
            }
            if ui
                .selectable_label(!self.passwords, "Credentials")
                .clicked()
            {
                self.clear_form();
                self.passwords = false
            }
        });
        let state = self.state.as_ref().context("Vault locked")?;
        let f = &mut self.form;
        if f.rotated {
            ui.label("Master password changed");
        }
        ui.horizontal_wrapped(|ui| {
            let mut search = egui::TextEdit::singleline(&mut f.filter)
                .desired_width(340.)
                .hint_text("Find a name, username or server")
                .show(ui);
            search.state.clear_undoer();
            if ui
                .checkbox(&mut f.protected_only, "Protected only")
                .changed()
                || search.response.changed()
            {
                f.selected.clear();
                self.reveal = None;
            }
        });
        let q = f.filter.to_lowercase();
        let rows:Vec<_>=state.items.iter().filter(|(alias,item)|{
 item.target().is_some()==self.passwords&&(!f.protected_only||matches!(item,Item::Protected{..}))&&(alias.to_lowercase().contains(&q)||item.target().is_some_and(|t|t.server.to_lowercase().contains(&q))||matches!(item,Item::Standard(c) if c.username.to_lowercase().contains(&q)))
 }).collect();
        let mut edit = false;
        let now = Instant::now();
        if self.reveal.is_some_and(|until| until <= now) {
            self.reveal = None
        }
        if let Some(end) = self.reveal {
            ui.ctx().request_repaint_after(end - now)
        }
        egui::Frame::group(ui.style())
            .inner_margin(2)
            .show(ui, |ui| {
                let headers: &[&str] = if self.passwords {
                    &["Protocol", "Username", "Server name", "Password"]
                } else {
                    &["Name", "Username", "Password / key"]
                };
                login_row(ui, headers, true, false);
                egui::ScrollArea::vertical()
                    .id_salt(self.passwords)
                    .min_scrolled_height(168.)
                    .max_height(190.)
                    .auto_shrink([false, false])
                    .show_rows(ui, 24., rows.len(), |ui, range| {
                        for idx in range {
                            let (alias, item) = rows[idx];
                            let selected = alias == &f.selected;
                            let (user, mask) = match item {
                                Item::Protected { .. } => ("Protected", "••••••••"),
                                Item::Standard(c) => (
                                    c.username.as_str(),
                                    if c.password.is_empty() {
                                        c.description()
                                    } else if selected && self.reveal.is_some() {
                                        &c.password
                                    } else if !c.private_key.is_empty() {
                                        "SSH key + ••••"
                                    } else {
                                        "••••••••"
                                    },
                                ),
                            };
                            let response = if let Some(t) = item.target() {
                                login_row(
                                    ui,
                                    &[&t.protocol, user, &format!("{}:{}", t.server, t.port), mask],
                                    false,
                                    selected,
                                )
                            } else {
                                login_row(ui, &[alias, user, mask], false, selected)
                            }
                            .on_hover_text(alias);
                            if response.clicked() || response.double_clicked() {
                                f.selected.clone_from(alias);
                                self.reveal = None;
                            }
                            if response.double_clicked() {
                                edit = true
                            }
                        }
                    });
            });
        ui.weak(format!(
            "{} shown   ·   {}",
            rows.len(),
            if self.passwords {
                "Bound to a protocol, server and port"
            } else {
                "Reusable logins and keys"
            }
        ));
        let selected = state.items.get(&f.selected);
        let mut new = false;
        let mut delete = false;
        ui.horizontal_wrapped(|ui| {
            let revealable = matches!(selected,Some(Item::Standard(c)) if !c.password.is_empty());
            if ui
                .add_enabled(
                    revealable,
                    Button::new(if self.reveal.is_some() {
                        "Hide password"
                    } else {
                        "Show password"
                    }),
                )
                .on_hover_text("Reveal the selected password for 15 seconds")
                .clicked()
            {
                self.reveal = if self.reveal.is_some() {
                    None
                } else {
                    Some(now + Duration::from_secs(15))
                }
            }
            delete = ui
                .add_enabled(selected.is_some(), Button::new("Delete selected"))
                .clicked();
            if ui
                .add_enabled(!rows.is_empty(), Button::new("Delete all"))
                .clicked()
            {
                f.bulk = true;
            }
            if ui.button("Export to file").clicked() {
                f.exporting = true;
            }
            new = ui.button("New").clicked();
            edit |= ui
                .add_enabled(selected.is_some(), Button::new("Edit"))
                .clicked();
        });
        if new || edit || delete {
            let alias = if new {
                String::new()
            } else {
                std::mem::take(&mut f.selected)
            };
            self.clear_form();
            self.form.alias = alias;
            self.form.editing = true;
            self.form.loaded = new;
            self.form.deleting = delete;
            if new && self.passwords {
                self.form.credential.target = Some(Target {
                    identity: String::new(),
                    protocol: Kind::Ssh.vault_name().into(),
                    server: String::new(),
                    port: 22,
                })
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_upgrade_and_backup() -> Result<()> {
        let d = tempfile::tempdir()?;
        let path = d.path().join("vault");
        let salt = random()?;
        let mut data = MAGIC.to_vec();
        data.extend(salt);
        let legacy = serde_json::json!({"old":{"Standard":{"username":"alice","password":"old example","private_key":"","public_key":""}}});
        let encrypted = seal(&derive("master", &salt)?, &data, &legacy)?;
        data.extend(encrypted);
        std::fs::write(&path, &data)?;
        let mut v = Vault::new(path.clone());
        v.unlock("master")?;
        assert_eq!(v.get("old", "")?.username, "alice");
        assert_eq!(std::fs::read(&path)?, data);
        let mut key = Credential::default();
        key.other_key = "synthetic key".into();
        v.save("other", key, None, "second")?;
        let backup = d.path().join("backup");
        v.export(&backup)?;
        assert!(v.export(&backup).is_err());
        let mut b = Vault::new(backup);
        b.unlock("master")?;
        assert_eq!(b.get("old", "")?.password, "old example");
        assert_eq!(b.get("other", "second")?.other_key, "synthetic key");
        assert!(b.clear_tab("invalid").is_err());
        b.clear_tab("master")?;
        assert!(b.get("old", "").is_err());
        assert!(b.get("other", "second").is_ok());
        Ok(())
    }
    #[test]
    fn a_list_of_logins_has_no_secrets() -> Result<()> {
        let d = tempfile::tempdir()?;
        let mut v = Vault::new(d.path().join("vault"));
        v.create("master")?;
        let mut c = Credential::default();
        c.username = "alex".into();
        for field in [&mut c.password, &mut c.private_key, &mut c.public_key] {
            *field = "SECRET".into()
        }
        c.other_key = "SECRET".into();
        v.save("open", c.clone(), None, "")?;
        v.save("closed", c, None, "SECRET")?;
        let mut p = Profile {
            host: "host.invalid".into(),
            ..Default::default()
        };
        let bound = v.session_password(&p, "SECRET")?;
        let text = serde_json::to_string(&v.list())?;
        assert!(!text.contains("SECRET"), "{text}");
        assert_eq!(text.matches("alex").count(), 1, "{text}");
        for name in ["open", "closed", &bound] {
            v.suits(name, &p)?
        }
        // OpenSSH would ask the jump host as well.
        p.jump = "gate.invalid".into();
        assert!(v.suits("open", &p).is_err());
        p.jump.clear();
        p.port = 2200;
        assert!(v.suits(&bound, &p).is_err());
        assert!(v.suits("missing", &p).is_err());
        p.kind = Kind::Telnet;
        assert!(v.suits("closed", &p).is_err());
        v.lock();
        assert!(v.list().is_empty() && v.suits("open", &p).is_err());
        Ok(())
    }
    #[test]
    fn target_and_protocol_filtering() -> Result<()> {
        let d = tempfile::tempdir()?;
        let mut v = Vault::new(d.path().join("vault"));
        v.create("master")?;
        let mut p = Profile {
            host: "host.invalid".into(),
            kind: Kind::Ssh,
            ..Default::default()
        };
        let name = v.session_password(&p, "synthetic")?;
        let mut c = Credential::default();
        c.private_key = "example".into();
        v.save("key", c, None, "")?;
        let mut token = Credential::default();
        token.other_key = "other".into();
        v.save("token", token, None, "")?;
        assert_eq!(v.choices(&p).len(), 2);
        let bound = v.get(&name, "")?;
        bound.check_for(&p)?;
        p.port = 2200;
        assert!(bound.check_for(&p).is_err());
        p.port = 22;
        p.host = "another.invalid".into();
        assert!(bound.check_for(&p).is_err());
        p.kind = Kind::Rdp;
        assert!(v.choices(&p).is_empty());
        assert!(v.get("key", "")?.check_for(&p).is_err());
        v.passwords = true;
        v.clear_tab("master")?;
        assert_eq!(v.aliases().len(), 2);
        Ok(())
    }
    #[test]
    fn scoped_s3_login_survives_a_vault_round_trip() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("vault");
        let mut vault = Vault::new(path.clone());
        vault.create("master")?;
        let profile = Profile {
            kind: Kind::AwsS3,
            user: "example access key".into(),
            host: "reports".into(),
            s3_endpoint: "https://store.example.org:443/s3/".into(),
            ..Profile::default()
        };
        let alias = vault.session_password(&profile, "example secret key")?;
        let bytes = std::fs::read(&path)?;
        assert!(bytes.starts_with(b"HARBORV2"));

        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct LegacyTarget {
            identity: String,
            protocol: String,
            server: String,
            port: u16,
        }
        let salt = bytes[8..24].try_into()?;
        let payload: serde_json::Value =
            open(&derive("master", &salt)?, &bytes[..24], &bytes[24..])?;
        let old: LegacyTarget =
            serde_json::from_value(payload[&alias]["Standard"]["target"].clone())?;
        assert_eq!(
            (old.protocol.as_str(), old.server.as_str(), old.port),
            ("AWS S3", "reports", 0)
        );
        assert!(!old.identity.is_empty());

        vault.lock();
        vault.unlock("master")?;
        assert_eq!(vault.choices(&profile)[0].0, alias);
        assert!(vault.get(&alias, "")?.check_for(&profile).is_ok());
        let changed = Profile {
            s3_endpoint: "https://other.example.org/s3".into(),
            ..profile
        };
        assert!(vault.choices(&changed).is_empty());
        assert!(vault.get(&alias, "")?.check_for(&changed).is_err());
        Ok(())
    }

    #[test]
    fn policy_requires_opt_in_for_passphrases() {
        let mut p = Policy::default();
        assert!(!p.store(false, false));
        assert!(p.store(true, false));
        p.mode = SaveMode::Always;
        assert!(p.store(false, false));
        assert!(!p.store(true, true));
        p.passphrases = true;
        assert!(p.store(false, true));
        p.mode = SaveMode::Never;
        assert!(!p.store(true, false));
        assert!(!p.store(true, true));
    }
}
