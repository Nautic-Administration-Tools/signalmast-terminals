//! The tab with the screen of a remote desktop.
use super::{
    model::{Input, Look},
    region::Rect as Area,
    server::lock,
    xdmcp::{Phase, Session, Target},
};
use crate::{
    keys::{self, Action, Keyboard},
    protocol::Profile,
};
use eframe::egui::{self, Color32, Event, Pos2, Rect};
use std::{
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

/// Large screens use several textures, because the graphics card limits their size.
const TILE: i32 = 2048;
const UV: Rect = Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.));
const SPECIAL: [(&str, &[u32]); 5] = [
    ("Ctrl+Alt+Del", &[keys::CONTROL, keys::ALT, keys::DELETE]),
    ("Alt+Tab", &[keys::ALT, keys::TAB]),
    ("Alt+F4", &[keys::ALT, keys::F4]),
    ("Windows key", &[keys::SUPER]),
    ("Print Screen", &[keys::PRINT]),
];

#[derive(Default)]
struct Picture {
    size: (usize, usize),
    tiles: Vec<egui::TextureHandle>,
}
fn image(f: &super::model::Frame, r: Area) -> egui::ColorImage {
    let mut pixels = Vec::with_capacity((r.w() * r.h()) as usize);
    for y in r.y1..r.y2 {
        let at = y as usize * f.w;
        pixels.extend(
            f.data[at + r.x1 as usize..at + r.x2 as usize]
                .iter()
                .map(|p| Color32::from_rgb((p >> 16) as u8, (p >> 8) as u8, *p as u8)),
        )
    }
    egui::ColorImage {
        size: [r.w() as usize, r.h() as usize],
        pixels,
    }
}
impl Picture {
    fn areas(&self) -> impl Iterator<Item = Area> {
        let (w, h) = (self.size.0 as i32, self.size.1 as i32);
        (0..(h + TILE - 1) / TILE).flat_map(move |y| {
            (0..(w + TILE - 1) / TILE)
                .map(move |x| Area::new(x * TILE, y * TILE, TILE, TILE).and(&Area::new(0, 0, w, h)))
        })
    }
    fn update(&mut self, ctx: &egui::Context, frame: &super::model::SharedFrame) {
        let mut f = lock(frame);
        let dirty = std::mem::take(&mut f.dirty);
        if self.size != (f.w, f.h) {
            self.size = (f.w, f.h);
            let options = egui::TextureOptions::NEAREST;
            self.tiles = self
                .areas()
                .map(|a| ctx.load_texture("x11", image(&f, a), options))
                .collect();
            return;
        }
        let areas: Vec<_> = self.areas().collect();
        for (t, a) in self.tiles.iter_mut().zip(areas) {
            for d in &dirty {
                let r = d.and(&a);
                if !r.empty() {
                    let at = [(r.x1 - a.x1) as usize, (r.y1 - a.y1) as usize];
                    t.set_partial(at, image(&f, r), egui::TextureOptions::NEAREST)
                }
            }
        }
    }
}

/// A remote desktop over XDMCP.
pub struct Desktop {
    host: String,
    port: u16,
    ipv4_only: bool,
    primary: bool,
    session: Option<Session>,
    picture: Picture,
    widget: egui::Id,
    keyboard: Keyboard,
    buttons: u8,
    wheel: egui::Vec2,
    share: bool,
    focus: bool,
    clipboard: String,
    pass: u64,
    /// The window that shows the screen. A session asks it for a repaint.
    viewport: Arc<Mutex<egui::ViewportId>>,
    /// Size of the tab, and when it became that size.
    want: ((i32, i32), Instant),
    have: (i32, i32),
}
impl Desktop {
    pub fn new(p: &Profile, primary: bool) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let host = crate::net::bare_host(&p.host);
        Self {
            host: host.into(),
            port: if p.port == 0 { 177 } else { p.port },
            ipv4_only: p.ipv4_only,
            primary,
            session: None,
            picture: Default::default(),
            widget: egui::Id::new(("xdmcp", NEXT.fetch_add(1, Ordering::Relaxed))),
            keyboard: Default::default(),
            buttons: 0,
            wheel: egui::Vec2::ZERO,
            share: true,
            focus: true,
            clipboard: String::new(),
            pass: 0,
            viewport: Arc::new(Mutex::new(egui::ViewportId::ROOT)),
            want: ((0, 0), Instant::now()),
            have: (0, 0),
        }
    }
    fn phase(&self) -> Phase {
        match &self.session {
            Some(s) => lock(&s.0.phase).clone(),
            None => Phase::Starting("Connecting".into()),
        }
    }
    pub fn exited(&self) -> bool {
        matches!(self.phase(), Phase::Ended(_))
    }
    fn send(&self, i: Input) {
        if let Some(s) = &self.session {
            if let Some(r) = &*lock(&s.0.run) {
                r.send(i)
            }
        }
    }
    fn connect(&mut self, ctx: &egui::Context, size: (i32, i32)) {
        let target = Target {
            host: self.host.clone(),
            port: self.port,
            size,
            dpi: (ctx.pixels_per_point() * 96.).round() as i32,
            ipv4_only: self.ipv4_only,
            primary: self.primary,
        };
        let ctx = ctx.clone();
        self.have = size;
        self.focus = true;
        self.keyboard = Default::default();
        self.buttons = 0;
        self.clipboard.clear();
        // The old session closes first, so its display number is free again.
        self.session = None;
        let viewport = self.viewport.clone();
        self.session = Some(Session::start(target, move || {
            ctx.request_repaint_of(*lock(&viewport))
        }))
    }
    fn release(&mut self) {
        let actions = self.keyboard.release_all();
        self.act(actions);
        for b in 1..=3 {
            if self.buttons & 1 << b != 0 {
                self.send(Input::Button(b, false))
            }
        }
        self.buttons = 0
    }
    fn act(&mut self, actions: Vec<Action>) {
        for a in actions {
            match a {
                Action::Key(down, sym) => self.send(Input::Sym(down, sym)),
                Action::Clipboard(t) if self.share && t != self.clipboard => {
                    self.send(Input::Clipboard(Some(t.clone())));
                    self.clipboard = t
                }
                Action::Clipboard(_) => {}
            }
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let pass = ctx.cumulative_pass_nr();
        *lock(&self.viewport) = ctx.viewport_id();
        // Another window counts from its own start, so a lower number also means a change.
        if pass.wrapping_sub(self.pass) > 1 {
            // The tab was hidden and missed key releases.
            self.release();
            self.focus = true
        }
        self.pass = pass;
        let phase = self.phase();
        self.toolbar(ui, &phase);
        ui.separator();
        let area = ui.available_rect_before_wrap();
        let ppp = ctx.pixels_per_point();
        let size = (
            ((area.width() * ppp) as i32).max(320),
            ((area.height() * ppp) as i32).max(200),
        );
        if size != self.want.0 {
            self.want = (size, Instant::now())
        }
        if self.session.is_none() {
            self.connect(&ctx, size)
        } else if size != self.have {
            // Once the user stops dragging the edge.
            let wait = Duration::from_millis(400);
            if self.want.1.elapsed() >= wait {
                self.have = size;
                self.send(Input::Resize(size.0, size.1))
            } else {
                ctx.request_repaint_after(wait)
            }
        }
        let Some(shared) = self.session.as_ref().map(|s| s.0.clone()) else {
            return;
        };
        let frame = lock(&shared.run).as_ref().map(|r| r.frame.clone());
        if let Some(f) = frame {
            self.picture.update(&ctx, &f)
        }
        let copied = lock(&shared.copied).take();
        // Text from the time the tab was hidden could replace something newer.
        let fresh = |at: Instant| at.elapsed() < Duration::from_secs(2);
        if let Some((_, t)) = copied.filter(|c| self.share && fresh(c.0)) {
            self.clipboard = t.clone();
            ctx.copy_text(t)
        }
        let live = phase == Phase::Running;
        self.screen(ui, area, live, &shared);
        match phase {
            Phase::Running => {}
            Phase::Starting(text) => notice(ui, area, &text, false),
            Phase::Ended(text) => notice(ui, area, &text, true),
        }
    }
    fn toolbar(&mut self, ui: &mut egui::Ui, phase: &Phase) {
        ui.horizontal_wrapped(|ui| {
            ui.add_space(8.);
            match phase {
                Phase::Starting(_) => {
                    ui.spinner();
                    ui.label("Connecting");
                }
                Phase::Running => {
                    let (w, h) = self.picture.size;
                    ui.label(format!("Connected, {w} x {h}"));
                }
                Phase::Ended(_) => {
                    ui.colored_label(ui.visuals().error_fg_color, "Disconnected");
                }
            }
            ui.separator();
            ui.colored_label(ui.visuals().warn_fg_color, "Not encrypted")
                .on_hover_text("Others on the network can see the screen and read what you type, including passwords. Use XDMCP only on networks you trust.");
            ui.separator();
            ui.checkbox(&mut self.share, "Share clipboard")
                .on_hover_text("Copy text from the server, and send local text when you paste");
            ui.add_enabled_ui(*phase == Phase::Running, |ui| {
                ui.menu_button("Keys", |ui| {
                    for (label, keys) in SPECIAL {
                        if ui.button(label).clicked() {
                            self.release();
                            for k in keys {
                                self.send(Input::Sym(true, *k))
                            }
                            for k in keys.iter().rev() {
                                self.send(Input::Sym(false, *k))
                            }
                            self.focus = true;
                            ui.close_menu()
                        }
                    }
                })
                .response
                .on_hover_text("Send keys that this computer would handle itself");
            });
            if ui.button("Reconnect").clicked() {
                let size = self.have;
                self.connect(ui.ctx(), size)
            }
        });
    }
    fn screen(
        &mut self,
        ui: &mut egui::Ui,
        area: Rect,
        live: bool,
        shared: &Arc<super::xdmcp::Shared>,
    ) {
        let ppp = ui.ctx().pixels_per_point();
        let painter = ui.painter_at(area);
        painter.rect_filled(area, 0., Color32::from_gray(24));
        let corner = Pos2::new(
            (area.min.x * ppp).round() / ppp,
            (area.min.y * ppp).round() / ppp,
        );
        let tint = Color32::from_gray(if live { 255 } else { 90 });
        for (t, a) in self.picture.tiles.iter().zip(self.picture.areas()) {
            let at = corner + egui::vec2(a.x1 as f32, a.y1 as f32) / ppp;
            let size = egui::vec2(a.w() as f32, a.h() as f32) / ppp;
            painter.image(t.id(), Rect::from_min_size(at, size), UV, tint);
        }
        if !live {
            return;
        }
        let response = ui.interact(area, self.widget, egui::Sense::click_and_drag());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Other, true, "Remote screen")
        });
        self.input(ui, &response, corner);
        if response.hovered() {
            let look = lock(&shared.look).clone();
            ui.ctx().set_cursor_icon(icon(&look));
            if let (Look::Image { w, h, hx, hy, argb }, Some(p)) = (&look, response.hover_pos()) {
                self.pointer_image(ui, &painter, p, (*w, *h, *hx, *hy), argb)
            }
        }
    }
    fn pointer_image(
        &self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        at: Pos2,
        (w, h, hx, hy): (i32, i32, i32, i32),
        argb: &Arc<Vec<u32>>,
    ) {
        if argb.len() != (w * h) as usize || w <= 0 {
            return;
        }
        // The shape is the same object until the program changes it.
        let key = Arc::as_ptr(argb) as usize;
        let id = self.widget.with("pointer");
        type Kept = Option<(usize, Arc<Vec<u32>>, egui::TextureHandle)>;
        let old: Kept = ui.data(|d| d.get_temp(id)).flatten();
        let texture = match old {
            Some((k, _, t)) if k == key => t,
            _ => {
                let pixels = argb
                    .iter()
                    .map(|p| {
                        let [a, r, g, b] = p.to_be_bytes();
                        Color32::from_rgba_premultiplied(r, g, b, a)
                    })
                    .collect();
                let image = egui::ColorImage {
                    size: [w as usize, h as usize],
                    pixels,
                };
                let options = egui::TextureOptions::NEAREST;
                let t = ui.ctx().load_texture("x11 pointer", image, options);
                let keep: Kept = Some((key, argb.clone(), t.clone()));
                ui.data_mut(|d| d.insert_temp(id, keep));
                t
            }
        };
        let ppp = ui.ctx().pixels_per_point();
        let min = at - egui::vec2(hx as f32, hy as f32) / ppp;
        let size = egui::vec2(w as f32, h as f32) / ppp;
        let to = Rect::from_min_size(min, size);
        painter.image(texture.id(), to, UV, Color32::WHITE);
    }
    fn input(&mut self, ui: &mut egui::Ui, response: &egui::Response, corner: Pos2) {
        let (events, modifiers, window) = ui.input(|i| (i.events.clone(), i.modifiers, i.focused));
        if response.clicked() || response.drag_started() || response.is_pointer_button_down_on() {
            response.request_focus()
        } else if self.focus && ui.memory(|m| m.focused().is_none()) {
            response.request_focus();
            self.focus = false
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
            self.act(actions)
        } else {
            let actions = self.keyboard.release_all();
            self.act(actions)
        }
        if !window {
            self.release();
            return;
        }
        let over = response.contains_pointer();
        let ppp = ui.ctx().pixels_per_point();
        let map = |p: Pos2| {
            let p = (p - corner) * ppp;
            Input::Motion(0, p.x.floor() as i32, p.y.floor() as i32)
        };
        for event in &events {
            match event {
                Event::PointerMoved(p) if over || self.buttons != 0 => self.send(map(*p)),
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    ..
                } => {
                    let b = match button {
                        egui::PointerButton::Primary => 1,
                        egui::PointerButton::Middle => 2,
                        egui::PointerButton::Secondary => 3,
                        _ => continue,
                    };
                    let bit = 1 << b;
                    if *pressed && over || !*pressed && self.buttons & bit != 0 {
                        self.send(map(*pos));
                        self.send(Input::Button(b, *pressed));
                        self.buttons = if *pressed {
                            self.buttons | bit
                        } else {
                            self.buttons & !bit
                        }
                    }
                }
                Event::MouseWheel { unit, delta, .. } if over => {
                    self.wheel += match unit {
                        egui::MouseWheelUnit::Line => *delta,
                        egui::MouseWheelUnit::Point => *delta / 40.,
                        egui::MouseWheelUnit::Page => *delta * 5.,
                    }
                }
                _ => {}
            }
        }
        let limit = egui::Vec2::splat(20.);
        let steps = self.wheel.round().clamp(-limit, limit);
        for (n, up, down) in [(steps.y, 4, 5), (steps.x, 6, 7)] {
            let b = if n > 0. { up } else { down };
            for _ in 0..n.abs() as usize {
                self.send(Input::Button(b, true));
                self.send(Input::Button(b, false))
            }
        }
        self.wheel -= self.wheel.round();
        if over {
            ui.input_mut(|i| i.smooth_scroll_delta = egui::Vec2::ZERO)
        }
    }
}
fn notice(ui: &mut egui::Ui, area: Rect, text: &str, bad: bool) {
    let width = 420f32.min(area.width() - 24.).max(80.);
    let center = Rect::from_center_size(area.center(), egui::vec2(width, 120.));
    ui.scope_builder(egui::UiBuilder::new().max_rect(center), |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.set_width(width - 24.);
            if bad {
                ui.strong("Disconnected");
            }
            ui.label(text);
        });
    });
}
fn icon(l: &Look) -> egui::CursorIcon {
    use egui::CursorIcon as C;
    match l {
        Look::Hidden | Look::Image { .. } => C::None,
        Look::Named(n) => match n {
            150 => C::Wait,
            152 => C::Text,
            58 | 60 => C::PointingHand,
            30..=36 | 90 | 128 | 130 => C::Crosshair,
            92 => C::Help,
            52 => C::Move,
            24 | 88 => C::NotAllowed,
            14 | 134 | 120 => C::ResizeNwSe,
            12 | 136 => C::ResizeNeSw,
            16 | 138 | 116 | 42 => C::ResizeVertical,
            70 | 96 | 108 => C::ResizeHorizontal,
            _ => C::Default,
        },
    }
}

#[cfg(any(test, feature = "testing"))]
impl Desktop {
    /// The remote screen as RGB, with its width and height.
    pub fn picture(&self) -> Option<(Vec<u8>, u32, u32)> {
        let shared = &self.session.as_ref()?.0;
        let frame = lock(&shared.run).as_ref()?.frame.clone();
        let f = lock(&frame);
        let rgb = f
            .data
            .iter()
            .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8])
            .collect();
        Some((rgb, f.w as u32, f.h as u32))
    }
}
