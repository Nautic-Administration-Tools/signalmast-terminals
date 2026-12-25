//! Built-in VNC (RFB 3.3 to 3.8) viewer.
use crate::{protocol::Profile, trust::Question};
use eframe::egui::{self, emath::GuiRounding, Color32, Event, Pos2, Rect};
use std::{
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, MutexGuard,
    },
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

mod clip;
mod decode;
#[cfg(test)]
mod live;
mod rfb;
mod screen;
mod secure;
#[cfg(test)]
mod secure_tests;
mod security;
#[cfg(test)]
mod tests;
#[cfg(test)]
use signalmast_core::cygwin;
use signalmast_core::{keys, net, protocol, store, trust};

use keys::{Action, Keyboard};
use rfb::{Send, Session, State, Target};
use screen::Area;
use security::{Need, Safety};

/// Large screens use several textures, because the graphics card limits their size.
const TILE: usize = 2048;
/// Pixels uploaded per frame. The rest follows in the next frame.
const UPLOAD: usize = 8 * TILE * TILE;
const NOTICE: Duration = Duration::from_secs(4);
/// A window that is being resized should not flood the server with new sizes.
const SETTLE: Duration = Duration::from_millis(400);
/// Some servers ignore a new size without an answer.
const ANSWER: Duration = Duration::from_secs(5);
const SPECIAL: [(&str, &[u32]); 8] = [
    ("Ctrl+Esc", &[keys::CONTROL, keys::ESCAPE]),
    ("Alt+Tab", &[keys::ALT, keys::TAB]),
    ("Alt+F4", &[keys::ALT, keys::F4]),
    (
        "Ctrl+Shift+Esc",
        &[keys::CONTROL, keys::SHIFT, keys::ESCAPE],
    ),
    ("Windows key", &[keys::SUPER]),
    ("Tab", &[keys::TAB]),
    ("Print Screen", &[keys::PRINT]),
    ("Alt+Print Screen", &[keys::ALT, keys::PRINT]),
];

type Notice = Arc<Mutex<Option<(Instant, String)>>>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Default)]
struct Picture {
    epoch: Option<u64>,
    /// The server can change the size of its screen.
    resizable: bool,
    size: [usize; 2],
    side: usize,
    tiles: Vec<Option<egui::TextureHandle>>,
    cursor_epoch: u64,
    cursor: Option<([usize; 2], egui::TextureHandle)>,
}

pub struct Vnc {
    target: Target,
    title: String,
    user: String,
    password: Zeroizing<String>,
    entry: Zeroizing<String>,
    session: Option<Session>,
    picture: Picture,
    widget: egui::Id,
    fit: bool,
    /// Keep the remote screen as large as this tab.
    follow: bool,
    /// The size this tab wants, since when, and the size when the server was asked.
    want: ([usize; 2], Option<Instant>, Option<[usize; 2]>),
    /// The user confirmed that a changed server is fine.
    checked: bool,
    view_only: bool,
    share: bool,
    focus: bool,
    connected: bool,
    keyboard: Keyboard,
    buttons: u8,
    pointer: (u16, u16),
    wheel: egui::Vec2,
    pass: u64,
    /// Set while the Send clipboard button waits for the local clipboard.
    paste: Option<Instant>,
    /// Last text exchanged, so a paste does not replace richer data on the server.
    clipboard: Zeroizing<String>,
    notice: Notice,
}
impl Vnc {
    /// `password` is empty unless the vault supplied one. Must return without blocking.
    pub fn new(p: &Profile, password: Zeroizing<String>) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let host = crate::net::bare_host(&p.host);
        Self {
            target: Target {
                host: host.into(),
                port: if p.port == 0 { 5900 } else { p.port },
                timeout: Duration::from_secs(match p.connect_timeout {
                    0 => 15,
                    n => n.min(120).into(),
                }),
                ipv4_only: p.ipv4_only,
                known: crate::store::file("known_servers.json"),
                encodings: &decode::ENCODINGS,
            },
            title: if p.name.is_empty() { host } else { &p.name }.into(),
            user: p.user.trim().into(),
            password,
            entry: Default::default(),
            session: None,
            picture: Default::default(),
            widget: egui::Id::new(("vnc", NEXT.fetch_add(1, Ordering::Relaxed))),
            fit: true,
            follow: false,
            want: Default::default(),
            checked: false,
            view_only: p.vnc_view_only,
            share: true,
            focus: true,
            connected: false,
            keyboard: Default::default(),
            buttons: 0,
            pointer: (0, 0),
            wheel: egui::Vec2::ZERO,
            pass: 0,
            paste: None,
            clipboard: Default::default(),
            notice: Default::default(),
        }
    }
    pub fn exited(&mut self) -> bool {
        matches!(self.state(), State::Failed(_))
    }
    fn state(&self) -> State {
        self.session
            .as_ref()
            .map_or(State::Connecting("Connecting"), |s| s.shared.state())
    }
    fn connect(&mut self, ctx: &egui::Context) {
        // The old session closes here. Its last picture stays until the new one arrives.
        self.session = Some(Session::start(
            self.target.clone(),
            self.user.clone(),
            self.password.clone(),
            ctx,
        ));
        self.picture.epoch = None;
        self.picture.cursor = None;
        self.picture.cursor_epoch = 0;
        self.keyboard = Default::default();
        self.buttons = 0;
        self.connected = false;
        self.checked = false;
        self.want = Default::default();
        *self.clipboard = String::new();
    }
    fn send(&self, item: Send) {
        if let Some(s) = &self.session {
            s.shared.send(item);
        }
    }
    fn say(&self, text: impl Into<String>) {
        *lock(&self.notice) = Some((Instant::now(), text.into()));
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if self.session.is_none() {
            self.connect(&ctx);
        }
        let pass = ctx.cumulative_pass_nr();
        // Another window counts from its own start, so a lower number also means a change.
        if pass.wrapping_sub(self.pass) > 1 {
            // The tab was hidden and missed key releases.
            self.release();
            self.focus = true;
        }
        self.pass = pass;
        let Some(shared) = self.session.as_ref().map(|s| s.shared.clone()) else {
            return;
        };
        *lock(&shared.viewport) = ui.ctx().viewport_id();
        shared.shown.store(pass, Ordering::Relaxed);
        let state = self.state();
        let live = state == State::Connected;
        if live && !self.connected {
            self.focus = true;
        }
        self.connected = live;
        if let State::Login(_) = state {
            zeroize::Zeroize::zeroize(&mut *self.password);
        }
        self.receive_clipboard(&ctx);
        self.picture.update(&ctx, &shared);
        self.toolbar(ui, &state);
        ui.separator();

        let available = ui.available_rect_before_wrap();
        self.resize_remote(ui.ctx(), &shared, available.size(), live);
        if self.fit {
            self.screen(ui, live);
        } else {
            egui::ScrollArea::both()
                .id_salt(self.widget)
                .auto_shrink(false)
                .drag_to_scroll(false)
                .show(ui, |ui| self.screen(ui, live));
        }
        if !live {
            self.overlay(ui, available, state);
        }
    }

    /// Ask the server for a screen of the size of this tab.
    fn resize_remote(
        &mut self,
        ctx: &egui::Context,
        shared: &rfb::Shared,
        area: egui::Vec2,
        live: bool,
    ) {
        if let Some(status) = lock(&shared.refused).take() {
            self.follow = false;
            self.say(match status {
                1 => "The server does not allow a new screen size",
                2 => "The server has no memory for this screen size",
                _ => "The server cannot use this screen size",
            });
        }
        if !self.follow || !live || self.view_only || !self.picture.resizable {
            self.want = Default::default();
            return;
        }
        let pixels = area * ctx.pixels_per_point();
        let side = |n: f32| (n.floor() as usize).clamp(64, screen::MAX_SIDE);
        let size = [side(pixels.x), side(pixels.y)];
        let since = match self.want {
            (want, Some(since), _) if want == size => since,
            _ => {
                let now = Instant::now();
                self.want = (size, Some(now), None);
                now
            }
        };
        let now = self.picture.size;
        if size == now {
            return;
        }
        if let Some(asked) = self.want.2 {
            // A server may choose another size. That is an answer too.
            if asked == now && since.elapsed() > ANSWER {
                self.follow = false;
                self.say("The server did not change its screen size");
            } else if asked == now {
                ctx.request_repaint_after(ANSWER);
            }
            return;
        }
        if since.elapsed() < SETTLE {
            ctx.request_repaint_after(SETTLE);
            return;
        }
        self.want.2 = Some(now);
        if let Some(first) = lock(&shared.screen).first {
            let [w, h] = size.map(|n| n as u16);
            shared.send(Send::Bytes(rfb::set_size(w, h, first)));
        }
    }

    fn receive_clipboard(&mut self, ctx: &egui::Context) {
        let Some(s) = &self.session else { return };
        let Some((at, text)) = lock(&s.shared.clipboard).take() else {
            return;
        };
        // Text from the time the tab was hidden could replace something newer.
        if self.share && at.elapsed() < Duration::from_secs(2) && !text.is_empty() {
            *self.clipboard = text.clone();
            ctx.copy_text(text);
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, state: &State) {
        let live = *state == State::Connected;
        ui.horizontal_wrapped(|ui| {
            ui.add_space(8.);
            match state {
                State::Connecting(step) => {
                    ui.spinner();
                    ui.label(*step);
                }
                State::Login(_) => {
                    ui.label("Password needed");
                }
                State::Trust(_) => {
                    ui.label("Your decision is needed");
                }
                State::Connected => {
                    let [w, h] = self.picture.size;
                    let name = self
                        .session
                        .as_ref()
                        .map(|s| lock(&s.shared.name).clone())
                        .unwrap_or_default();
                    ui.label(format!("Connected, {w} x {h}"))
                        .on_hover_text(name);
                    let safety = self
                        .session
                        .as_ref()
                        .and_then(|s| lock(&s.shared.safety).clone());
                    let warn = ui.visuals().warn_fg_color;
                    match safety {
                        Some(Safety::Encrypted(how)) => {
                            ui.label("Encrypted").on_hover_text(how);
                        }
                        Some(Safety::Login(how)) => {
                            ui.colored_label(warn, "Only sign-in encrypted")
                                .on_hover_text(how);
                        }
                        Some(Safety::Open(why)) => {
                            ui.colored_label(warn, "Not encrypted").on_hover_text(why);
                        }
                        None => {}
                    }
                }
                State::Failed(_) => {
                    ui.colored_label(ui.visuals().error_fg_color, "Disconnected");
                }
            }
            ui.separator();
            ui.selectable_value(&mut self.fit, true, "Fit")
                .on_hover_text("Scale the remote screen to this tab");
            ui.selectable_value(&mut self.fit, false, "1:1")
                .on_hover_text("Show the remote screen in its real size");
            ui.add_enabled(
                self.picture.resizable && !self.view_only,
                egui::Checkbox::new(&mut self.follow, "Match tab"),
            )
            .on_hover_text("Change the size of the remote screen to the size of this tab")
            .on_disabled_hover_text("This server cannot change its screen size");
            if ui
                .checkbox(&mut self.view_only, "View only")
                .on_hover_text("Do not send keys, mouse actions or the clipboard")
                .changed()
            {
                self.release();
            }
            ui.checkbox(&mut self.share, "Share clipboard")
                .on_hover_text("Copy text from the server, and send local text when you paste");
            ui.separator();
            // Separate widgets, so that each one can wrap in a narrow tab.
            let control = live && !self.view_only;
            if ui
                .add_enabled(control, egui::Button::new("Send clipboard"))
                .on_hover_text("Put the local clipboard text on the remote clipboard")
                .clicked()
            {
                self.paste = Some(Instant::now());
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::RequestPaste);
            }
            if ui
                .add_enabled(control, egui::Button::new("Ctrl+Alt+Del"))
                .clicked()
            {
                self.chord(&[keys::CONTROL, keys::ALT, keys::DELETE]);
            }
            ui.add_enabled_ui(control, |ui| {
                ui.menu_button("Keys", |ui| {
                    for (label, keys) in SPECIAL {
                        if ui.button(label).clicked() {
                            self.chord(keys);
                            ui.close_menu();
                        }
                    }
                })
                .response
                .on_hover_text("Send keys that this computer would handle itself");
            });
            if ui
                .add_enabled(live, egui::Button::new("Screenshot"))
                .on_hover_text("Save the remote screen as a PNG file")
                .clicked()
            {
                self.screenshot(ui.ctx());
            }
            if ui.button("Reconnect").clicked() {
                self.connect(ui.ctx());
            }
            if self
                .paste
                .is_some_and(|t| t.elapsed() > Duration::from_secs(1))
            {
                self.paste = None;
                self.say("The local clipboard has no text");
            }
            if self.paste.is_some() {
                ui.ctx().request_repaint_after(Duration::from_millis(300));
            }
            let mut notice = lock(&self.notice);
            if let Some((at, text)) = &*notice {
                if at.elapsed() < NOTICE {
                    ui.weak(text);
                    ui.ctx().request_repaint_after(NOTICE);
                } else {
                    *notice = None;
                }
            }
        });
    }

    fn chord(&mut self, keys: &[u32]) {
        self.release();
        for key in keys {
            self.send(Send::Key(true, *key));
        }
        for key in keys.iter().rev() {
            self.send(Send::Key(false, *key));
        }
        self.focus = true;
    }

    fn screenshot(&self, ctx: &egui::Context) {
        let Some(shared) = self.session.as_ref().map(|s| s.shared.clone()) else {
            return;
        };
        let (w, h, pixels) = {
            let s = lock(&shared.screen);
            (s.w as u32, s.h as u32, s.rgb())
        };
        let name: String = self
            .title
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || "-_ ".contains(c) {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let notice = self.notice.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let Some(mut path) = rfd::FileDialog::new()
                .set_title("Save screenshot")
                .add_filter("PNG image", &["png"])
                .set_file_name(format!("{}.png", name.trim()))
                .save_file()
            else {
                return;
            };
            if path.extension().is_none() {
                path.set_extension("png");
            }
            let text = match save_png(&path, w, h, &pixels) {
                Ok(()) => "Screenshot saved".into(),
                Err(e) => format!("Could not save the screenshot: {e}"),
            };
            *lock(&notice) = Some((Instant::now(), text));
            ctx.request_repaint();
        });
    }

    fn screen(&mut self, ui: &mut egui::Ui, live: bool) {
        let [w, h] = self.picture.size;
        let real = egui::vec2(w as f32, h as f32) / ui.ctx().pixels_per_point();
        let available = ui.available_size();
        let scale = if self.fit && w > 0 && h > 0 {
            (available.x / real.x).min(available.y / real.y).max(0.01)
        } else {
            1.
        };
        let size = real * scale;
        let (_, rect) = ui.allocate_space(available.max(size));
        let corner = rect.center() - size / 2.;
        let image = Rect::from_min_size(corner.round_to_pixels(ui.ctx().pixels_per_point()), size);
        let painter = ui.painter_at(rect.intersect(ui.clip_rect()));
        painter.rect_filled(rect, 0., Color32::from_gray(24));
        self.picture.paint(
            &painter,
            image,
            Color32::from_gray(if live { 255 } else { 90 }),
        );
        if !live || w == 0 {
            return;
        }
        let response = ui.interact(rect, self.widget, egui::Sense::click_and_drag());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Other, true, "Remote screen")
        });
        self.input(ui, &response, image);
        let hover = response.hover_pos().filter(|p| image.contains(*p));
        if let (Some(p), false, Some((hot, texture))) =
            (hover, self.view_only, &self.picture.cursor)
        {
            ui.ctx().set_cursor_icon(egui::CursorIcon::None);
            let unit = size.x / w as f32;
            let at = p - egui::vec2(hot[0] as f32, hot[1] as f32) * unit;
            painter.image(
                texture.id(),
                Rect::from_min_size(at, texture.size_vec2() * unit),
                UV,
                Color32::WHITE,
            );
        }
    }

    fn input(&mut self, ui: &mut egui::Ui, response: &egui::Response, image: Rect) {
        let (mut events, modifiers, window) =
            ui.input(|i| (i.events.clone(), i.modifiers, i.focused));
        if self.paste.is_some() {
            if let Some(at) = events.iter().position(|e| matches!(e, Event::Paste(_))) {
                self.paste = None;
                if let Event::Paste(text) = events.remove(at) {
                    if !self.view_only {
                        self.send_clipboard(text);
                        self.say("Clipboard sent");
                    }
                }
            }
        }
        if self.view_only {
            return;
        }
        if response.clicked() || response.drag_started() || response.is_pointer_button_down_on() {
            response.request_focus();
        } else if self.focus && ui.memory(|m| m.focused().is_none()) {
            response.request_focus();
            self.focus = false;
        }
        if response.has_focus() && window {
            self.focus = false;
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    response.id,
                    egui::EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    },
                )
            });
            let actions = self.keyboard.handle(&events, modifiers);
            self.act(actions);
        } else {
            let actions = self.keyboard.release_all();
            self.act(actions);
        }
        if !window {
            self.release_buttons();
            return;
        }
        let over = response.contains_pointer();
        for event in &events {
            match event {
                Event::PointerMoved(p) if self.buttons != 0 || over && image.contains(*p) => {
                    let at = self.map(*p, image);
                    if at != self.pointer {
                        self.pointer = at;
                        self.set_buttons(self.buttons);
                    }
                }
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    ..
                } => {
                    let bit = match button {
                        egui::PointerButton::Primary => 1,
                        egui::PointerButton::Middle => 2,
                        egui::PointerButton::Secondary => 4,
                        _ => continue,
                    };
                    if *pressed && over && image.contains(*pos) {
                        self.pointer = self.map(*pos, image);
                        self.set_buttons(self.buttons | bit);
                    } else if !*pressed && self.buttons & bit != 0 {
                        self.pointer = self.map(*pos, image);
                        self.set_buttons(self.buttons & !bit);
                    }
                }
                Event::MouseWheel { unit, delta, .. } if over => {
                    self.wheel += match unit {
                        egui::MouseWheelUnit::Line => *delta,
                        egui::MouseWheelUnit::Point => *delta / 40.,
                        egui::MouseWheelUnit::Page => *delta * 5.,
                    };
                }
                _ => {}
            }
        }
        let steps = self
            .wheel
            .round()
            .clamp(egui::Vec2::splat(-20.), egui::Vec2::splat(20.));
        for (steps, up, down) in [(steps.y, 8, 16), (steps.x, 32, 64)] {
            let bit = if steps > 0. { up } else { down };
            for _ in 0..steps.abs() as usize {
                self.pulse(bit);
            }
        }
        self.wheel -= self.wheel.round();
        if over {
            // The wheel belongs to the remote screen, not to the scroll area around it.
            ui.input_mut(|i| i.smooth_scroll_delta = egui::Vec2::ZERO);
        }
    }

    fn map(&self, p: Pos2, image: Rect) -> (u16, u16) {
        let [w, h] = self.picture.size;
        let axis = |v: f32, size: f32, n: usize| {
            ((v / size * n as f32).floor().max(0.) as usize).min(n.saturating_sub(1)) as u16
        };
        (
            axis(p.x - image.min.x, image.width(), w),
            axis(p.y - image.min.y, image.height(), h),
        )
    }
    fn pulse(&self, bit: u8) {
        let (x, y) = self.pointer;
        for mask in [self.buttons | bit, self.buttons] {
            self.send(Send::Pointer { mask, x, y });
        }
    }
    /// Report the buttons at the current position.
    fn set_buttons(&mut self, mask: u8) {
        self.buttons = mask;
        let (x, y) = self.pointer;
        self.send(Send::Pointer { mask, x, y });
    }
    fn release_buttons(&mut self) {
        if self.buttons != 0 {
            self.set_buttons(0);
        }
    }
    fn act(&mut self, actions: Vec<Action>) {
        for action in actions {
            match action {
                Action::Key(down, sym) => self.send(Send::Key(down, sym)),
                Action::Clipboard(text) => {
                    if self.share && *text != *self.clipboard {
                        self.send_clipboard(text);
                    }
                }
            }
        }
    }
    fn send_clipboard(&mut self, text: String) {
        if let Some(s) = &self.session {
            s.shared.send_clipboard(&text);
        }
        self.clipboard = Zeroizing::new(text);
    }
    fn release(&mut self) {
        let actions = self.keyboard.release_all();
        self.act(actions);
        self.release_buttons();
    }

    fn overlay(&mut self, ui: &mut egui::Ui, area: Rect, state: State) {
        if let State::Connecting(_) = state {
            return;
        }
        let size = match state {
            State::Trust(_) => egui::vec2(520., 340.),
            _ => egui::vec2(430., 230.),
        }
        .min(area.size());
        let rect = Rect::from_center_size(area.center(), size);
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                match state {
                    State::Login(need) => self.password_form(ui, &need),
                    State::Trust(question) => {
                        egui::ScrollArea::vertical().show(ui, |ui| self.trust_form(ui, &question));
                    }
                    State::Failed(reason) => {
                        ui.strong(if self.picture.size == [0, 0] {
                            "Could not connect"
                        } else {
                            "The VNC session ended"
                        });
                        ui.label(reason);
                        if ui.button("Connect again").clicked() {
                            self.connect(ui.ctx());
                        }
                    }
                    _ => {}
                }
            });
        });
    }

    fn trust_form(&mut self, ui: &mut egui::Ui, question: &Question) {
        let error = ui.visuals().error_fg_color;
        if question.changed {
            ui.label(egui::RichText::new(&question.title).strong().color(error));
        } else {
            ui.strong(&question.title);
        }
        ui.label(&question.text);
        for (name, value) in [
            ("Known before", &question.before),
            ("Now", &question.fingerprint),
        ] {
            if let Some(value) = value {
                ui.add_space(4.);
                if question.before.is_some() {
                    ui.weak(name);
                }
                ui.monospace(value);
            }
        }
        ui.add_space(6.);
        if question.changed {
            ui.checkbox(&mut self.checked, "I know why this server changed");
        }
        ui.horizontal(|ui| {
            let button = egui::Button::new(match question.fingerprint {
                Some(_) => "Trust and connect",
                None => "Connect anyway",
            });
            let ready = !question.changed || self.checked;
            if ui
                .add_enabled(ready, button)
                .on_hover_text("Signalmast remembers this on this computer")
                .clicked()
            {
                match question.accept(&self.target.known) {
                    Ok(()) => {
                        self.focus = true;
                        self.connect(ui.ctx());
                    }
                    Err(e) => self.fail(format!("{e:#}")),
                }
            }
            if ui.button("Cancel").clicked() {
                self.fail("You did not accept the connection.".into());
            }
        });
    }
    fn fail(&self, reason: String) {
        if let Some(s) = &self.session {
            s.shared.set_state(State::Failed(reason));
        }
    }

    fn password_form(&mut self, ui: &mut egui::Ui, need: &Need) {
        ui.strong(format!("VNC password for {}", self.target.host));
        if !need.reason.is_empty() {
            ui.colored_label(ui.visuals().error_fg_color, &need.reason);
        }
        if need.user {
            let label = ui.label("User name");
            let field = ui
                .add(egui::TextEdit::singleline(&mut self.user).desired_width(f32::INFINITY))
                .labelled_by(label.id);
            if self.focus && self.user.is_empty() {
                field.request_focus();
                self.focus = false;
            }
        }
        let label = ui.label("Password");
        let mut field = egui::TextEdit::singleline(&mut *self.entry)
            .password(true)
            .desired_width(f32::INFINITY)
            .show(ui);
        field.state.clear_undoer();
        let id = field.response.id;
        field.state.store(ui.ctx(), id);
        let field = field.response.labelled_by(label.id);
        if self.focus {
            field.request_focus();
            self.focus = false;
        }
        ui.weak(if need.eight {
            "VNC uses only the first 8 characters. Used for this connection only."
        } else {
            "Used for this connection only."
        });
        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let ready = !self.entry.is_empty() && !(need.user && self.user.trim().is_empty());
        let button = ui.add_enabled(ready, egui::Button::new("Connect"));
        if (enter && ready) || button.clicked() {
            self.password = std::mem::take(&mut self.entry);
            self.user = self.user.trim().into();
            self.focus = true;
            self.connect(ui.ctx());
        }
    }
}
impl Drop for Vnc {
    fn drop(&mut self) {
        // Ends the network threads before the textures go.
        self.session = None;
    }
}

const UV: Rect = Rect {
    min: Pos2::ZERO,
    max: Pos2 { x: 1., y: 1. },
};
impl Picture {
    fn tile(&self, x: usize, y: usize) -> Area {
        let [w, h] = self.size;
        let (x, y) = (x * self.side, y * self.side);
        Area::new(x, y, self.side.min(w - x), self.side.min(h - y))
    }
    fn update(&mut self, ctx: &egui::Context, shared: &rfb::Shared) {
        let mut s = lock(&shared.screen);
        if s.w == 0 {
            return;
        }
        self.resizable = s.first.is_some();
        if self.epoch != Some(s.epoch) {
            self.epoch = Some(s.epoch);
            self.size = [s.w, s.h];
            self.side = ctx.input(|i| i.max_texture_side).clamp(64, TILE);
            let count = s.w.div_ceil(self.side) * s.h.div_ceil(self.side);
            self.tiles = vec![None; count];
        }
        let columns = s.w.div_ceil(self.side);
        let mut created = vec![false; self.tiles.len()];
        let mut budget = UPLOAD;
        for area in s.take_dirty() {
            for y in area.y / self.side..=(area.y + area.h - 1) / self.side {
                for x in area.x / self.side..=(area.x + area.w - 1) / self.side {
                    let index = y * columns + x;
                    let tile = self.tile(x, y);
                    let Some(part) = tile.clip(area).filter(|_| !created[index]) else {
                        continue;
                    };
                    if budget == 0 {
                        s.mark(part);
                        ctx.request_repaint();
                        continue;
                    }
                    let options = egui::TextureOptions::LINEAR;
                    let used = match &mut self.tiles[index] {
                        Some(texture) => {
                            let at = [part.x - tile.x, part.y - tile.y];
                            texture.set_partial(at, s.image(part), options);
                            part
                        }
                        empty => {
                            *empty = Some(ctx.load_texture("vnc", s.image(tile), options));
                            created[index] = true;
                            tile
                        }
                    };
                    budget = budget.saturating_sub(used.w * used.h);
                }
            }
        }
        if self.cursor_epoch != s.cursor_epoch {
            self.cursor_epoch = s.cursor_epoch;
            self.cursor = s.cursor.as_ref().map(|c| {
                let options = egui::TextureOptions::LINEAR;
                (
                    c.hot,
                    ctx.load_texture("vnc-pointer", c.image.clone(), options),
                )
            });
        }
    }
    fn paint(&self, painter: &egui::Painter, image: Rect, tint: Color32) {
        let [w, h] = self.size;
        if w == 0 {
            return;
        }
        let at = |x: usize, y: usize| {
            image.min
                + egui::vec2(
                    image.width() * x as f32 / w as f32,
                    image.height() * y as f32 / h as f32,
                )
        };
        for (i, texture) in self.tiles.iter().enumerate() {
            let columns = w.div_ceil(self.side);
            let t = self.tile(i % columns, i / columns);
            if let Some(texture) = texture {
                let rect = Rect::from_min_max(at(t.x, t.y), at(t.x + t.w, t.y + t.h));
                painter.image(texture.id(), rect, UV, tint);
            }
        }
    }
}

fn save_png(path: &std::path::Path, w: u32, h: u32, rgb: &[u8]) -> image::ImageResult<()> {
    image::save_buffer_with_format(
        path,
        rgb,
        w,
        h,
        image::ColorType::Rgb8,
        image::ImageFormat::Png,
    )
}
