//! The file browser beside a terminal, and how it follows the folder of the shell.
use super::*;
use appearance::accent;

const BASH: &str = r#"PROMPT_COMMAND='printf "\e]7;file://%s%s\e\\" "$HOSTNAME" "$PWD"'"#;
const ZSH: &str = r#"precmd() { printf "\e]7;file://%s%s\e\\" "$HOST" "$PWD" }"#;

/// The folder name comes from the server. Accept only a plain absolute path.
fn usable(folder: String) -> Option<String> {
    (folder.starts_with('/') && folder.len() <= 4096 && !folder.chars().any(char::is_control))
        .then_some(folder)
}
pub fn profile(p: &Profile) -> Profile {
    let mut p = p.clone();
    p.name = format!("Files · {}", workspace::short(&p));
    p.kind = Kind::Sftp;
    p
}
impl App {
    /// Open the files of a saved session in a tab of its own.
    pub fn files(&mut self, p: Profile) {
        self.launch(profile(&p))
    }
    /// Show the files of the server in front beside its terminal.
    pub fn browse_files(&mut self) {
        let Some(t) = self.front() else { return };
        let (id, p) = (t.id, profile(&t.profile));
        if self.tabs.iter().any(|t| t.owner == Some(id)) {
            self.show_side(Side::Files);
            return;
        }
        self.start(
            p,
            Place {
                owner: Some(id),
                ..Default::default()
            },
        )
    }
    fn terminal_folder(&self, owner: Option<u64>) -> Option<String> {
        let i = self.index_of(owner?)?;
        match &self.tabs[i].term {
            View::Shell(t) => t.folder().and_then(usable),
            _ => None,
        }
    }
    pub fn docked_files(&mut self, ui: &mut egui::Ui, i: usize, enabled: bool) {
        let owner = self.tabs[i].owner;
        let folder = self.terminal_folder(owner);
        let id = self.tabs[i].id;
        let mut close = false;
        let mut release = false;
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                close = ui
                    .small_button("Close")
                    .on_hover_text("Close this file connection")
                    .clicked();
                release = ui
                    .small_button("Open in tab")
                    .on_hover_text("Move the files to a tab of their own")
                    .clicked();
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let name = self.tabs[i].label();
                    ui.add(egui::Label::new(appearance::bold(&name)).truncate())
                        .on_hover_text(sftp::Browser::current(match &self.tabs[i].term {
                            View::Files(b) => b,
                            _ => return,
                        }));
                });
            });
        });
        if owner.is_some() {
            let tab = &mut self.tabs[i];
            ui.horizontal_wrapped(|ui| {
                let go = ui
                    .add_enabled(
                        folder.is_some(),
                        egui::Button::new("Go to terminal folder").small(),
                    )
                    .on_hover_text(folder.as_deref().unwrap_or_default())
                    .on_disabled_hover_text("The shell has not reported its folder yet")
                    .clicked();
                let follow = ui
                    .checkbox(&mut tab.follow, "Follow")
                    .on_hover_text("Open the folder of the terminal each time it changes")
                    .changed();
                if let (View::Files(b), Some(f)) = (&mut tab.term, &folder) {
                    if go || tab.follow && (follow || tab.followed != *f) {
                        b.go_to(f);
                        tab.followed = f.clone()
                    }
                }
            });
            if folder.is_none() && (self.tabs[i].follow || !self.local.hints_seen) {
                egui::CollapsingHeader::new(RichText::new("Let the shell report its folder").small())
                    .id_salt("folder hint")
                    .default_open(self.tabs[i].follow)
                    .show(ui, |ui| {
                        ui.small("Run the line for your shell on the server. Add it to the file named here to keep it.");
                        for (file, line) in [("~/.bashrc", BASH), ("~/.zshrc", ZSH)] {
                            ui.horizontal(|ui| {
                                if ui.small_button("Copy").clicked() {
                                    ui.ctx().copy_text(line.into());
                                    self.notice = format!("Copied the line for {file}")
                                }
                                ui.label(RichText::new(file).monospace().color(accent(ui)))
                                    .on_hover_text(line);
                            });
                        }
                    });
            }
        }
        let mut again = false;
        let own = matches!(&self.tabs[i].term, View::Files(b) if b.can_reconnect());
        if self.tabs[i].ended.is_some() && !own {
            ui.horizontal(|ui| {
                ui.weak("File connection ended");
                again = ui.button("Reconnect").clicked()
            });
        }
        if let View::Files(b) = &mut self.tabs[i].term {
            if !enabled {
                ui.disable()
            }
            b.show(ui)
        }
        if again {
            self.reconnect(id)
        } else if release {
            self.tabs[i].owner = None;
            if self.here.is_none() {
                self.dock = None;
                self.side = Side::Sessions
            }
            self.activate(i)
        } else if close {
            if self.tabs[i].unsaved().is_empty() && !self.tabs[i].transfers() {
                self.close_now(&[id]);
                if self.here.is_none() {
                    self.side = Side::Sessions
                }
            } else {
                self.close(vec![id])
            }
        }
    }
}
#[test]
fn only_plain_folders_from_the_server_are_followed() {
    assert_eq!(usable("/srv/www".into()).as_deref(), Some("/srv/www"));
    for bad in ["", "srv", "/a\nb", "/a\x1b[0m"] {
        assert!(usable(bad.into()).is_none())
    }
    assert!(usable(format!("/{}", "a".repeat(5000))).is_none());
}
