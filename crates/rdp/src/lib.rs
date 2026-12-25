//! Native RDP surfaces stay on the eframe event thread. Vault credentials are one-shot.
use crate::protocol::{command, Profile};
use anyhow::{bail, Result};
use eframe::egui;
use raw_window_handle::RawWindowHandle;
use signalmast_core::{protocol, wake};
#[cfg(target_os = "linux")]
use signalmast_terminal as terminal;

#[cfg(windows)]
#[path = "native/windows.rs"]
mod native;
#[cfg(target_os = "linux")]
#[path = "native/linux.rs"]
mod native;
#[cfg(not(any(windows, target_os = "linux")))]
#[path = "native/other.rs"]
mod native;

#[derive(Clone, Debug, PartialEq)]
enum State {
    Connecting,
    Connected,
    /// The connection dropped and the client is trying again by itself.
    Retrying,
    Ended(String),
}

pub struct Rdp {
    password: Option<zeroize::Zeroizing<String>>,
    /// The vault or prompt supplied a password. It is gone after the first connection.
    one_shot: bool,
    profile: Profile,
    host: Option<native::Host>,
    /// Why there is no connection now.
    message: Option<String>,
    failed: bool,
    visible: bool,
    bounds: [i32; 4],
    /// The same area in points, to find menus and dialogs that overlap it.
    area: egui::Rect,
    /// Parts of the native window that are cut out for them, in pixels.
    holes: Vec<[i32; 4]>,
    /// The remote desktop gets the keyboard whenever this tab can use it.
    keyboard: bool,
    /// Typed after a failed login. It is used once.
    retry: zeroize::Zeroizing<String>,
}
impl Rdp {
    pub fn new(p: &Profile) -> Self {
        Self {
            password: None,
            one_shot: false,
            profile: p.clone(),
            host: None,
            message: None,
            failed: false,
            visible: false,
            bounds: [0; 4],
            area: egui::Rect::NOTHING,
            holes: Vec::new(),
            keyboard: false,
            retry: Default::default(),
        }
    }
    pub fn with_password(p: &Profile, password: zeroize::Zeroizing<String>) -> Self {
        Self {
            password: Some(password),
            one_shot: true,
            ..Self::new(p)
        }
    }
    pub fn hide(&mut self) {
        if self.visible {
            if let Some(h) = &mut self.host {
                h.hide()
            }
            // The window is whole again. The next frame has to cut out what is still open.
            self.holes.clear();
            self.visible = false
        }
    }
    /// Give the keyboard to the remote desktop, now or as soon as it can take it.
    pub fn focus(&mut self) {
        self.keyboard = true
    }
    /// Keep the connection while no window shows it. Call this before the native window that
    /// shows it closes. The next `show_in` moves it to the new window. After an error everything
    /// is still in place, and closing that window would end the connection.
    pub fn park(&mut self) -> Result<()> {
        if let Some(h) = &mut self.host {
            h.park()?
        }
        // The window is whole again, as in `hide`.
        self.holes.clear();
        self.visible = false;
        Ok(())
    }
    /// Call this when the frame is complete. Menus, dialogs and hints that overlap the native
    /// window are cut out of it, so the remote desktop stays visible around them.
    pub fn cut(&mut self, ctx: &egui::Context) {
        if !self.visible {
            return;
        }
        let holes = holes(ctx, self.area);
        if holes != self.holes {
            if let Some(h) = &mut self.host {
                h.cut(&holes)
            }
            self.holes = holes;
            ctx.request_repaint()
        }
    }
    /// True after the connection ended or failed. The tab can then close without a question.
    #[allow(dead_code)]
    pub fn exited(&mut self) -> bool {
        self.poll();
        self.host.is_none() && self.message.is_some()
    }
    fn poll(&mut self) -> Option<State> {
        let state = self.host.as_mut()?.state();
        if let State::Ended(reason) = &state {
            self.stop(reason.clone(), true);
        }
        Some(state)
    }
    fn stop(&mut self, message: String, failed: bool) {
        self.close();
        self.password = None;
        self.message = Some(message);
        self.failed = failed;
    }
    fn close(&mut self) {
        self.host = None;
        self.visible = false;
        self.holes.clear();
    }
    fn again(&mut self) {
        self.close();
        self.keyboard = true;
        self.message = None;
        if self.one_shot && self.password.is_none() {
            self.message = Some("Enter the password to connect again.".into());
            self.failed = false
        }
    }
    fn external(&mut self) {
        let result = command(&self.profile).and_then(|(exe, args)| {
            let mut child = std::process::Command::new(exe).args(args).spawn()?;
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            Ok(())
        });
        match result {
            Ok(()) => self.stop("Opened in a separate window.".into(), false),
            Err(e) => self.stop(format!("{e:#}"), true),
        }
    }
    fn reconnect_help(&self) -> &'static str {
        if self.one_shot {
            "Signalmast uses a password once and does not keep it. To use the saved login, open the session again from the list."
        } else {
            "Reconnect starts a new connection and can ask for your password."
        }
    }
    fn toolbar(&mut self, ui: &mut egui::Ui, state: Option<State>) {
        // A tooltip would cover the remote desktop. The hint replaces the status text instead.
        let mut hint = None;
        ui.horizontal_wrapped(|ui| {
            ui.strong(&self.profile.host);
            if self.host.is_some() {
                #[cfg(windows)]
                {
                    let full = ui.add_enabled(
                        state == Some(State::Connected),
                        egui::Button::new("Full screen"),
                    );
                    if full.clicked() {
                        if let Some(host) = &mut self.host {
                            // The control refuses this only while it is still connecting.
                            let _ = host.full_screen();
                            self.keyboard = true;
                        }
                    }
                    if full.hovered() {
                        hint = Some("Press Ctrl+Alt+Break to leave full screen.");
                    }
                }
                let end = ui.button("Disconnect");
                if end.clicked() {
                    self.stop(
                        "You disconnected. Programs keep running on the server.".into(),
                        false,
                    );
                }
                if end.hovered() {
                    hint = Some("Close the connection. Your programs keep running on the server.");
                }
            }
            // A closed session shows this button below its reason.
            if self.host.is_some() {
                let again = ui.button("Reconnect");
                if again.clicked() {
                    self.again();
                }
                if again.hovered() {
                    hint = Some(self.reconnect_help());
                }
            }
            let external = ui.button("External client");
            if external.clicked() {
                self.external();
            }
            if external.hovered() {
                hint = Some("Open this session in a separate window instead.");
            }
            ui.weak(hint.unwrap_or(match state {
                Some(State::Connecting) => "Connecting…",
                Some(State::Retrying) => "Connection lost. Reconnecting…",
                Some(State::Connected) if self.keyboard => {
                    "Connected. Ctrl+Alt+Left arrow returns the keyboard to Signalmast."
                }
                Some(State::Connected) => "Connected",
                _ => "",
            }));
        });
    }
    /// Show the remote desktop in the native window `parent`, which `ui` belongs to. A running
    /// connection moves there from the window that showed it before. While `enabled` is false,
    /// clicks and keys go to Signalmast.
    pub fn show_in(&mut self, ui: &mut egui::Ui, parent: RawWindowHandle, enabled: bool) {
        let state = self.poll().filter(|s| !matches!(s, State::Ended(_)));
        self.toolbar(ui, state.clone());
        let r = ui.available_rect_before_wrap();
        let scale = ui.ctx().pixels_per_point();
        if r.width() < 50. || r.height() < 50. {
            self.hide();
            return;
        }
        let mut b = [r.min.x, r.min.y, r.width(), r.height()].map(|n| (n * scale).round() as i32);
        #[cfg(target_os = "linux")]
        let show_console = self
            .host
            .as_ref()
            .map_or(self.password.is_none(), |h| h.console.is_some());
        #[cfg(not(target_os = "linux"))]
        let show_console = false;
        if show_console {
            b[3] = (b[3] - (120. * scale) as i32).max(1);
        }
        if self.host.is_none() && self.message.is_none() {
            let password = self.password.take();
            let result = crate::protocol::validate(&self.profile).and_then(|()| {
                native::Host::new(
                    parent,
                    &self.profile,
                    b,
                    password.as_ref().map(|s| s.as_str()),
                    ui.ctx(),
                )
            });
            match result {
                Ok(h) => self.host = Some(h),
                Err(e) => self.stop(format!("{e:#}"), true),
            }
        }
        if let Some(message) = self.message.clone() {
            self.ended(ui, &message, enabled);
        }
        self.area = egui::Rect::from_min_size(r.min, egui::vec2(r.width(), b[3] as f32 / scale));
        if let Some(h) = &mut self.host {
            if h.attach(parent) || !self.visible || b != self.bounds {
                h.place(b);
                self.visible = true;
                self.bounds = b;
            }
            h.enable(enabled);
            let has = h.focused();
            if has && !self.keyboard && enabled {
                // The user clicked in the remote desktop.
                ui.memory_mut(|m| {
                    if let Some(id) = m.focused() {
                        m.surrender_focus(id)
                    }
                });
                self.keyboard = true;
            }
            // egui only sees clicks that are not meant for the remote desktop.
            let elsewhere = h.released()
                || ui.memory(|m| m.focused().is_some())
                || ui.input(|i| i.pointer.any_pressed());
            if elsewhere {
                self.keyboard = false
            }
            if has && !(enabled && self.keyboard) {
                h.release()
            } else if !has && enabled && self.keyboard {
                h.focus()
            }
            if h.settle() {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(300));
            }
            ui.allocate_space(self.area.size());
            #[cfg(target_os = "linux")]
            if let Some(console) = &mut h.console {
                console.show(ui);
            }
        }
    }
    fn ended(&mut self, ui: &mut egui::Ui, message: &str, enabled: bool) {
        ui.vertical_centered(|ui| {
            ui.set_max_width(520.);
            ui.add_space((ui.available_height() * 0.25).min(140.));
            ui.heading(if self.failed {
                "Remote desktop disconnected"
            } else {
                "Not connected"
            });
            ui.add_space(6.);
            ui.label(message);
            ui.add_space(6.);
            let mut connect = false;
            if self.one_shot && !self.profile.user.is_empty() {
                let label = ui.label(format!("Password for {}", self.profile.user));
                let mut field = egui::TextEdit::singleline(&mut *self.retry)
                    .password(true)
                    .desired_width(260.)
                    .show(ui);
                field.state.clear_undoer();
                let r = field.response.labelled_by(label.id);
                if std::mem::take(&mut self.keyboard) && enabled {
                    r.request_focus()
                }
                connect = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                ui.add_space(6.);
            }
            let ready = !self.one_shot || self.profile.user.is_empty() || !self.retry.is_empty();
            connect |= ui
                .add_enabled(ready, egui::Button::new("Reconnect"))
                .clicked();
            if connect && ready {
                let typed = std::mem::take(&mut self.retry);
                self.password = Some(typed).filter(|p| !p.is_empty());
                self.keyboard = true;
                self.message = None;
                ui.ctx().request_repaint();
            }
            ui.add_space(6.);
            ui.weak(self.reconnect_help());
        });
    }
}
/// Everything egui draws above the page, inside `area`. In pixels relative to `area`.
fn holes(ctx: &egui::Context, area: egui::Rect) -> Vec<[i32; 4]> {
    let scale = ctx.pixels_per_point();
    let mut found: Vec<_> = ctx.memory(|m| {
        m.areas()
            .visible_layer_ids()
            .into_iter()
            .filter(|l| l.order > egui::Order::Background)
            .filter_map(|l| m.area_rect(l.id))
            // Room for the shadow.
            .map(|r| r.expand(3.).intersect(area))
            .filter(|r| r.is_positive())
            .map(|r| {
                let r = r.translate(-area.min.to_vec2());
                [
                    (r.min.x * scale).floor() as i32,
                    (r.min.y * scale).floor() as i32,
                    (r.max.x * scale).ceil() as i32,
                    (r.max.y * scale).ceil() as i32,
                ]
            })
            .collect()
    });
    found.sort_unstable();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_menu_is_cut_out_again_after_the_tab_was_hidden() {
        let mut d = Rdp::new(&Profile::default());
        d.visible = true;
        d.holes = vec![[0, 0, 10, 10]];
        d.hide();
        assert!(d.holes.is_empty());
    }
    #[test]
    fn the_password_is_gone_after_a_connection_ends() {
        let mut rdp = Rdp::with_password(
            &Profile::default(),
            zeroize::Zeroizing::new("test-only".into()),
        );
        assert!(!rdp.exited());
        rdp.stop("Server closed the session".into(), true);
        assert!(rdp.exited() && rdp.password.is_none());
        assert!(rdp.reconnect_help().contains("open the session again"));
        // It asks for the password itself instead of starting without one.
        rdp.again();
        assert!(rdp.exited() && !rdp.failed);
        assert!(!Rdp::new(&Profile::default())
            .reconnect_help()
            .contains("saved login"));
    }
    #[test]
    fn menus_and_dialogs_are_cut_out() {
        let ctx = egui::Context::default();
        let area = egui::Rect::from_min_max(egui::pos2(100., 50.), egui::pos2(500., 400.));
        let mut seen = Vec::new();
        for _ in 0..3 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |_| {});
                let menu = |id: &str, x: f32, order| {
                    egui::Area::new(egui::Id::new(id.to_owned()))
                        .fixed_pos(egui::pos2(x, 80.))
                        .order(order)
                        .show(ctx, |ui| ui.allocate_space(egui::vec2(60., 40.)));
                };
                menu("menu", 200., egui::Order::Foreground);
                menu("hint", 90., egui::Order::Tooltip);
                menu("outside", 600., egui::Order::Foreground);
                seen = holes(ctx, area);
            });
        }
        // The hint starts left of the remote desktop.
        assert_eq!(seen, [[0, 27, 53, 73], [97, 27, 163, 73]]);
    }
}
