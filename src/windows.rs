//! Tabs in windows of their own.
//!
//! Each such tab is a deferred egui viewport: it draws, repaints and reads its input apart from
//! the main window, so it also works while the main window is minimized. `App` therefore lives in
//! a slot of the window thread, where the callback of every window can borrow it.
//!
//! `App::here` names the tab whose window is being drawn, or nothing for the main window.
//! `App::front` follows it, so a command acts on the window that received the keys.
use super::*;
use egui::{pos2, vec2, Pos2, Vec2, ViewportCommand, ViewportId};
use std::cell::RefCell;

const SMALLEST: [f32; 2] = [420., 260.];
const USUAL: [f32; 2] = [900., 600.];
/// Windows the user closed long ago are forgotten.
const REMEMBERED: usize = 60;

/// Where a window was. The position is in physical pixels, because every monitor can have
/// another scale. The size does not include the zoom of the workspace.
#[derive(Clone, Default, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Spot {
    pub key: String,
    pub x: i32,
    pub y: i32,
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
}
pub struct Window {
    /// Changes with every new window, so egui never mixes up a closed and a new one.
    serial: u64,
    title: String,
    /// Wanted position in physical pixels. None lets the system choose.
    at: Option<[i32; 2]>,
    /// The same in points of the main window, for the first frame.
    first: Option<Pos2>,
    size: Vec2,
    maximized: bool,
    /// Attempts left to correct the position on a monitor with another scale.
    tries: u8,
    spot: Option<Spot>,
    focused: bool,
    pub refocus: bool,
    /// The Windows handle, for a remote desktop. egui does not tell it.
    native: Option<isize>,
    /// Frames without that handle.
    waits: u8,
    /// Show the files of this server beside the terminal.
    pub files: bool,
    pub toasts: toast::Toasts,
}
impl Window {
    pub fn viewport(&self) -> ViewportId {
        ViewportId::from_hash_of(("tab window", self.serial))
    }
    /// A title that no other window has. It is there until the handle is found.
    fn marker(&self) -> String {
        format!("Signalmast Terminals window {}", self.serial)
    }
    /// Find the native window by its marker, among the windows of this thread.
    fn bind(&mut self, ctx: &egui::Context) {
        if self.native.is_some_and(alive) {
            return;
        }
        self.native = find(&self.marker());
        if self.native.is_none() {
            self.waits = self.waits.saturating_add(1);
            if self.title != self.marker() {
                self.title = self.marker();
                ctx.send_viewport_cmd(ViewportCommand::Title(self.title.clone()))
            }
            ctx.request_repaint_after(Duration::from_millis(20))
        }
    }
    fn handle(&self) -> Option<RawWindowHandle> {
        let window = std::num::NonZeroIsize::new(self.native?)?;
        Some(raw_window_handle::Win32WindowHandle::new(window).into())
    }
    /// The size and position stay as they were. egui would move the window after a change.
    fn builder(&self) -> egui::ViewportBuilder {
        let mut b = egui::ViewportBuilder::default()
            .with_title(&self.title)
            .with_inner_size(self.size)
            .with_min_inner_size(SMALLEST)
            .with_maximized(self.maximized);
        if let Some(p) = self.first {
            b = b.with_position(p)
        }
        b
    }
}

thread_local!(static APP: RefCell<Option<App>> = const { RefCell::new(None) });
/// The program as eframe sees it.
pub struct Shell;
impl Shell {
    pub fn new(app: App) -> Self {
        APP.with(|a| *a.borrow_mut() = Some(app));
        Self
    }
}
fn with(f: impl FnOnce(&mut App)) {
    APP.with(|a| {
        // Windows can ask for a frame while another one is drawn. It comes again later.
        if let Ok(mut a) = a.try_borrow_mut() {
            if let Some(a) = a.as_mut() {
                f(a)
            }
        }
    })
}
impl eframe::App for Shell {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        with(|a| a.update(ctx, frame))
    }
    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        // Native controls must end while their window still exists.
        if let Some(mut a) = APP.with(|a| a.borrow_mut().take()) {
            a.on_exit(gl)
        }
    }
}

/// Work areas of all monitors as left, top, right, bottom in physical pixels. The first one is
/// used when a window is nowhere to be seen. Empty where the system places windows by itself.
#[cfg(windows)]
fn monitors() -> Vec<[i32; 4]> {
    use ::windows::Win32::{
        Foundation::{BOOL, LPARAM, RECT, TRUE},
        Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO},
    };
    unsafe extern "system" fn add(m: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> BOOL {
        // SAFETY: `out` is the vector below, which outlives the enumeration.
        let out = &mut *(out.0 as *mut Vec<(bool, [i32; 4])>);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(m, &mut info).as_bool() {
            let r = info.rcWork;
            // The flag marks the primary monitor.
            out.push((info.dwFlags & 1 == 0, [r.left, r.top, r.right, r.bottom]))
        }
        TRUE
    }
    let mut found: Vec<(bool, [i32; 4])> = Vec::new();
    // SAFETY: the callback runs only during this call.
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(add), LPARAM(&mut found as *mut _ as isize));
    }
    found.sort_by_key(|(other, _)| *other);
    found.into_iter().map(|(_, r)| r).collect()
}
#[cfg(not(windows))]
fn monitors() -> Vec<[i32; 4]> {
    vec![]
}
#[cfg(windows)]
fn alive(window: isize) -> bool {
    use ::windows::Win32::{Foundation::HWND, UI::WindowsAndMessaging::IsWindow};
    // SAFETY: any value is allowed.
    unsafe { IsWindow(HWND(window as _)) }.as_bool()
}
/// The window of this thread with this title.
#[cfg(windows)]
fn find(title: &str) -> Option<isize> {
    use ::windows::Win32::{
        Foundation::{BOOL, HWND, LPARAM},
        System::Threading::GetCurrentThreadId,
        UI::WindowsAndMessaging::{EnumThreadWindows, GetWindowTextW},
    };
    struct Search<'a> {
        title: &'a str,
        found: Option<isize>,
    }
    unsafe extern "system" fn look(w: HWND, search: LPARAM) -> BOOL {
        // SAFETY: `search` is the value below, which outlives the enumeration.
        let search = &mut *(search.0 as *mut Search);
        let mut text = [0; 64];
        let n = GetWindowTextW(w, &mut text).clamp(0, 64) as usize;
        if String::from_utf16_lossy(&text[..n]) == search.title {
            search.found = Some(w.0 as isize)
        }
        search.found.is_none().into()
    }
    let mut search = Search { title, found: None };
    // SAFETY: the callback runs only during this call.
    unsafe {
        let _ = EnumThreadWindows(
            GetCurrentThreadId(),
            Some(look),
            LPARAM(&mut search as *mut _ as isize),
        );
    }
    search.found
}
#[cfg(not(windows))]
fn alive(_: isize) -> bool {
    false
}
#[cfg(not(windows))]
fn find(_: &str) -> Option<isize> {
    None
}
/// Move a window so that its title bar can be reached, and make it no larger than the monitor.
/// `size` is in physical pixels.
fn reachable(at: [i32; 2], size: [i32; 2], monitors: &[[i32; 4]]) -> ([i32; 2], [i32; 2]) {
    // The part of the title bar that must be visible to drag it.
    let grip = |m: &[i32; 4]| {
        let wide = (at[0] + size[0]).min(m[2]) - at[0].max(m[0]);
        // Eight pixels: a window at the top edge has an invisible border above it.
        (at[1] >= m[1] - 8 && at[1] + 30 <= m[3]).then_some(wide)
    };
    let best = monitors.iter().max_by_key(|m| grip(m).unwrap_or(0));
    let seen = best.and_then(grip).unwrap_or(0) >= 120.min(size[0]);
    let Some(m) = (if seen { best } else { monitors.first() }) else {
        return (at, size);
    };
    let size = [size[0].min(m[2] - m[0]), size[1].min(m[3] - m[1])];
    if seen {
        return (at, size);
    }
    let fit = |v: i32, low: i32, high: i32| v.min(high).max(low);
    let at = [
        fit(at[0], m[0], m[2] - size[0]),
        fit(at[1], m[1], m[3] - size[1]),
    ];
    (at, size)
}

/// Why a tab has to stay in the main window.
pub fn stays(t: &Tab) -> Option<&'static str> {
    match &t.term {
        View::Desktop(_) if !cfg!(windows) => Some(
            "A remote desktop belongs to the main window on this system. \
             Choose External client above the desktop to use a separate window.",
        ),
        _ => None,
    }
}

impl App {
    /// The tab of the window that is drawn now.
    pub fn front_index(&self) -> Option<usize> {
        match self.here {
            Some(id) => self.index_of(id),
            None => Some(self.active).filter(|&i| !self.home && i < self.tabs.len()),
        }
    }
    /// The remote desktop that fills the window that is drawn now.
    pub fn desktop(&mut self) -> Option<&mut rdp::Rdp> {
        match &mut self.front_index().and_then(|i| self.tabs.get_mut(i))?.term {
            View::Desktop(d) => Some(d),
            _ => None,
        }
    }
    /// Indices of the tabs in windows of their own.
    pub fn apart(&self) -> Vec<usize> {
        (0..self.tabs.len())
            .filter(|&i| self.tabs[i].window.is_some())
            .collect()
    }
    /// A question in another window, and that window. None is the main window.
    pub fn asks_elsewhere(&self) -> Option<Option<u64>> {
        (self.modal() && self.asker != self.here).then_some(self.asker)
    }
    /// Bring a window to the front after this frame.
    pub fn raise(&mut self, window: Option<u64>) {
        self.raised = Some(
            window
                .and_then(|id| self.index_of(id))
                .and_then(|i| self.tabs[i].window.as_ref())
                .map_or(ViewportId::ROOT, Window::viewport),
        )
    }
    fn raise_now(&mut self, ctx: &egui::Context) {
        if let Some(id) = self.raised.take() {
            ctx.send_viewport_cmd_to(id, ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd_to(id, ViewportCommand::Focus);
            ctx.request_repaint_of(id)
        }
    }
    /// Give a tab a window of its own. `drop` is where the user let go of the tab, in the main
    /// window.
    pub fn detach(&mut self, id: u64, drop: Option<Pos2>, ctx: &egui::Context) {
        let Some(i) = self.index_of(id) else { return };
        if self.tabs[i].window.is_some() || self.tabs[i].owner.is_some() {
            return;
        }
        if let Some(why) = stays(&self.tabs[i]) {
            self.notice = why.into();
            return;
        }
        if ctx.embed_viewports() {
            self.notice = "This system does not support more windows.".into();
            return;
        }
        let key = workspace::key(&self.tabs[i].profile);
        let old = self.local.windows.iter().find(|s| s.key == key).cloned();
        let zoom = ctx.zoom_factor();
        let (scale, main) = ctx.input(|i| (i.pixels_per_point, i.viewport().outer_rect));
        let inner = ctx.input(|i| i.viewport().inner_rect);
        let pixel = |p: Pos2| [p.x, p.y].map(|n| (n * scale).round() as i32);
        // Put the title bar under the pointer, or show the new window a little lower.
        let usual = match (drop, inner) {
            (Some(p), Some(r)) => Some(pixel(r.min + p.to_vec2() - vec2(110., 14.))),
            _ => main.map(|r| {
                let step = 32. * (1 + self.apart().len() % 6) as f32;
                pixel(r.min + Vec2::splat(step))
            }),
        };
        let fine = |n: f32, low: f32| (low..=8000.).contains(&n);
        let spot = old.filter(|s| fine(s.width, SMALLEST[0]) && fine(s.height, SMALLEST[1]));
        let [width, height] = spot.as_ref().map_or(USUAL, |s| [s.width, s.height]);
        let at = match (&spot, drop) {
            (Some(s), None) => Some([s.x, s.y]),
            _ => usual,
        };
        let monitors = monitors();
        let native = scale / zoom;
        let mut size = vec2(width, height);
        let at = at.filter(|_| !monitors.is_empty()).map(|at| {
            let want = [width, height].map(|n| (n * native).round() as i32);
            let (at, fit) = reachable(at, want, &monitors);
            size = vec2(fit[0] as f32, fit[1] as f32) / native;
            at
        });
        self.last_window += 1;
        // The builder counts in points, which include the zoom.
        let window = Window {
            serial: self.last_window,
            title: String::new(),
            at,
            first: at.map(|[x, y]| pos2(x as f32, y as f32) / scale),
            size: size / zoom,
            maximized: spot.is_some_and(|s| s.maximized) && drop.is_none(),
            tries: 3,
            spot: None,
            focused: false,
            refocus: true,
            native: None,
            waits: 0,
            files: self.side == Side::Files && self.tabs.iter().any(|t| t.owner == Some(id)),
            toasts: Default::default(),
        };
        let order = self.strip_order();
        let next = order
            .iter()
            .find(|&&n| n > i)
            .or(order.iter().rev().find(|&&n| n < i))
            .copied();
        if let View::Desktop(d) = &mut self.tabs[i].term {
            // Out of the main window until the new one is there.
            if let Err(e) = d.park() {
                self.error = format!("{e:#}");
                return;
            }
        }
        self.tabs[i].window = Some(window);
        self.tabs[i].news = false;
        self.dock = self.dock.filter(|d| *d != id);
        self.leave_layouts(&[id]);
        if self.active == i {
            match next {
                Some(n) if !self.home => self.activate(n),
                Some(n) => self.active = n,
                None => self.home = true,
            }
        }
        ctx.request_repaint_of(ViewportId::ROOT)
    }
    /// Put a tab back in the strip of the main window.
    pub fn attach(&mut self, id: u64) {
        let Some(i) = self.index_of(id) else { return };
        if self.tabs[i].window.is_none() {
            return;
        }
        self.keep_spot(i);
        if let View::Desktop(d) = &mut self.tabs[i].term {
            // Windows destroys a control together with the window around it.
            if let Err(e) = d.park() {
                self.error = format!("{e:#}");
                return;
            }
        }
        let files = self.tabs[i].window.take().is_some_and(|w| w.files);
        self.save_local();
        if self.asker == Some(id) {
            self.asker = None
        }
        if self.tabs[i].shell() {
            // It can be waiting for a password.
            self.leave_multi(id)
        }
        self.activate(i);
        if files {
            self.side = Side::Files
        }
        self.raise(None)
    }
    /// Take tabs out of the split and MultiExec.
    pub fn leave_layouts(&mut self, ids: &[u64]) {
        if let Some(mut s) = self.split.take() {
            s.ids.retain(|id| !ids.contains(id));
            if s.ids.len() > 1 {
                s.columns = s.columns.min(s.ids.len());
                self.split = Some(s)
            }
        }
        if let Some(m) = &mut self.multi {
            m.skip.retain(|id| !ids.contains(id))
        }
        if !self.tabs.iter().any(Tab::in_grid) {
            self.multi = None
        }
    }
    /// Remember where the window of this tab is.
    pub fn keep_spot(&mut self, i: usize) {
        let Some(spot) = self.tabs[i].window.as_ref().and_then(|w| w.spot.clone()) else {
            return;
        };
        let spot = Spot {
            key: workspace::key(&self.tabs[i].profile),
            ..spot
        };
        self.local.windows.retain(|s| s.key != spot.key);
        self.local.windows.insert(0, spot);
        self.local.windows.truncate(REMEMBERED)
    }
    /// Forget who asked when the question or the window is gone.
    pub fn check_asker(&mut self) {
        if self
            .asker
            .is_some_and(|id| !self.modal() || !self.apart().iter().any(|&i| self.tabs[i].id == id))
        {
            self.asker = None
        }
    }
    /// The end of every frame of the main window: keep the other windows open.
    pub fn show_windows(&mut self, ctx: &egui::Context) {
        let mut open = Vec::new();
        let icon = self.icon.clone();
        for t in &mut self.tabs {
            let label = t.label();
            let desktop = matches!(t.term, View::Desktop(_));
            let Some(w) = &mut t.window else { continue };
            if w.title.is_empty() {
                w.title = if desktop {
                    w.marker()
                } else {
                    window_title(&label)
                }
            }
            let id = t.id;
            open.push(w.viewport());
            let mut builder = w.builder();
            builder.icon.clone_from(&icon);
            ctx.show_viewport_deferred(w.viewport(), builder, move |ctx, _| {
                with(|a| a.window(ctx, id))
            });
        }
        wake::set(open);
        self.raise_now(ctx)
    }
    /// One frame of the window of a tab.
    pub fn window(&mut self, ctx: &egui::Context, id: u64) {
        let there = self
            .index_of(id)
            .is_some_and(|i| self.tabs[i].window.is_some());
        if there {
            let asked = self.modal();
            let before = self.seen_from_main(id);
            self.here = Some(id);
            self.sent_home = false;
            self.draw_window(ctx, id);
            self.here = None;
            if !asked && self.modal() && !self.sent_home {
                self.asker = Some(id);
                ctx.request_repaint()
            }
            if asked != self.modal() || self.sent_home || before != self.seen_from_main(id) {
                ctx.request_repaint_of(ViewportId::ROOT)
            }
            self.raise_now(ctx)
        }
        let open = self
            .index_of(id)
            .is_some_and(|i| self.tabs[i].window.is_some());
        if !open {
            // The main window removes this one in its next frame, but it can be minimized.
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            ctx.request_repaint_of(ViewportId::ROOT)
        }
    }
    /// What the main window shows about a tab in another window.
    fn seen_from_main(&self, id: u64) -> Option<(String, bool)> {
        let t = &self.tabs[self.index_of(id)?];
        Some((t.label(), t.ended.is_some()))
    }
    fn draw_window(&mut self, ctx: &egui::Context, id: u64) {
        let Some(i) = self.index_of(id) else { return };
        self.watch_vault(ctx);
        self.track(ctx, i);
        for t in self.tabs.iter_mut().filter(|t| t.goes_with(&[id])) {
            t.poll(ctx)
        }
        self.ring(ctx, i);
        if matches!(self.tabs[i].term, View::Desktop(_)) {
            // It reports most changes. The main window asks at the same pace.
            ctx.request_repaint_after(Duration::from_secs(2));
            if self.tabs[i].window.as_ref().is_some_and(|w| w.waits > 100) {
                self.error = "Could not show the remote desktop in its own window.".into();
                self.attach(id);
                return;
            }
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            // Like the cross of a tab: end the session, and ask first when it still runs.
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            match self.asks_elsewhere() {
                Some(window) => self.raise(window),
                None => self.close(vec![id]),
            }
            if self.index_of(id).is_none() {
                return;
            }
        }
        let enabled = self.asker != Some(id) || !self.modal();
        if enabled {
            self.keys(ctx)
        }
        // The command can have moved the tab.
        let Some(i) = self.index_of(id).filter(|&i| self.tabs[i].window.is_some()) else {
            return;
        };
        egui::TopBottomPanel::top("window bar").show(ctx, |ui| {
            if !enabled {
                appearance::dim(ui)
            }
            self.window_bar(ui, i)
        });
        let files = self
            .tabs
            .iter()
            .position(|t| t.owner == Some(id))
            .filter(|_| self.tabs[i].window.as_ref().is_some_and(|w| w.files));
        if let Some(n) = files {
            let most = (ctx.screen_rect().width() - 240.).clamp(200., 560.);
            egui::SidePanel::left("window files")
                .default_width(340_f32.min(most))
                .width_range(200. ..=most)
                .show(ctx, |ui| {
                    let area = ui.available_rect_before_wrap();
                    ui.allocate_rect(area, egui::Sense::hover());
                    let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(area));
                    inner.set_clip_rect(area.expand(3.).intersect(ui.clip_rect()));
                    self.docked_files(&mut inner, n, enabled)
                });
        }
        let paper = workspace::paper(&ctx.style().visuals);
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(paper))
            .show(ctx, |ui| {
                if !enabled {
                    appearance::dim(ui)
                }
                // Closing or moving the files can change the positions.
                let Some(i) = self.index_of(id).filter(|&i| self.tabs[i].window.is_some()) else {
                    return;
                };
                let listens = enabled && !menu_open(ctx);
                let idle = ctx.memory(|m| m.focused().is_none());
                let w = self.tabs[i].window.as_mut().expect("checked above");
                let wanted = listens && std::mem::take(&mut w.refocus);
                let focus = wanted || listens && idle;
                let native = w.handle();
                if wanted {
                    if let Some(d) = self.desktop() {
                        d.focus()
                    }
                }
                self.single(ui, native, i, focus, listens, enabled)
            });
        self.typed();
        self.logins(|t| t.goes_with(&[id]));
        if self.asker == Some(id) {
            self.dialogs(ctx)
        }
        let (notice, error) = (
            std::mem::take(&mut self.notice),
            if self.shows_errors() {
                String::new()
            } else {
                std::mem::take(&mut self.error)
            },
        );
        let Some(i) = self.index_of(id) else { return };
        let Some(w) = &mut self.tabs[i].window else {
            // Say it in the main window instead.
            (self.notice, self.error) = (notice, error);
            return;
        };
        for (text, bad) in [(notice, false), (error, true)] {
            if !text.is_empty() {
                w.toasts.push(text, bad)
            }
        }
        w.toasts.show(ctx);
        // After everything else is drawn, so it knows what overlaps.
        if let Some(d) = self.desktop() {
            d.cut(ctx)
        }
        self.window_shot(ctx, id)
    }
    /// Follow the title, focus and place of the window.
    fn track(&mut self, ctx: &egui::Context, i: usize) {
        let title = window_title(&self.tabs[i].label());
        let zoom = ctx.zoom_factor();
        let desktop = matches!(self.tabs[i].term, View::Desktop(_));
        let Some(w) = &mut self.tabs[i].window else {
            return;
        };
        if desktop {
            w.bind(ctx)
        }
        if w.title != title && (!desktop || w.native.is_some()) {
            ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            w.title = title
        }
        let (focused, scale, v) =
            ctx.input(|i| (i.focused, i.pixels_per_point, i.viewport().clone()));
        if focused && !w.focused {
            // egui knows one open list for all windows. It must not keep the keys from this one.
            ctx.memory_mut(|m| m.close_popup())
        }
        w.focused = focused;
        let shown = !v.minimized.unwrap_or(false) && !v.fullscreen.unwrap_or(false);
        let (Some(outer), Some(inner), true) = (v.outer_rect, v.inner_rect, shown) else {
            return;
        };
        let pixel = |n: f32| (n * scale).round() as i32;
        let now = [pixel(outer.min.x), pixel(outer.min.y)];
        let maximized = v.maximized.unwrap_or(false);
        if let Some(at) = w.at.filter(|_| w.tries > 0 && !maximized) {
            w.tries -= 1;
            if (0..2).any(|n| (at[n] - now[n]).abs() > 2) {
                let p = pos2(at[0] as f32, at[1] as f32) / scale;
                ctx.send_viewport_cmd(ViewportCommand::OuterPosition(p));
                ctx.request_repaint();
                return;
            }
            w.tries = 0
        }
        let spot = w.spot.get_or_insert_with(Spot::default);
        spot.maximized = maximized;
        if !maximized || spot.width == 0. {
            [spot.x, spot.y] = now;
            spot.width = inner.width() * zoom;
            spot.height = inner.height() * zoom
        }
    }
    fn window_bar(&mut self, ui: &mut egui::Ui, i: usize) {
        let t = &self.tabs[i];
        let (id, kind) = (t.id, t.profile.kind);
        let (label, shell) = (t.label(), t.shell());
        let recording = self.recording.as_ref().is_some_and(|r| r.tab == id);
        let ctx = ui.ctx().clone();
        ui.horizontal(|ui| {
            ui.set_height(28.);
            let (r, _) = ui.allocate_exact_size(vec2(22., 22.), egui::Sense::hover());
            chrome::kind_icon(ui, r.center(), kind, 0.68, false);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.menu_button("More", |ui| {
                    use commands::entry;
                    for c in [Cmd::Rename, Cmd::Duplicate, Cmd::Reconnect] {
                        entry(ui, self, c)
                    }
                    ui.separator();
                    for c in [
                        Cmd::BrowseFiles,
                        Cmd::FindText,
                        Cmd::CopyOutput,
                        Cmd::SaveOutput,
                        Cmd::Break,
                        Cmd::Record,
                    ] {
                        if self.available(c) {
                            entry(ui, self, c)
                        }
                    }
                    if shell && !self.macros.is_empty() {
                        ui.menu_button("Play macro", |ui| self.macro_list(ui));
                    }
                    ui.separator();
                    entry(ui, self, Cmd::Fullscreen);
                    entry(ui, self, Cmd::CloseTab);
                });
                let back = ui.button("Move back").on_hover_text(format!(
                    "Return this tab to the main window   {}",
                    Cmd::Detach.keys()
                ));
                if back.clicked() {
                    self.run(Cmd::Detach, &ctx)
                }
                if kind == Kind::Ssh && shell {
                    let open = self.tabs.iter().any(|t| t.owner == Some(id))
                        && self.shown_files(id).is_some_and(|f| *f);
                    let r = ui
                        .selectable_label(open, "Files")
                        .on_hover_text("Show the files of this server beside the terminal");
                    if r.clicked() {
                        if open {
                            if let Some(f) = self.shown_files(id) {
                                *f = false
                            }
                        } else {
                            self.run(Cmd::BrowseFiles, &ctx)
                        }
                    }
                }
                self.x11_status(ui);
                if recording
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
                    ui.add(egui::Label::new(appearance::bold(label)).truncate());
                });
            });
        });
    }
    /// Whether the window of this terminal shows its files.
    pub fn shown_files(&mut self, owner: u64) -> Option<&mut bool> {
        let i = self.index_of(owner)?;
        self.tabs[i].window.as_mut().map(|w| &mut w.files)
    }
}
fn window_title(label: &str) -> String {
    format!("{label} - Signalmast Terminals")
}

#[cfg(test)]
mod tests {
    use super::*;
    const TWO: [[i32; 4]; 2] = [[0, 0, 1920, 1040], [1920, 0, 5760, 2100]];

    #[test]
    fn a_window_that_can_be_reached_stays_where_it_was() {
        for at in [[100, 100], [2500, 900], [-300, 0], [1700, 50], [5000, -7]] {
            assert_eq!(reachable(at, [900, 600], &TWO).0, at)
        }
        assert_eq!(reachable([7, 9], [900, 600], &[]), ([7, 9], [900, 600]));
    }
    #[cfg(windows)]
    #[test]
    fn a_native_window_is_found_by_its_title_and_noticed_when_it_closes() {
        use ::windows::{core::*, Win32::UI::WindowsAndMessaging::*};
        // SAFETY: two invisible windows of this thread, destroyed below.
        unsafe {
            let make = |title: PCWSTR| {
                let (x, y, w, h) = (0, 0, 10, 10);
                CreateWindowExW(
                    Default::default(),
                    w!("STATIC"),
                    title,
                    WS_POPUP,
                    x,
                    y,
                    w,
                    h,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap()
            };
            let (other, wanted) = (make(w!("test window 1")), make(w!("test window 12")));
            assert_eq!(find("test window 12"), Some(wanted.0 as isize));
            assert_eq!(find("test window 1"), Some(other.0 as isize));
            assert_eq!(find("test window"), None);
            assert!(alive(wanted.0 as isize));
            DestroyWindow(wanted).unwrap();
            assert!(!alive(wanted.0 as isize) && find("test window 12").is_none());
            DestroyWindow(other).unwrap();
        }
    }
    #[test]
    fn a_window_outside_every_monitor_comes_back() {
        for at in [
            [9000, 100],
            [100, 5000],
            [-3000, -3000],
            [100, -400],
            [-850, 10],
            [40, 1035],
        ] {
            let (p, s) = reachable(at, [900, 600], &TWO);
            assert!(
                p[0] >= 0 && p[1] >= 0 && p[0] + s[0] <= 1920 && p[1] + s[1] <= 1040,
                "{at:?} {p:?}"
            );
        }
    }
    #[test]
    fn a_window_is_no_larger_than_its_monitor() {
        assert_eq!(
            reachable([0, 0], [4000, 3000], &TWO[..1]),
            ([0, 0], [1920, 1040])
        );
        assert_eq!(
            reachable([9000, 0], [4000, 3000], &TWO[..1]),
            ([0, 0], [1920, 1040])
        );
    }
}
