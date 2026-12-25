//! The window manager for separate windows: it gives every X window a window of this computer.
//! With a screen in a tab the remote desktop brings its own window manager.
use super::{
    atoms::{self, *},
    model::{mask::*, *},
    region::Rect,
    server::*,
    tree::configure_event,
    wire::*,
};
use std::collections::HashMap;

pub struct Top {
    pub style: Style,
    pub title: String,
    pub show: Show,
    /// Geometry from before it became maximized or full screen.
    pub popup: bool,
}
#[derive(Default)]
pub struct Wm {
    pub tops: HashMap<u32, Top>,
    pub active: u32,
    /// When the last X window lost the keyboard.
    pub left: Option<std::time::Instant>,
    cascade: i32,
    /// The change comes from this computer, so do not send it back.
    quiet: bool,
}
const TITLE: i32 = 32;
/// Windows allows 10,000 windows and menus for a whole program.
const MOST_TOPS: usize = 1000;

/// Text of a property, safe to show in a title bar.
pub fn text(p: &Prop) -> String {
    let s = match std::str::from_utf8(&p.data) {
        Ok(s) => s.to_owned(),
        Err(_) => p.data.iter().map(|b| *b as char).collect(),
    };
    // Marks for the writing direction could move or hide the name of the session after it.
    let turns = |c: char| matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    s.chars()
        .filter(|c| !c.is_control() && !turns(*c))
        .take(200)
        .collect()
}

impl Server {
    /// Set a property from the display itself.
    pub fn put(&mut self, id: u32, atom: u32, ty: u32, format: u8, data: Vec<u8>) {
        let Some(w) = self.windows.get_mut(&id) else {
            return;
        };
        let old = w.props.iter().position(|p| p.0 == atom);
        let p = Prop { ty, format, data };
        let (was, now) = (old.map_or(0, |i| w.props[i].1.data.len()), p.data.len());
        match old {
            Some(i) if w.props[i].1 == p => return,
            Some(i) => w.props[i].1 = p,
            None => w.props.push((atom, p)),
        }
        self.props = self.props.saturating_sub(was) + now;
        self.property_event(id, atom, false)
    }
    pub fn put_longs(&mut self, id: u32, atom: u32, ty: u32, v: &[u32]) {
        let data = v.iter().flat_map(|v| v.to_ne_bytes()).collect();
        self.put(id, atom, ty, 32, data)
    }
    pub fn property_event(&mut self, id: u32, atom: u32, deleted: bool) {
        let time = self.now();
        let e = Ev::new(
            28,
            0,
            &[F::L(id), F::L(atom), F::L(time), F::B(deleted as u8)],
        );
        self.tell(id, PROPERTY, &e)
    }
    fn message(&mut self, id: u32, ty: u32, data: [u32; 5]) {
        let mut f = vec![F::L(id), F::L(ty)];
        f.extend(data.map(F::L));
        let e = Ev::new(33, 32, &f);
        // Without a mask an event goes to the program that made the window.
        self.send(id >> 21, &e)
    }

    pub fn wm_start(&mut self) {
        let dpi = self.dpi;
        let resources = format!("Xft.dpi:\t{dpi}\nXft.antialias:\t1\nXft.hinting:\t1\nXft.hintstyle:\thintslight\nXft.rgba:\tnone\n");
        self.put(ROOT, RESOURCE_MANAGER, STRING, 8, resources.into());
        let rules = b"evdev\0pc105\0us\0\0\0".to_vec();
        self.put(ROOT, XKB_RULES, STRING, 8, rules);
        if self.rooted {
            return;
        }
        let name = b"Signalmast Terminals".to_vec();
        self.put(HELPER, NET_WM_NAME, UTF8_STRING, 8, name);
        for id in [ROOT, HELPER] {
            self.put_longs(id, NET_SUPPORTING_WM_CHECK, WINDOW, &[HELPER])
        }
        let known = [
            NET_SUPPORTED,
            NET_SUPPORTING_WM_CHECK,
            NET_WM_NAME,
            NET_WM_ICON,
            NET_WM_STATE,
            NET_WM_STATE_FULLSCREEN,
            NET_WM_STATE_MAXIMIZED_VERT,
            NET_WM_STATE_MAXIMIZED_HORZ,
            NET_WM_STATE_ABOVE,
            NET_WM_STATE_HIDDEN,
            NET_WM_STATE_MODAL,
            NET_WM_STATE_FOCUSED,
            NET_WM_WINDOW_TYPE,
            NET_WM_WINDOW_TYPE_NORMAL,
            NET_WM_WINDOW_TYPE_DIALOG,
            NET_WM_WINDOW_TYPE_UTILITY,
            NET_ACTIVE_WINDOW,
            NET_CLOSE_WINDOW,
            NET_CLIENT_LIST,
            NET_FRAME_EXTENTS,
            NET_WORKAREA,
            NET_NUMBER_OF_DESKTOPS,
            NET_CURRENT_DESKTOP,
            NET_DESKTOP_GEOMETRY,
            NET_WM_MOVERESIZE,
        ];
        self.put_longs(ROOT, NET_SUPPORTED, ATOM, &known);
        self.put_longs(ROOT, NET_NUMBER_OF_DESKTOPS, CARDINAL, &[1]);
        self.put_longs(ROOT, NET_CURRENT_DESKTOP, CARDINAL, &[0]);
        let r = &self.windows[&ROOT];
        let (w, h) = (r.w as u32, r.h as u32);
        self.put_longs(ROOT, NET_DESKTOP_GEOMETRY, CARDINAL, &[w, h]);
        self.put_longs(ROOT, NET_WORKAREA, CARDINAL, &[0, 0, w, h]);
        self.put_longs(ROOT, NET_ACTIVE_WINDOW, WINDOW, &[0]);
        self.put_longs(ROOT, NET_CLIENT_LIST, WINDOW, &[]);
        self.selections.insert(
            WM_S0,
            Selection {
                window: HELPER,
                client: 0,
                time: 0,
            },
        );
    }
    fn is_top(&self, id: u32) -> bool {
        !self.rooted && self.wm.tops.contains_key(&id)
    }
    fn longs(&self, id: u32, atom: u32) -> Vec<u32> {
        self.windows
            .get(&id)
            .and_then(|w| w.prop(atom))
            .map(Prop::longs)
            .unwrap_or_default()
    }
    fn style(&self, id: u32) -> Style {
        let mut s = Style::default();
        let Some(w) = self.windows.get(&id) else {
            return s;
        };
        let kinds = self.longs(id, NET_WM_WINDOW_TYPE);
        let kind = |list: &[u32]| kinds.iter().any(|k| list.contains(k));
        s.popup = w.overrides
            || kind(&[
                NET_WM_WINDOW_TYPE_MENU,
                NET_WM_WINDOW_TYPE_POPUP_MENU,
                NET_WM_WINDOW_TYPE_DROPDOWN_MENU,
                NET_WM_WINDOW_TYPE_TOOLTIP,
                NET_WM_WINDOW_TYPE_NOTIFICATION,
                NET_WM_WINDOW_TYPE_COMBO,
            ]);
        let motif = self.longs(id, MOTIF_WM_HINTS);
        let bare = motif.len() >= 3 && motif[0] & 2 != 0 && motif[2] == 0;
        s.frame = !s.popup && !bare && !kind(&[NET_WM_WINDOW_TYPE_SPLASH]);
        let owner = self.longs(id, WM_TRANSIENT_FOR).first().copied();
        s.owner = owner
            .and_then(|o| self.path(o).get(1).copied())
            .filter(|o| *o != id && self.wm.tops.contains_key(o));
        if s.owner.is_none() && s.popup && self.wm.active != id {
            s.owner = Some(self.wm.active).filter(|a| *a != 0)
        }
        s.tool = s.popup || kind(&[NET_WM_WINDOW_TYPE_UTILITY, NET_WM_WINDOW_TYPE_SPLASH]);
        s.above = self.longs(id, NET_WM_STATE).contains(&NET_WM_STATE_ABOVE);
        let h = self.longs(id, WM_NORMAL_HINTS);
        let at = |i: usize| h.get(i).map_or(0, |v| (*v as i32).clamp(0, 32767));
        let flags = h.first().copied().unwrap_or(0);
        if flags & 0x10 != 0 {
            s.min = Some((at(5), at(6)))
        }
        if flags & 0x20 != 0 {
            s.max = Some((at(7).max(1), at(8).max(1)))
        }
        if flags & 0x40 != 0 && (at(9) > 1 || at(10) > 1) {
            let base = if flags & 0x100 != 0 {
                (at(15), at(16))
            } else {
                s.min.unwrap_or((0, 0))
            };
            s.step = Some((base.0, base.1, at(9).max(1), at(10).max(1)));
            s.min = s.min.or(Some(base))
        }
        s.fixed = s.min.is_some() && s.min == s.max;
        s
    }
    fn wm_title(&self, id: u32) -> String {
        let w = &self.windows[&id];
        w.prop(NET_WM_NAME)
            .or(w.prop(atoms::WM_NAME))
            .map(text)
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| "X11 window".into())
    }
    /// Move a place outside all monitors back, so that the title bar stays in reach.
    fn reachable(&self, x: i32, y: i32, width: i32) -> (i32, i32) {
        let inside = self
            .monitors
            .iter()
            .any(|m| !m.and(&Rect::new(x, y - TITLE, width, TITLE)).empty() && y >= m.y1);
        if inside {
            return (x, y);
        }
        let screen = self.monitors.first().copied().unwrap_or_default();
        (
            x.clamp(screen.x1, (screen.x2 - 80).max(screen.x1)),
            y.clamp(screen.y1, (screen.y2 - 80).max(screen.y1)),
        )
    }
    pub fn wm_full(&self) -> bool {
        self.wm.tops.len() >= MOST_TOPS
    }
    /// Choose the place of a new window before its program hears that it is visible.
    pub fn wm_before_map(&mut self, id: u32) {
        let style = self.style(id);
        let w = &self.windows[&id];
        let flags = self
            .longs(id, WM_NORMAL_HINTS)
            .first()
            .copied()
            .unwrap_or(0);
        let state = self.longs(id, NET_WM_STATE);
        let hints = self.longs(id, WM_HINTS);
        let show = if hints.len() > 2 && hints[0] & 2 != 0 && hints[2] == 3 {
            Show::Minimized
        } else {
            state_show(&state)
        };
        if !w.overrides {
            let placed = flags & 5 != 0 && (w.x, w.y) != (0, 0);
            let (mut x, mut y, ww, wh) = (w.x, w.y, w.w, w.h);
            let screen = self.monitors.first().copied().unwrap_or_default();
            if !placed {
                match style.owner.and_then(|o| self.windows.get(&o)) {
                    Some(o) => {
                        x = o.x + (o.w - ww) / 2;
                        y = o.y + (o.h - wh) / 2
                    }
                    None => {
                        let n = self.wm.cascade % 10;
                        self.wm.cascade += 1;
                        x = screen.x1 + 80 + n * 36;
                        y = screen.y1 + 80 + n * 36;
                        x = x.min(screen.x2 - ww - 16).max(screen.x1 + 8);
                        y = y.min(screen.y2 - wh - 48).max(screen.y1)
                    }
                }
            }
            (x, y) = self.reachable(x, y, ww);
            if style.frame
                && !self
                    .monitors
                    .iter()
                    .any(|m| m.y1 + TITLE <= y && m.has(m.x1, y))
            {
                y += TITLE
            }
            if let Some(w) = self.windows.get_mut(&id) {
                (w.x, w.y) = (x, y)
            }
        }
        let title = self.wm_title(id);
        let popup = style.popup;
        self.wm.tops.insert(
            id,
            Top {
                style,
                title,
                show,
                popup,
            },
        );
    }
    pub fn wm_mapped(&mut self, id: u32) {
        let Some(w) = self.windows.get(&id) else {
            return;
        };
        let Some(frame) = w.canvas.as_ref().and_then(|c| c.frame.clone()) else {
            return;
        };
        let area = Rect::new(w.x, w.y, w.w + 2 * w.bw, w.h + 2 * w.bw);
        let geometry = (w.x, w.y, w.w, w.h, w.bw);
        let (overrides, shape) = (w.overrides, w.shape[0].clone());
        let bw = w.bw;
        {
            let mut f = lock(&frame);
            f.w = area.w() as usize;
            f.h = area.h() as usize;
            f.data = vec![0xffffff; f.w * f.h];
        }
        let Some(t) = self.wm.tops.get(&id) else {
            return;
        };
        let (title, style, show, popup) = (t.title.clone(), t.style.clone(), t.show, t.popup);
        let hints = self.longs(id, WM_HINTS);
        let wants = !(hints.len() > 1 && hints[0] & 1 != 0 && hints[1] == 0)
            || self.longs(id, WM_PROTOCOLS).contains(&WM_TAKE_FOCUS);
        self.host.run(Cmd::Open {
            id,
            frame,
            title,
            style,
            area,
            show,
            active: !popup && wants && show != Show::Minimized,
        });
        if let Some(s) = shape {
            let s = s.shifted(bw, bw).rects().to_vec();
            self.host.run(Cmd::Shape(id, Some(s)))
        }
        if !overrides {
            self.send_icon(id);
            self.put_longs(id, atoms::WM_STATE, atoms::WM_STATE, &[1, 0]);
            self.frame_extents(id);
            let e = configure_event(id, id, 0, geometry, false);
            self.tell(id, STRUCTURE, &e)
        }
        self.wm_changed()
    }
    fn frame_extents(&mut self, id: u32) {
        let frame = self.wm.tops.get(&id).is_some_and(|t| t.style.frame);
        let v = if frame { [8, 8, 31, 8] } else { [0; 4] };
        self.put_longs(id, NET_FRAME_EXTENTS, CARDINAL, &v)
    }
    pub fn wm_unmapped(&mut self, id: u32) {
        if self.wm.tops.remove(&id).is_none() {
            return;
        }
        self.host.run(Cmd::Close(id));
        if self.wm.active == id {
            self.wm.active = 0
        }
        self.put_longs(id, atoms::WM_STATE, atoms::WM_STATE, &[0, 0]);
        self.wm_changed()
    }
    fn wm_changed(&mut self) {
        let mut list: Vec<u32> = self
            .wm
            .tops
            .iter()
            .filter(|(_, t)| !t.popup)
            .map(|t| *t.0)
            .collect();
        list.sort_unstable();
        self.put_longs(ROOT, NET_CLIENT_LIST, WINDOW, &list);
        self.report()
    }
    pub fn wm_list(&self) -> Vec<(u32, String)> {
        let mut l: Vec<_> = self
            .wm
            .tops
            .iter()
            .filter(|(_, t)| !t.popup)
            .map(|(id, t)| (*id, t.title.clone()))
            .collect();
        l.sort_unstable();
        l
    }
    /// What a program may do with the geometry of its own window.
    pub fn wm_configure(
        &mut self,
        id: u32,
        values: u16,
        (mut x, mut y, w, h): (i32, i32, i32, i32),
    ) -> (i32, i32, i32, i32) {
        let _ = values;
        let win = &self.windows[&id];
        let keep = (win.x, win.y, win.w, win.h);
        if !win.overrides && (x, y) != (win.x, win.y) && self.wm.tops.contains_key(&id) {
            (x, y) = self.reachable(x, y, w)
        }
        match self.wm.tops.get(&id) {
            // A window that fills the screen keeps its size.
            Some(t) if matches!(t.show, Show::Full | Show::Maximized) => {
                self.synthetic(id);
                keep
            }
            Some(_) if (x, y, w, h) == keep && !win.overrides => {
                self.synthetic(id);
                keep
            }
            _ => (x, y, w, h),
        }
    }
    fn synthetic(&mut self, id: u32) {
        let w = &self.windows[&id];
        let e = configure_event(id, id, 0, (w.x, w.y, w.w, w.h, w.bw), w.overrides);
        self.tell(id, STRUCTURE, &e)
    }
    /// The program moved or resized its window.
    pub fn wm_moved(&mut self, id: u32) {
        if self.wm.quiet || !self.is_top(id) {
            return;
        }
        let w = &self.windows[&id];
        let r = Rect::new(w.x, w.y, w.w + 2 * w.bw, w.h + 2 * w.bw);
        self.host.run(Cmd::Place(id, r))
    }
    pub fn wm_restacked(&mut self, id: u32, raised: bool) {
        if self.is_top(id) {
            self.host.run(if raised {
                Cmd::Raise(id)
            } else {
                Cmd::Lower(id)
            })
        }
    }
    /// The user moved or resized a window.
    pub fn wm_placed(&mut self, id: u32, r: Rect) {
        if !self.is_top(id) {
            return;
        }
        let bw = self.windows[&id].bw;
        let (w, h) = (r.w() - 2 * bw, r.h() - 2 * bw);
        if w <= 0 || h <= 0 {
            return;
        }
        self.wm.quiet = true;
        let _ = self.configure(id, (r.x1, r.y1, w, h, bw), false);
        self.wm.quiet = false
    }
    pub fn wm_shown(&mut self, id: u32, show: Show) {
        let Some(t) = self.wm.tops.get_mut(&id) else {
            return;
        };
        if t.show == show {
            return;
        }
        t.show = show;
        let iconic = show == Show::Minimized;
        self.put_longs(
            id,
            atoms::WM_STATE,
            atoms::WM_STATE,
            &[if iconic { 3 } else { 1 }, 0],
        );
        self.write_state(id)
    }
    fn write_state(&mut self, id: u32) {
        let Some(t) = self.wm.tops.get(&id) else {
            return;
        };
        let mine = [
            NET_WM_STATE_FULLSCREEN,
            NET_WM_STATE_MAXIMIZED_VERT,
            NET_WM_STATE_MAXIMIZED_HORZ,
            NET_WM_STATE_HIDDEN,
            NET_WM_STATE_FOCUSED,
        ];
        let show = t.show;
        let mut s = self.longs(id, NET_WM_STATE);
        s.retain(|a| !mine.contains(a));
        match show {
            Show::Full => s.push(NET_WM_STATE_FULLSCREEN),
            Show::Maximized => s.extend([NET_WM_STATE_MAXIMIZED_VERT, NET_WM_STATE_MAXIMIZED_HORZ]),
            Show::Minimized => s.push(NET_WM_STATE_HIDDEN),
            Show::Normal => {}
        }
        if self.wm.active == id {
            s.push(NET_WM_STATE_FOCUSED)
        }
        self.put_longs(id, NET_WM_STATE, ATOM, &s)
    }
    /// The user closes a window.
    pub fn wm_close(&mut self, id: u32) {
        if !self.windows.contains_key(&id) {
            return;
        }
        if self.longs(id, WM_PROTOCOLS).contains(&WM_DELETE_WINDOW) {
            let t = self.now();
            self.message(id, WM_PROTOCOLS, [WM_DELETE_WINDOW, t, 0, 0, 0])
        } else {
            self.kill(id >> 21)
        }
    }
    pub fn kill(&mut self, client: u32) {
        if let Some(c) = self.clients.get_mut(&client) {
            c.alive = false
        }
        self.resume(client)
    }
    /// Another window of this computer has the keyboard now. 0 is a window without X.
    pub fn wm_focus(&mut self, id: u32) {
        if self.rooted {
            if id == 0 {
                self.release_keys()
            }
            return;
        }
        let id = if self.is_top(id) { id } else { 0 };
        let old = std::mem::replace(&mut self.wm.active, id);
        if old != 0 && old != self.wm.active {
            self.write_state(old)
        }
        if id == 0 {
            if old != 0 {
                self.wm.left = Some(std::time::Instant::now())
            }
            self.release_keys();
            // A click elsewhere closes an open menu, as it would on a full X screen.
            let grab = self.input.pointer_grab.as_ref();
            if grab.is_some_and(|g| !g.implicit) && !self.input.pointer.inside {
                self.allow_all();
                for down in [true, false] {
                    self.take_input(Input::Button(1, down))
                }
            }
            let now = self.now();
            self.set_focus(0, 0, now, 0);
            self.put_longs(ROOT, NET_ACTIVE_WINDOW, WINDOW, &[0]);
            return;
        }
        if !self.is_top(id) {
            return;
        }
        self.write_state(id);
        self.put_longs(ROOT, NET_ACTIVE_WINDOW, WINDOW, &[id]);
        if self.input.focus > 1 && self.inside(self.input.focus, id) {
            return;
        }
        let hints = self.longs(id, WM_HINTS);
        let input = !(hints.len() > 1 && hints[0] & 1 != 0 && hints[1] == 0);
        let now = self.now();
        if input && self.windows[&id].viewable {
            self.set_focus(id, 2, now, 0)
        }
        if self.longs(id, WM_PROTOCOLS).contains(&WM_TAKE_FOCUS) {
            self.message(id, WM_PROTOCOLS, [WM_TAKE_FOCUS, now, 0, 0, 0])
        }
    }
    fn allow_all(&mut self) {
        let c = self.input.pointer_grab.as_ref().map(|g| g.client);
        if let Some(c) = c {
            self.allow(c, 6)
        }
    }
    /// A program moved the X focus to another window. The real window follows, but only
    /// between windows of this display, so it cannot take keys meant for something else.
    pub fn wm_focused(&mut self, w: u32) {
        if self.rooted || w < 2 || self.wm.active == 0 {
            return;
        }
        if let Some(&top) = self.path(w).get(1) {
            if top != self.wm.active && self.wm.tops.get(&top).is_some_and(|t| !t.popup) {
                self.host.run(Cmd::Activate(top))
            }
        }
    }
    pub fn wm_restyle(&mut self, id: u32) {
        if !self.is_top(id) {
            return;
        }
        let style = self.style(id);
        let Some(t) = self.wm.tops.get_mut(&id) else {
            return;
        };
        if t.style != style {
            // The owner of a menu stays the window that opened it.
            let style = Style {
                owner: style.owner.or(t.style.owner),
                ..style
            };
            t.style = style.clone();
            self.host.run(Cmd::Style(id, style));
            self.frame_extents(id)
        }
    }
    pub fn wm_property(&mut self, id: u32, atom: u32) {
        if !self.is_top(id) {
            return;
        }
        match atom {
            atoms::WM_NAME | NET_WM_NAME => {
                let title = self.wm_title(id);
                let Some(t) = self.wm.tops.get_mut(&id) else {
                    return;
                };
                if t.title != title {
                    t.title = title.clone();
                    self.host.run(Cmd::Title(id, title));
                    self.report()
                }
            }
            WM_NORMAL_HINTS | MOTIF_WM_HINTS | NET_WM_WINDOW_TYPE | WM_TRANSIENT_FOR => {
                self.wm_restyle(id)
            }
            NET_WM_ICON => self.send_icon(id),
            _ => {}
        }
    }
    fn send_icon(&mut self, id: u32) {
        let v = self.longs(id, NET_WM_ICON);
        let mut best: Option<(i32, i32, &[u32])> = None;
        let mut rest = &v[..];
        while let [w, h, more @ ..] = rest {
            let n = (*w as u64) * (*h as u64);
            if n == 0 || *w > 1024 || *h > 1024 || n > more.len() as u64 {
                break;
            }
            let (pixels, next) = more.split_at(n as usize);
            let better = best.map_or(true, |b| {
                let far = |w: i32| (w - 48).abs();
                far(*w as i32) < far(b.0)
            });
            if better {
                best = Some((*w as i32, *h as i32, pixels))
            }
            rest = next
        }
        if let Some((w, h, p)) = best {
            let p = p.to_vec();
            self.host.run(Cmd::Icon(id, w, h, p))
        }
    }
    /// A request to the window manager, sent to the root window.
    pub fn wm_message(&mut self, id: u32, ty: u32, d: &[u32]) {
        if !self.is_top(id) || d.len() < 5 {
            return;
        }
        match ty {
            NET_ACTIVE_WINDOW if self.wm.active != 0 => self.host.run(Cmd::Activate(id)),
            NET_CLOSE_WINDOW => self.wm_close(id),
            atoms::WM_CHANGE_STATE if d[0] == 3 => self.host.run(Cmd::Show(id, Show::Minimized)),
            NET_WM_MOVERESIZE => {
                if d[2] == 11 {
                    return;
                }
                // The real window takes over the pointer from here.
                self.end_grabs_of(id >> 21);
                for b in 1..=3 {
                    self.take_input(Input::Button(b, false))
                }
                self.host.run(Cmd::Drag(id, d[2]))
            }
            NET_WM_STATE => {
                let mut s = self.longs(id, NET_WM_STATE);
                for a in [d[1], d[2]] {
                    if a == 0 {
                        continue;
                    }
                    let has = s.contains(&a);
                    let want = match d[0] {
                        0 => false,
                        1 => true,
                        _ => !has,
                    };
                    s.retain(|b| *b != a);
                    if want {
                        s.push(a)
                    }
                }
                let show = state_show(&s);
                self.put_longs(id, NET_WM_STATE, ATOM, &s);
                let Some(t) = self.wm.tops.get_mut(&id) else {
                    return;
                };
                if t.show != show && t.show != Show::Minimized {
                    t.show = show;
                    self.host.run(Cmd::Show(id, show))
                }
                self.wm_restyle(id)
            }
            _ => {}
        }
    }
    pub fn wm_shape(&mut self, id: u32) {
        if !self.is_top(id) {
            return;
        }
        let w = &self.windows[&id];
        let s = w.shape[0]
            .as_ref()
            .map(|s| s.shifted(w.bw, w.bw).rects().to_vec());
        self.host.run(Cmd::Shape(id, s))
    }

    /// The monitors of this computer changed.
    pub fn new_screen(&mut self, w: i32, h: i32, monitors: Vec<Rect>) {
        if self.rooted || monitors.is_empty() {
            return;
        }
        let (w, h) = (w.clamp(64, 16384), h.clamp(64, 16384));
        if let Some(root) = self.windows.get_mut(&ROOT) {
            (root.w, root.h) = (w, h)
        }
        self.monitors = monitors;
        self.config_time = self.now();
        let (lw, lh) = (w as u32, h as u32);
        self.put_longs(ROOT, NET_DESKTOP_GEOMETRY, CARDINAL, &[lw, lh]);
        self.put_longs(ROOT, NET_WORKAREA, CARDINAL, &[0, 0, lw, lh]);
        let e = configure_event(ROOT, ROOT, 0, (0, 0, w, h, 0), false);
        self.tell(ROOT, STRUCTURE, &e);
        self.screen_changed()
    }
    /// The tab with a whole screen has another size.
    pub fn resize_root(&mut self, w: i32, h: i32) {
        let (w, h) = (w.clamp(64, 16384), h.clamp(64, 16384));
        let root = &self.windows[&ROOT];
        if !self.rooted || (root.w, root.h) == (w, h) {
            return;
        }
        let Ok(new) = self.pix(w, h, 24) else { return };
        let Some(root) = self.windows.get_mut(&ROOT) else {
            return;
        };
        (root.w, root.h) = (w, h);
        let old = root.canvas.as_mut().map(|c| {
            c.dirty = vec![new.borrow().area()];
            std::mem::replace(&mut c.pix, new)
        });
        self.monitors = vec![Rect::new(0, 0, w, h)];
        self.config_time = self.now();
        self.revalidate(ROOT, None, old);
        let e = configure_event(ROOT, ROOT, 0, (0, 0, w, h, 0), false);
        self.tell(ROOT, STRUCTURE, &e);
        self.screen_changed();
        self.host.run(Cmd::Resized)
    }
}
fn state_show(s: &[u32]) -> Show {
    if s.contains(&NET_WM_STATE_FULLSCREEN) {
        Show::Full
    } else if s.contains(&NET_WM_STATE_MAXIMIZED_VERT) && s.contains(&NET_WM_STATE_MAXIMIZED_HORZ) {
        Show::Maximized
    } else {
        Show::Normal
    }
}
