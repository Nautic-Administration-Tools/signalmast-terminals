//! The main window: menus, toolbar, status bar, the open tab and tool windows.
use super::*;

impl App {
    pub fn menus(&mut self, ui: &mut egui::Ui) {
        use commands::entry;
        egui::menu::bar(ui, |ui| {
            ui.menu_button("Session", |ui| {
                ui.menu_button("New", |ui| {
                    for k in Kind::ALL {
                        if ui.button(k.label()).clicked() {
                            self.new_session(k);
                            ui.close_menu()
                        }
                    }
                    let types = self.plugins.types();
                    if !types.is_empty() {
                        ui.separator();
                    }
                    for t in types {
                        if ui.button(&t.name).on_hover_text(&t.key).clicked() {
                            self.new_plugin_session(&t.key);
                            ui.close_menu()
                        }
                    }
                });
                entry(ui, self, Cmd::New(Kind::Local));
                entry(ui, self, Cmd::QuickConnect);
                entry(ui, self, Cmd::FindSession);
                ui.separator();
                entry(ui, self, Cmd::Import);
                entry(ui, self, Cmd::Putty);
                entry(ui, self, Cmd::SshConfig);
                entry(ui, self, Cmd::Recover);
                entry(ui, self, Cmd::Refresh);
            });
            ui.menu_button("Tab", |ui| {
                for c in [
                    Cmd::Duplicate,
                    Cmd::Reconnect,
                    Cmd::Rename,
                    Cmd::Detach,
                    Cmd::CloseTab,
                    Cmd::Reopen,
                ] {
                    entry(ui, self, c)
                }
                ui.separator();
                for c in [
                    Cmd::BrowseFiles,
                    Cmd::FindText,
                    Cmd::CopyOutput,
                    Cmd::SaveOutput,
                    Cmd::Break,
                ] {
                    entry(ui, self, c)
                }
            });
            ui.menu_button("View", |ui| {
                for c in [
                    Cmd::Home,
                    Cmd::Sidebar,
                    Cmd::Layout(1, 1),
                    Cmd::Layout(2, 2),
                    Cmd::Layout(2, 1),
                    Cmd::Layout(4, 2),
                    Cmd::MultiExec,
                ] {
                    entry(ui, self, c)
                }
                ui.separator();
                for c in [
                    Cmd::Fullscreen,
                    Cmd::ZoomIn,
                    Cmd::ZoomOut,
                    Cmd::ZoomReset,
                    Cmd::Settings(1),
                ] {
                    entry(ui, self, c)
                }
            });
            ui.menu_button("Tools", |ui| {
                for c in [
                    Cmd::Palette,
                    Cmd::Toolbox,
                    Cmd::Servers,
                    Cmd::Tunnels,
                    Cmd::Shared,
                    Cmd::Agent,
                    Cmd::Plugins,
                    Cmd::Vault,
                    Cmd::LockVault,
                    Cmd::Settings(0),
                ] {
                    entry(ui, self, c)
                }
            });
            ui.menu_button("Macros", |ui| self.macro_menu(ui));
            ui.menu_button("Help", |ui| {
                ui.label(appearance::bold(format!("Signalmast Terminals {VERSION}")));
                ui.weak("Part of Nautic Administration Tools");
                ui.weak("Free software, GPL version 3, no warranty");
                ui.separator();
                entry(ui, self, Cmd::Settings(3));
                entry(ui, self, Cmd::Palette);
                if ui.button("Project page and problems").clicked() {
                    let page = Profile {
                        kind: Kind::Browser,
                        host: PROJECT.into(),
                        ..Default::default()
                    };
                    if let Err(e) = shellopen::open(&page) {
                        self.error = e.to_string()
                    }
                    ui.close_menu()
                }
            });
        });
    }
    pub fn toolbar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if self.display.hide_toolbar {
            return;
        }
        let ids = chrome::order(&self.display.toolbar);
        // Labels go before buttons do when the window is narrow.
        let compact = self.display.compact || ids.len() as f32 * 61. > ui.available_width();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(1., 1.);
            for i in ids {
                let cmd = chrome::BUTTONS[i].2;
                let on = match cmd {
                    Cmd::MultiExec => self.multi.is_some(),
                    Cmd::Split => self.split_visible(),
                    _ => false,
                };
                if chrome::tool(ui, i, compact, on) {
                    self.run(cmd, ctx)
                }
            }
        });
        ui.add_space(2.);
    }
    pub fn status(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            // On Linux a native remote desktop would cover a toast.
            if !cfg!(windows) && matches!(self.front().map(|t| &t.term), Some(View::Desktop(_))) {
                self.toasts.inline(ui)
            }
            ui.horizontal(|ui| {
                ui.set_height(22.);
                ui.style_mut().override_text_style = Some(egui::TextStyle::Small);
                ui.spacing_mut().interact_size.y = 18.;
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.weak(format!("Signalmast Terminals {VERSION}"));
                    if self.vault.is_unlocked() {
                        if ui
                            .button("Lock vault")
                            .on_hover_text("The vault is open")
                            .clicked()
                        {
                            self.run(Cmd::LockVault, ctx)
                        }
                    } else {
                        ui.weak("Vault locked");
                    }
                    self.x11_status(ui);
                    if self.refresh.is_some() {
                        ui.weak("Loading sessions…");
                    }
                    let active = self.servers.active();
                    if !active.is_empty()
                        && ui
                            .button(format!("Sharing files: {active}"))
                            .on_hover_text("Show the servers")
                            .clicked()
                    {
                        self.run(Cmd::Servers, ctx)
                    }
                    if self.on_shared_list() {
                        let text = if self.read_only() {
                            "Shared list, view only"
                        } else {
                            "Shared list"
                        };
                        if ui
                            .button(text)
                            .on_hover_text("Show who has access and what changed")
                            .clicked()
                        {
                            self.run(Cmd::Shared, ctx)
                        }
                    }
                    if self.sync.running() {
                        ui.label("Saving sessions…");
                    }
                    if self.recording.is_some()
                        && ui
                            .button(
                                RichText::new("Recording input. Stop")
                                    .color(ui.visuals().error_fg_color),
                            )
                            .clicked()
                    {
                        self.toggle_recording()
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        if self.asker.is_some() {
                            if ui.button("Show").clicked() {
                                self.raise(self.asker)
                            }
                            ui.colored_label(
                                ui.visuals().warn_fg_color,
                                "A question is open in another window.",
                            );
                            return;
                        }
                        let text = match self.front() {
                            Some(t) if t.profile.host.is_empty() => {
                                t.profile.kind.label().to_owned()
                            }
                            Some(t) => format!("{}   {}", t.profile.kind.label(), t.profile.host),
                            None => format!(
                                "{} sessions   {} open tabs",
                                self.profiles.len(),
                                self.strip_order().len() + self.apart().len()
                            ),
                        };
                        ui.add(egui::Label::new(RichText::new(text).weak()).truncate());
                    });
                });
            });
        });
    }
    /// Says that graphical programs work in the terminal in front, and lists their windows.
    pub fn x11_status(&self, ui: &mut egui::Ui) {
        let Some(d) = self.front().and_then(|t| t.x11.as_ref()) else {
            return;
        };
        if d.ended() {
            ui.weak("X11 stopped");
            return;
        }
        let windows = d.windows();
        let text = match windows.len() {
            0 => "X11 ready".into(),
            1 => "X11: 1 window".into(),
            n => format!("X11: {n} windows"),
        };
        ui.menu_button(text, |ui| {
            ui.set_max_width(320.);
            if windows.is_empty() {
                ui.label("Start a graphical program in this terminal. Its windows open here.");
            }
            for (id, name) in &windows {
                ui.horizontal(|ui| {
                    if ui.small_button("Close").clicked() {
                        d.close(*id);
                        ui.close_menu()
                    }
                    let show = egui::Button::new(name).truncate();
                    if ui.add(show).on_hover_text("Show this window").clicked() {
                        d.activate(*id);
                        ui.close_menu()
                    }
                });
            }
        })
        .response
        .on_hover_text("Graphical programs of this server");
        // Windows come and go without output in the terminal.
        ui.ctx().request_repaint_after(Duration::from_secs(1))
    }
    pub fn content(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame, enabled: bool) {
        let ctx = ui.ctx().clone();
        let menu = menu_open(&ctx);
        let floating = self.tool_open() || self.plugins.floating();
        let covered = !enabled || floating || menu;
        let front = self.front_id();
        // On Windows a remote desktop makes room for menus and windows instead of hiding.
        let hidden = covered && !cfg!(windows);
        for t in &mut self.tabs {
            if t.window.is_none() && (hidden || Some(t.id) != front) {
                if let View::Desktop(d) = &mut t.term {
                    d.hide()
                }
            }
        }
        // Keys go to the terminal in front, unless something else has the focus.
        let idle = !floating && ctx.memory(|m| m.focused().is_none());
        // An open menu keeps the keyboard. The request to focus a tab waits until it is gone.
        let listens = enabled && !menu;
        if listens && self.refocus {
            if let Some(d) = self.desktop() {
                d.focus()
            }
        }
        let focus = front.filter(|_| listens && (std::mem::take(&mut self.refocus) || idle));
        if menu && self.refocus {
            ctx.request_repaint_after(Duration::from_millis(100))
        }
        if front.is_none() {
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(8, 0))
                .show(ui, |ui| self.landing(ui));
            return;
        };
        let shell = self.front().is_some_and(Tab::shell);
        if shell && self.multi.is_some() {
            return self.multi_view(ui, focus);
        }
        if self.split_visible() {
            return self.split_view(ui, enabled, focus);
        }
        let i = self.active;
        // A native desktop would cover anything that floats above it.
        let native = frame.window_handle().ok().map(|h| h.as_raw());
        self.single(
            ui,
            native.filter(|_| !hidden),
            i,
            focus.is_some(),
            listens,
            enabled,
        )
    }
    /// One tab that fills the view. `native` is the window that `ui` belongs to. Without it a
    /// native desktop stays hidden.
    pub fn single(
        &mut self,
        ui: &mut egui::Ui,
        native: Option<RawWindowHandle>,
        i: usize,
        focus: bool,
        listens: bool,
        enabled: bool,
    ) {
        let ctx = ui.ctx().clone();
        let (id, shell) = (self.tabs[i].id, self.tabs[i].shell());
        let mut again = false;
        let mut close = false;
        let ended = self.tabs[i].ended.is_some();
        // These views offer to reconnect themselves and keep the last picture or folder.
        let own = match &self.tabs[i].term {
            View::Files(b) => b.can_reconnect(),
            View::Vnc(_) | View::Desktop(_) | View::Screen(_) => true,
            View::Shell(_) => false,
        };
        if ended && !own {
            egui::TopBottomPanel::bottom("ended")
                .frame(
                    egui::Frame::new()
                        .fill(ui.visuals().panel_fill)
                        .inner_margin(egui::Margin::symmetric(12, 6)),
                )
                .show_inside(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(if shell {
                            "Session ended. Press Enter to reconnect."
                        } else {
                            "Connection ended."
                        });
                        again = appearance::primary(ui, "Reconnect").clicked();
                        close = ui.button("Close tab").clicked();
                    });
                });
        }
        match &self.tabs[i].term {
            View::Shell(_) => {
                let take = ended && {
                    let mine = ctx.memory(|m| m.focused()) == self.tabs[i].widget;
                    mine && split::restart_key(ui, &self.tabs[i])
                };
                again |= take;
                let tab = &mut self.tabs[i];
                let View::Shell(t) = &mut tab.term else {
                    unreachable!()
                };
                if listens && !ended && !focus {
                    t.show(ui)
                } else {
                    let r = t.pane(ui, false);
                    tab.widget = Some(r.id);
                    if focus {
                        r.request_focus()
                    } else if listens && r.has_focus() && !r.gained_focus() {
                        t.keyboard(ui)
                    }
                }
            }
            View::Files(_) | View::Vnc(_) | View::Desktop(_) | View::Screen(_) => {
                match &mut self.tabs[i].term {
                    View::Files(b) => b.show(ui),
                    // These read the keyboard or cover the window, so they wait for dialogs.
                    View::Vnc(v) if enabled => v.show(ui),
                    View::Screen(d) if enabled => d.show(ui),
                    View::Desktop(d) => {
                        if let Some(native) = native {
                            d.show_in(ui, native, listens)
                        }
                    }
                    _ => {}
                }
            }
        }
        if again {
            self.reconnect(id)
        } else if close {
            self.close(vec![id])
        }
    }
    fn tool_open(&self) -> bool {
        self.toolbox.open
            || self.servers.open
            || self.tunnels
            || self.sharing.open
            || self.agent.open
    }
    /// Escape closes a tool window, unless a terminal or a field uses the key.
    pub fn tool_windows(&mut self, ctx: &egui::Context) {
        let toolbox = self.toolbox.open;
        let servers = self.servers.open;
        if (self.tool_open() || self.plugins.open)
            && !self.modal()
            && ctx.memory(|m| m.focused().is_none())
            && dialogs::escape(ctx)
        {
            if self.plugins.open {
                self.plugins.open = false
            } else if self.sharing.open {
                self.sharing.open = false
            } else if self.agent.open {
                self.agent.open = false
            } else if self.tunnels {
                self.tunnels = false
            } else if servers {
                self.servers.open = false
            } else {
                self.toolbox.open = false
            }
        }
        if toolbox {
            // Also called when it just closed, so it can stop its work.
            self.toolbox.show(ctx)
        }
        if servers {
            if self.servers.show(ctx) {
                self.pick(picker::Pick::ShareFolder, ctx)
            }
            let active = self.servers.active();
            if !self.servers.open && !active.is_empty() {
                self.notice =
                    format!("Still sharing files over {active}. Open Tools, Servers to stop.")
            }
        } else {
            self.servers.poll()
        }
        if self.tunnels {
            self.tunnel_manager(ctx)
        }
        self.sharing_window(ctx);
        self.agent_window(ctx);
        self.plugin_windows(ctx)
    }
}
