//! Settings window.
use super::*;
use appearance::{bold, primary};

fn section(ui: &mut egui::Ui, text: &str) {
    ui.add_space(8.);
    ui.label(bold(text));
}
fn terminal_page(ui: &mut egui::Ui, d: &mut appearance::Display) -> bool {
    let mut browse = false;
    section(ui, "Text and colors");
    ui.horizontal(|ui| {
        ui.label("Font size");
        ui.add(
            egui::Slider::new(&mut d.font, 7..=40).custom_formatter(|n, _| {
                if n < 8. {
                    "Default".into()
                } else {
                    format!("{n:.0} pt")
                }
            }),
        );
    });
    ui.weak("A font size set in a session takes priority.");
    let schemes = terminal::SCHEMES;
    let first = schemes.first().copied().unwrap_or_default();
    let p = &mut d.terminal;
    ui.horizontal(|ui| {
        let label = ui.label("Color scheme").id;
        let shown = if p.scheme.is_empty() {
            first.to_owned()
        } else {
            p.scheme.clone()
        };
        egui::ComboBox::from_id_salt("scheme")
            .selected_text(shown)
            .show_ui(ui, |ui| {
                for name in schemes {
                    let on = p.scheme == *name || p.scheme.is_empty() && *name == first;
                    if ui.selectable_label(on, *name).clicked() {
                        p.scheme = (*name).into()
                    }
                }
            })
            .response
            .labelled_by(label);
    });
    ui.checkbox(
        &mut p.highlight,
        "Color errors, warnings and addresses in plain output",
    );
    section(ui, "Copy and paste");
    ui.checkbox(&mut p.copy_on_select, "Copy text when it is selected");
    ui.checkbox(
        &mut p.right_click_paste,
        "Paste with the right mouse button",
    )
    .on_hover_text("Ctrl or Shift with a right click opens the menu");
    ui.checkbox(
        &mut p.confirm_multiline_paste,
        "Ask before pasting more than one line",
    );
    section(ui, "History");
    ui.horizontal(|ui| {
        let label = ui.label("Lines to keep").id;
        ui.add(
            egui::DragValue::new(&mut p.scrollback)
                .range(100..=100_000)
                .speed(100),
        )
        .labelled_by(label);
    });
    ui.horizontal(|ui| {
        let label = ui.label("Log folder").id;
        browse = ui.button("Browse…").clicked();
        if !p.log_folder.is_empty() && ui.button("Turn off").clicked() {
            p.log_folder.clear()
        }
        ui.add(
            egui::TextEdit::singleline(&mut p.log_folder)
                .hint_text("Off. Choose a folder to log terminal output")
                .desired_width(f32::INFINITY),
        )
        .labelled_by(label);
    });
    ui.weak("Logs are plain text and can contain secrets that a server prints.");
    browse
}
fn display_page(ui: &mut egui::Ui, d: &mut appearance::Display) {
    section(ui, "Theme");
    ui.horizontal(|ui| {
        ui.radio_value(&mut d.dark, false, "Classic light");
        ui.radio_value(&mut d.dark, true, "Signalmast dark");
    });
    section(ui, "Sessions");
    ui.checkbox(&mut d.single_click, "Connect with a single click");
    ui.weak("Off: one click selects and a double-click connects.");
    ui.checkbox(
        &mut d.sftp_sidebar,
        "Show files beside every new SSH terminal",
    );
    ui.weak("This logs in to the server a second time, so it can ask for the password again.");
    section(ui, "Graphical programs over SSH (X11)");
    if x11::built_in() {
        ui.horizontal(|ui| {
            ui.radio_value(&mut d.x11_external, false, "Automatic (built in)");
            ui.radio_value(&mut d.x11_external, true, "Another X server");
        });
        if d.x11_external {
            ui.weak("Start VcXsrv, Xming or another X server first. DISPLAY says which one.");
        } else {
            ui.checkbox(
                &mut d.x11_primary,
                "Copy text to the clipboard when it is selected",
            );
        }
    } else {
        ui.weak("Uses the X server of this computer.");
    }
    ui.weak("Turn on Forward X11 in an SSH session to use it.");
    section(ui, "Toolbar");
    ui.checkbox(&mut d.compact, "Show icons only");
    ui.checkbox(&mut d.hide_toolbar, "Hide toolbar");
    section(ui, "Session recovery");
    ui.checkbox(
        &mut d.remember,
        "Remember recent sessions and open tabs between runs",
    );
    ui.weak("Turning this off clears the history on this device.");
}
impl App {
    pub fn settings_page(&mut self, page: usize) {
        self.page = page;
        self.draft = self.display.clone();
        self.config = Some(self.settings.clone())
    }
    /// Use new preferences now, also in open terminals.
    pub fn adopt(&mut self, next: appearance::Display, ctx: &egui::Context) {
        let old = std::mem::replace(&mut self.display, next);
        if old.remember != self.display.remember {
            if self.display.remember {
                self.remember_tabs();
                self.remember_recent()
            } else {
                self.forget_tabs();
                self.local.recent.clear();
                self.save_local()
            }
        }
        let font = old.font != self.display.font;
        for t in &mut self.tabs {
            if let View::Shell(term) = &mut t.term {
                term.configure(&self.display.terminal);
                if font && t.profile.terminal_font <= 0. {
                    term.font_size = match self.display.font {
                        0..8 => 14.,
                        n => n.min(40) as f32,
                    }
                }
            }
        }
        self.display.apply(ctx)
    }
    fn storage_page(&mut self, ui: &mut egui::Ui, cfg: &mut catalog::Settings) -> bool {
        let mut done = false;
        section(ui, "Server catalog");
        ui.label("Absolute path to sessions.json or an HTTP(S) URL");
        ui.add(egui::TextEdit::singleline(&mut cfg.source).desired_width(f32::INFINITY));
        ui.weak("Refreshes every 15 minutes. A new local path starts an empty tree.");
        section(ui, "Personal vault");
        ui.label("Absolute path to the encrypted file");
        ui.add(egui::TextEdit::singleline(&mut cfg.vault).desired_width(f32::INFINITY));
        ui.weak("Changing paths switches files. Copy existing files first to move them.");
        ui.add_space(8.);
        ui.horizontal(|ui| {
            let mut result = self.checked(cfg);
            let waiting = self.sync.checking();
            let apply = ui
                .add_enabled_ui(!waiting, |ui| primary(ui, "Apply"))
                .inner
                .clicked();
            if waiting {
                ui.spinner();
                ui.label("Reading the catalog…");
            }
            if apply {
                self.error.clear();
                if self.sync.dirty() {
                    self.error = "Your last changes to the sessions are not saved yet. Save or \
                                  discard them first."
                        .into()
                } else if let Err(e) = cfg.check() {
                    result = Some(Err(e))
                } else if catalog::remote(&cfg.source) {
                    self.check_source(cfg)
                } else {
                    result = Some(catalog::Snapshot::read(&cfg.source))
                }
            }
            match result.map(|r| r.and_then(|s| cfg.save().map(|()| s))) {
                None => {}
                Some(Ok(s)) => {
                    self.refresh = None;
                    self.settings = cfg.clone();
                    self.adopt_snapshot(s);
                    self.last = Some(std::time::Instant::now());
                    self.vault = vault::Vault::new(cfg.vault.clone().into());
                    self.error.clear();
                    done = true
                }
                Some(Err(e)) => {
                    self.error = format!("Could not use these locations: {}", team::explain(&e))
                }
            }
            if ui.button("Cancel").clicked() {
                done = true
            }
        });
        done
    }
    pub fn preferences(&mut self, ctx: &egui::Context) {
        if let Some(mut cfg) = self.config.take() {
            let mut done = false;
            let mut open = self.manager || !dialogs::escape(ctx);
            dialogs::window("Signalmast settings", 560.)
                .open(&mut open)
                .show(ctx, |ui| {
                    ui.set_width((ctx.screen_rect().width() - 80.).min(560.));
                    ui.horizontal_wrapped(|ui| {
                        for (id, name) in [
                            "Storage and sharing",
                            "Display",
                            "Terminal",
                            "Shortcuts",
                            "Toolbar",
                        ]
                        .iter()
                        .enumerate()
                        {
                            ui.selectable_value(&mut self.page, id, *name);
                        }
                    });
                    ui.separator();
                    if self.page == 0 {
                        dialogs::scroll(ui, 60., |ui| {
                            done = self.storage_page(ui, &mut cfg);
                            self.problem(ui)
                        });
                        return;
                    }
                    let mut browse = false;
                    dialogs::scroll(ui, 130., |ui| match self.page {
                        1 => display_page(ui, &mut self.draft),
                        2 => browse = terminal_page(ui, &mut self.draft),
                        4 => chrome::customize(ui, &mut self.draft.toolbar),
                        _ => commands::shortcuts(ui),
                    });
                    if browse {
                        self.pick(picker::Pick::LogFolder, ctx)
                    }
                    ui.add_space(8.);
                    ui.horizontal(|ui| {
                        if self.page != 3 && primary(ui, "Apply preferences").clicked() {
                            let folder = self.draft.terminal.log_folder.trim().to_owned();
                            if !folder.is_empty() && !std::path::Path::new(&folder).is_dir() {
                                self.error =
                                    "The log folder does not exist. Choose another one.".into();
                                return;
                            }
                            self.draft.terminal.log_folder = folder;
                            match self.draft.save() {
                                Ok(()) => {
                                    self.error.clear();
                                    self.adopt(self.draft.clone(), ctx);
                                    done = true
                                }
                                Err(e) => self.error = format!("Could not save settings: {e}"),
                            }
                        }
                        if ui.button("Close").clicked() {
                            done = true
                        }
                    });
                    self.problem(ui);
                });
            if !done && open {
                self.config = Some(cfg)
            } else {
                self.stop_check();
                self.error.clear()
            }
        }
        if self.manager {
            self.vault_dialog(ctx);
        }
        self.pending_window(ctx)
    }
}
