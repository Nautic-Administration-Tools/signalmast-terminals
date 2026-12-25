//! Pointer and keyboard: which program hears about a key or a click, and grabs.
//! Only input of the X windows arrives here, never keys typed in other parts of Signalmast.
use super::{
    model::{mask::*, *},
    server::*,
    wire::*,
};
use std::rc::Rc;

pub struct State {
    pub pointer: Pointer,
    pub pressed: u32,
    pub down: [u8; 32],
    pub base: u8,
    pub latched: u8,
    pub locked: u8,
    /// This computer reports the lock keys itself.
    pub real_locks: bool,
    pub focus: u32,
    pub revert: u8,
    pub focus_time: u32,
    pub pointer_grab: Option<Grab>,
    pub key_grab: Option<Grab>,
    pub grab_time: u32,
    pub key_grab_time: u32,
    pub passive: Vec<Passive>,
    pub freeze: Freeze,
    hint: Option<(u32, u32)>,
    repeating: bool,
    pub look: Option<Look>,
    pub last: std::time::Instant,
}
impl State {
    pub fn new(x: i32, y: i32) -> Self {
        Self {
            pointer: Pointer {
                x,
                y,
                window: ROOT,
                buttons: 0,
                inside: false,
            },
            pressed: 0,
            down: [0; 32],
            base: 0,
            latched: 0,
            locked: 0,
            real_locks: false,
            focus: 1,
            revert: 0,
            focus_time: 0,
            pointer_grab: None,
            key_grab: None,
            grab_time: 0,
            key_grab_time: 0,
            passive: vec![],
            freeze: Default::default(),
            hint: None,
            repeating: false,
            look: None,
            last: std::time::Instant::now(),
        }
    }
    pub fn mods(&self) -> u16 {
        (self.base | self.latched | self.locked) as u16
    }
    pub fn state(&self) -> u16 {
        self.mods() | self.pointer.buttons
    }
    pub fn is_down(&self, k: u8) -> bool {
        self.down[k as usize / 8] & (1 << (k % 8)) != 0
    }
}
/// A device event in both protocols.
#[derive(Clone, Copy)]
pub struct What {
    pub code: u8,
    pub detail: u8,
    pub mask: u32,
    pub time: u32,
    pub state: u16,
}
impl What {
    /// The XInput 2 event with the same meaning.
    fn xi(&self) -> u16 {
        self.code as u16
    }
    fn key(&self) -> bool {
        self.code < 4
    }
}

impl Server {
    pub fn take_input(&mut self, i: Input) {
        self.input.last = std::time::Instant::now();
        let f = &self.input.freeze;
        let hold = match i {
            Input::Motion(..) | Input::Leave | Input::Button(..) => f.pointer,
            Input::Key(..) | Input::Sym(..) => f.keys,
            _ => false,
        };
        if hold {
            if self.input.freeze.queue.len() < 5000 {
                self.input.freeze.queue.push_back(i)
            }
            return;
        }
        match i {
            Input::Motion(w, x, y) => self.motion(w, x, y),
            Input::Leave => {
                self.input.pointer.inside = false;
                self.enter(ROOT)
            }
            Input::Button(b, down) => self.button(b, down, None),
            Input::Key(k, down) => self.key(k, down),
            Input::Sym(down, sym) => self.symbol(down, sym),
            Input::Locks(caps, num) => {
                self.input.real_locks = true;
                let locks = (caps as u8 * 2) | (num as u8 * 16);
                if self.input.locked & 0x12 != locks {
                    self.input.locked = self.input.locked & !0x12 | locks;
                    self.xkb_state(0, 0)
                }
            }
            Input::Focus(w) => self.wm_focus(w),
            Input::Placed(w, r) => self.wm_placed(w, r),
            Input::Shown(w, s) => self.wm_shown(w, s),
            Input::Close(w) => self.wm_close(w),
            Input::Activate(w) => self.host.run(Cmd::Activate(w)),
            Input::Clipboard(t) => self.local_clipboard(t),
            Input::Keymap => {
                if let Some(k) = self.host.keymap() {
                    self.new_keymap(k)
                }
            }
            Input::Resize(w, h) => self.resize_root(w, h),
            Input::Screen(w, h, m) => self.new_screen(w, h, m),
        }
    }

    /// Deepest window under the pointer.
    fn pick(&self, top: u32) -> u32 {
        let (px, py) = (self.input.pointer.x, self.input.pointer.y);
        let within = |id: u32, x: i32, y: i32| {
            let w = &self.windows[&id];
            let (x, y) = (x - w.x - w.bw, y - w.y - w.bw);
            w.mapped
                && x >= -w.bw
                && y >= -w.bw
                && x < w.w + w.bw
                && y < w.h + w.bw
                && w.shape[0].as_ref().map_or(true, |s| s.has(x, y))
                && w.shape[2].as_ref().map_or(true, |s| s.has(x, y))
        };
        let mut at = ROOT;
        let (mut x, mut y) = (px, py);
        let mut first = Some(top).filter(|t| {
            *t != ROOT && self.windows.get(t).is_some_and(|w| w.parent == ROOT) && within(*t, x, y)
        });
        loop {
            let kids = &self.windows[&at].kids;
            let next = first
                .take()
                .or_else(|| kids.iter().rev().copied().find(|k| within(*k, x, y)));
            let Some(k) = next else { return at };
            let w = &self.windows[&k];
            x -= w.x + w.bw;
            y -= w.y + w.bw;
            at = k
        }
    }
    fn motion(&mut self, top: u32, x: i32, y: i32) {
        let (mut x, mut y) = match self.windows.get(&top) {
            Some(w) if top != ROOT => (w.x + x, w.y + y),
            None if top != 0 => return,
            _ => (x, y),
        };
        let root = &self.windows[&ROOT];
        if self.rooted {
            x = x.clamp(0, root.w - 1);
            y = y.clamp(0, root.h - 1)
        }
        let p = &mut self.input.pointer;
        let same = (p.x, p.y) == (x, y) && p.inside;
        let (dx, dy) = (x - p.x, y - p.y);
        (p.x, p.y) = (x, y);
        p.inside = top != 0 || self.rooted;
        let at = self.pick(top);
        self.enter(at);
        if same {
            return;
        }
        self.raw(17, 0, Some((dx, dy)));
        let what = What {
            code: 6,
            detail: 0,
            mask: MOTION
                | (self.input.pointer.buttons as u32 & 0x1f00)
                | if self.input.pressed != 0 {
                    BUTTON_MOTION
                } else {
                    0
                },
            time: self.now(),
            state: self.input.state(),
        };
        self.pointer_event(what);
    }
    /// The pointer is over another window now.
    fn enter(&mut self, at: u32) {
        let from = self.input.pointer.window;
        if from == at {
            return;
        }
        self.input.hint = None;
        self.input.pointer.window = at;
        self.crossings(from, at, 0);
        self.show_cursor()
    }
    /// Look again what is under the pointer after windows moved.
    pub fn repoint(&mut self) {
        if !self.input.pointer.inside {
            return;
        }
        let mut top = self.input.pointer.window;
        while top != ROOT && self.windows.get(&top).is_some_and(|w| w.parent != ROOT) {
            top = self.windows[&top].parent
        }
        let at = self.pick(top);
        self.enter(at)
    }
    fn button(&mut self, b: u8, down: bool, below: Option<u32>) {
        if b == 0 || b > 24 {
            return;
        }
        let bit = 1u32 << b;
        if (self.input.pressed & bit != 0) == down && below.is_none() {
            return;
        }
        self.input.hint = None;
        let what = What {
            code: if down { 4 } else { 5 },
            detail: b,
            mask: if down { BUTTON_PRESS } else { BUTTON_RELEASE },
            time: self.now(),
            state: self.input.state(),
        };
        if below.is_none() {
            self.raw(if down { 15 } else { 16 }, b as u32, None);
        }
        if down {
            self.input.pressed |= bit
        } else {
            self.input.pressed &= !bit
        }
        let state = if b <= 5 { 0x80u16 << b } else { 0 };
        let mut done = false;
        if down && self.input.pointer_grab.is_none() {
            let path = self.path(self.input.pointer.window);
            if let Some(p) = self.passive_for(&path, b, false, what.state & 0xff, below) {
                self.start_passive(p, what);
                done = true
            }
        }
        if !done {
            let step = std::mem::take(&mut self.input.freeze.step_pointer);
            let had = self.input.pointer_grab.is_some();
            let to = self.pointer_event(what);
            if step && had {
                self.input.freeze.pointer = true;
                self.input.freeze.press = Some((b, down))
            }
            if let (true, false, Some((window, client, xi))) = (down, had, to) {
                let mask = self.windows[&window].mask_of(client);
                let xi = xi.then(|| self.xi_mask(window, client, 2));
                self.input.pointer_grab = Some(Grab {
                    client,
                    window,
                    owner_events: mask & OWNER_GRAB != 0 || xi.is_some(),
                    mask,
                    cursor: None,
                    time: what.time,
                    passive: true,
                    implicit: true,
                    key: 0,
                    xi,
                })
            }
        }
        if down {
            self.input.pointer.buttons |= state
        } else {
            self.input.pointer.buttons &= !state;
            let over = self.input.pressed == 0;
            if over && self.input.pointer_grab.as_ref().is_some_and(|g| g.passive) {
                self.end_pointer_grab()
            }
        }
    }
    fn key(&mut self, k: u8, down: bool) {
        if k < 8 {
            return;
        }
        let was = self.input.is_down(k);
        if !was && !down {
            return;
        }
        self.input.hint = None;
        let repeat = was && down;
        if repeat && !self.keys.repeats(k) {
            return;
        }
        let what = |code: u8, state: u16, time: u32| What {
            code,
            detail: k,
            mask: if code == 2 { KEY_PRESS } else { KEY_RELEASE },
            time,
            state,
        };
        let (time, state) = (self.now(), self.input.state());
        if repeat {
            self.input.repeating = true;
            self.key_event(what(3, state, time));
        }
        self.raw(if down { 13 } else { 14 }, k as u32, None);
        if down {
            self.input.down[k as usize / 8] |= 1 << (k % 8)
        } else {
            self.input.down[k as usize / 8] &= !(1 << (k % 8))
        }
        let press = what(if down { 2 } else { 3 }, state, time);
        let mut done = false;
        if down && self.input.key_grab.is_none() {
            let path = self.path(self.key_window());
            if let Some(p) = self.passive_for(&path, k, true, state & 0xff, None) {
                self.start_passive(p, press);
                done = true
            }
        }
        if !done {
            let step = std::mem::take(&mut self.input.freeze.step_keys);
            self.key_event(press);
            if step && self.input.key_grab.is_some() {
                self.input.freeze.keys = true
            }
        }
        self.input.repeating = false;
        if !down
            && self
                .input
                .key_grab
                .as_ref()
                .is_some_and(|g| g.passive && g.key == k)
        {
            self.end_key_grab()
        }
        if !repeat {
            self.modifiers(k, down)
        }
    }
    fn modifiers(&mut self, k: u8, down: bool) {
        let old = (self.input.base, self.input.latched, self.input.locked);
        let sym = self.keys.sym(k, 0);
        let mods = self.keys.mods[k as usize];
        if matches!(sym, 0xffe5 | 0xff7f | 0xffe6) {
            if down && !self.input.real_locks {
                self.input.locked ^= mods
            }
        } else if mods != 0 {
            self.input.base = (8..=255u8)
                .filter(|k| self.input.is_down(*k))
                .filter(|k| !matches!(self.keys.sym(*k, 0), 0xffe5 | 0xff7f | 0xffe6))
                .fold(0, |a, k| a | self.keys.mods[k as usize])
        } else if !down {
            self.input.latched = 0
        }
        if old != (self.input.base, self.input.latched, self.input.locked) {
            self.xkb_state(k, if down { 2 } else { 3 })
        }
    }
    /// Press the key that gives a symbol, and hold the modifiers it needs.
    fn symbol(&mut self, down: bool, sym: u32) {
        let shift = self.input.mods() & 1 != 0;
        let Some((k, level)) = self.keys.find(sym, shift).or_else(|| {
            let k = self.keys.lend(sym, &self.input.down)?;
            self.mapping_changed(k);
            Some((k, 0))
        }) else {
            return;
        };
        if !down {
            return self.key(k, false);
        }
        let third = self.keys.code_of(0xfe03).filter(|_| level >= 2);
        let wanted = level & 1 == 1;
        let letter = self.keys.sym(k, 0) != self.keys.sym(k, 1);
        let turn = (letter && wanted != shift && level < 4)
            .then(|| self.keys.code_of(0xffe1))
            .flatten();
        let held = turn.filter(|s| self.input.is_down(*s));
        let extra = third.filter(|t| !self.input.is_down(*t));
        if let Some(s) = turn {
            self.key(s, held.is_none())
        }
        if let Some(t) = extra {
            self.key(t, true)
        }
        self.key(k, true);
        if let Some(t) = extra {
            self.key(t, false)
        }
        if let Some(s) = turn {
            self.key(s, held.is_some())
        }
    }
    /// Let go of everything, for example when the window loses the keyboard.
    pub fn release_keys(&mut self) {
        for k in 8..=255u8 {
            if self.input.is_down(k) {
                self.key(k, false)
            }
        }
    }

    /// The window that hears keys: the focus, or the window under the pointer inside it.
    fn key_window(&self) -> u32 {
        let (f, p) = (self.input.focus, self.input.pointer.window);
        match f {
            0 => 0,
            1 => p,
            f if self.inside(p, f) => p,
            f => f,
        }
    }
    fn key_event(&mut self, what: What) {
        if let Some((client, window, owner)) = self
            .input
            .key_grab
            .as_ref()
            .map(|g| (g.client, g.window, g.owner_events))
        {
            if owner {
                let from = self.key_window();
                if from > 1 && self.propagate(from, ROOT, what, Some(client)).is_some() {
                    return;
                }
            }
            let xi = self.input.key_grab.as_ref().is_some_and(|g| g.xi.is_some());
            self.send_device(client, window, what, xi);
            return;
        }
        let from = self.key_window();
        if from == 0 {
            return;
        }
        let until = if self.input.focus == 1 {
            ROOT
        } else {
            self.input.focus
        };
        self.propagate(from, until, what, None);
    }
    /// Returns the window and program that got the event, when no grab took it.
    fn pointer_event(&mut self, what: What) -> Option<(u32, u32, bool)> {
        let grab = self
            .input
            .pointer_grab
            .as_ref()
            .map(|g| (g.client, g.window, g.owner_events, g.mask, g.xi));
        let at = self.input.pointer.window;
        let Some((client, window, owner, mask, xi)) = grab else {
            return self.propagate(at, ROOT, what, None);
        };
        if owner && self.propagate(at, ROOT, what, Some(client)).is_some() {
            return None;
        }
        match xi {
            Some(m) if m & (1 << what.xi()) != 0 => self.send_device(client, window, what, true),
            None if mask & what.mask != 0 => {
                if what.code == 6 && mask & MOTION_HINT != 0 && !self.hint(client, window) {
                    return None;
                }
                self.send_device(client, window, what, false)
            }
            _ => {}
        }
        None
    }
    /// Offer an event to a window and its parents until a program takes it.
    fn propagate(
        &mut self,
        mut at: u32,
        until: u32,
        what: What,
        only: Option<u32>,
    ) -> Option<(u32, u32, bool)> {
        loop {
            let w = self.windows.get(&at)?;
            let mut first = None;
            let xi: Vec<u32> =
                w.xi.iter()
                    .filter(|(c, d, m)| {
                        m & (1 << what.xi()) != 0
                            && super::xi::fits(*d, what.key())
                            && only.map_or(true, |o| o == *c)
                    })
                    .map(|m| m.0)
                    .collect();
            let core = w.masks.clone();
            let (dont, parent) = (w.dont, w.parent);
            for c in xi {
                if first.is_none() {
                    first = Some((at, c, true))
                }
                self.send_device(c, at, what, true)
            }
            if first.is_some() {
                return first;
            }
            for (c, m) in core {
                if m & what.mask == 0 || only.is_some_and(|o| o != c) {
                    continue;
                }
                first.get_or_insert((at, c, false));
                if what.code == 6 && m & MOTION_HINT != 0 && !self.hint(c, at) {
                    continue;
                }
                self.send_device(c, at, what, false)
            }
            if first.is_some() || at == until || dont & what.mask != 0 || parent == 0 {
                return first;
            }
            at = parent
        }
    }
    /// A program with motion hints gets one event until it asks for the position.
    fn hint(&mut self, client: u32, window: u32) -> bool {
        self.input.hint.replace((client, window)) != Some((client, window))
    }
    pub fn heard_hint(&mut self) {
        self.input.hint = None
    }
    fn send_device(&mut self, client: u32, window: u32, what: What, xi: bool) {
        if self.input.repeating
            && what.code == 3
            && (xi || self.clients.get(&client).is_some_and(|c| c.xkb.no_release))
        {
            return;
        }
        let (wx, wy) = self.root_xy(window);
        let p = &self.input.pointer;
        let (x, y) = (p.x, p.y);
        let source = if what.key() {
            self.key_window()
        } else {
            p.window
        };
        let child = self.child_toward(window, source);
        if xi {
            let e = self.xi_device(what, window, child, (x - wx, y - wy), self.input.repeating);
            return self.send(client, &e);
        }
        let hint = what.code == 6
            && self
                .windows
                .get(&window)
                .is_some_and(|w| w.mask_of(client) & MOTION_HINT != 0);
        let e = Ev::new(
            what.code,
            if hint { 1 } else { what.detail },
            &[
                F::L(what.time),
                F::L(ROOT),
                F::L(window),
                F::L(child),
                fx(x),
                fx(y),
                fx(x - wx),
                fx(y - wy),
                F::S(what.state),
                F::B(1),
            ],
        );
        self.send(client, &e)
    }

    /// The window and its parents, from the root down.
    pub fn path(&self, mut id: u32) -> Vec<u32> {
        let mut p = vec![];
        while let Some(w) = self.windows.get(&id) {
            p.push(id);
            id = w.parent
        }
        p.reverse();
        p
    }
    /// Whether `id` is `top` or below it.
    pub fn inside(&self, mut id: u32, top: u32) -> bool {
        while id != 0 {
            if id == top {
                return true;
            }
            id = self.windows.get(&id).map_or(0, |w| w.parent)
        }
        false
    }
    /// The child of `window` that contains `to`, or 0.
    fn child_toward(&self, window: u32, mut to: u32) -> u32 {
        while let Some(w) = self.windows.get(&to) {
            if w.parent == window {
                return to;
            }
            to = w.parent
        }
        0
    }

    fn crossings(&mut self, from: u32, to: u32, mode: u8) {
        if from == to {
            return;
        }
        for (window, detail, leave, child) in self.steps(from, to) {
            self.cross(window, !leave, detail, mode, child)
        }
    }
    /// Windows that the pointer or focus passes between two windows, in event order.
    fn steps(&self, from: u32, to: u32) -> Vec<(u32, u8, bool, u32)> {
        let (a, b) = (self.path(from), self.path(to));
        let common = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
        let mut out = vec![];
        let (up, down) = (common == b.len(), common == a.len());
        let (end, virt) = match (up, down) {
            (true, _) | (_, true) => (0, 1),
            _ => (3, 4),
        };
        if down {
            // Into a child.
            if let Some(&w) = a.last() {
                out.push((w, 2, true, 0))
            }
        } else {
            for (i, &w) in a.iter().enumerate().skip(common).rev() {
                let last = i == a.len() - 1;
                let child = a.get(i + 1).copied().unwrap_or(0);
                out.push((w, if last { end } else { virt }, true, child))
            }
        }
        if up {
            if let Some(&w) = b.last() {
                out.push((w, 2, false, 0))
            }
        } else {
            for (i, &w) in b.iter().enumerate().skip(common) {
                let last = i == b.len() - 1;
                let child = b.get(i + 1).copied().unwrap_or(0);
                out.push((w, if last { end } else { virt }, false, child))
            }
        }
        out
    }
    fn cross(&mut self, window: u32, enter: bool, detail: u8, mode: u8, child: u32) {
        let Some(w) = self.windows.get(&window) else {
            return;
        };
        let bit = if enter { ENTER } else { LEAVE };
        let code: u8 = if enter { 7 } else { 8 };
        let watching = w.mask() & bit != 0 || !w.xi.is_empty();
        if !watching && self.input.pointer_grab.is_none() {
            return;
        }
        let xi = w.xi.clone();
        let masks = w.masks.clone();
        let (wx, wy) = self.root_xy(window);
        let p = &self.input.pointer;
        let (x, y) = (p.x, p.y);
        let focus = self.input.focus == 1
            || self.input.focus > 1 && self.inside(self.input.focus, window)
            || self.inside(window, self.input.focus);
        let e = Ev::new(
            code,
            detail,
            &[
                F::L(self.now()),
                F::L(ROOT),
                F::L(window),
                F::L(child),
                fx(x),
                fx(y),
                fx(x - wx),
                fx(y - wy),
                F::S(self.input.state()),
                F::B(mode),
                F::B(2 | focus as u8),
            ],
        );
        let grab = self.input.pointer_grab.as_ref();
        let at = grab.map(|g| g.window);
        let to = grab.map(|g| {
            let own = if window == g.window { g.mask } else { 0 };
            (g.client, own, g.owner_events || g.implicit, g.xi)
        });
        let xi_event = self.xi_crossing(
            code as u16,
            window,
            child,
            detail,
            mode,
            (x - wx, y - wy),
            focus,
        );
        match to {
            None => {
                let mut heard = vec![];
                for (c, d, m) in xi {
                    if m & (1 << code) != 0 && super::xi::fits(d, false) {
                        heard.push(c);
                        self.send(c, &xi_event)
                    }
                }
                for (c, m) in masks {
                    if m & bit != 0 && !heard.contains(&c) {
                        self.send(c, &e)
                    }
                }
            }
            Some((client, own, owner, grab_xi)) => {
                let normal = masks.iter().find(|m| m.0 == client).map_or(0, |m| m.1);
                let normal_xi = xi.iter().filter(|m| m.0 == client).fold(0, |a, m| a | m.2);
                let grab_xi = grab_xi.filter(|_| Some(window) == at).unwrap_or(0);
                let wants = grab_xi | if owner { normal_xi } else { 0 };
                if wants & (1 << code) != 0 {
                    self.send(client, &xi_event)
                } else if (own | if owner { normal } else { 0 }) & bit != 0 {
                    self.send(client, &e)
                }
            }
        }
        if enter
            && self
                .windows
                .get(&window)
                .is_some_and(|w| w.mask() & KEYMAP != 0)
        {
            self.send_keymap(window)
        }
    }
    fn send_keymap(&mut self, window: u32) {
        let keys: Vec<F> = self.input.down[1..].iter().map(|b| F::B(*b)).collect();
        self.tell(window, KEYMAP, &Ev::new(11, 0, &keys))
    }

    pub fn set_focus(&mut self, to: u32, revert: u8, time: u32, mode: u8) {
        let from = self.input.focus;
        self.input.focus = to;
        self.input.revert = revert;
        self.input.focus_time = time;
        if from == to {
            return;
        }
        let mut list: Vec<(u32, u8, bool)> = vec![];
        if from > 1 && to > 1 {
            list.extend(self.steps(from, to).into_iter().map(|s| (s.0, s.1, s.2)))
        } else {
            let side = |id: u32, out: bool, list: &mut Vec<_>| {
                if id > 1 {
                    let path = self.path(id);
                    let n = path.len();
                    let all = path
                        .into_iter()
                        .enumerate()
                        .map(|(i, w)| (w, if i + 1 == n { 3 } else { 4 }, out));
                    if out {
                        list.extend(all.rev())
                    } else {
                        list.extend(all)
                    }
                } else {
                    list.push((ROOT, if id == 1 { 6 } else { 7 }, out))
                }
            };
            side(from, true, &mut list);
            side(to, false, &mut list)
        }
        for (w, detail, out) in list {
            let code = if out { 10 } else { 9 };
            self.tell(w, FOCUS, &Ev::new(code, detail, &[F::L(w), F::B(mode)]));
            let xi = self
                .windows
                .get(&w)
                .map(|w| w.xi.clone())
                .unwrap_or_default();
            for (c, d, m) in xi {
                if m & (1 << code) != 0 && super::xi::fits(d, true) {
                    let (wx, wy) = self.root_xy(w);
                    let p = &self.input.pointer;
                    let at = (p.x - wx, p.y - wy);
                    let e = self.xi_crossing(code as u16, w, 0, detail, mode, at, true);
                    self.send(c, &e)
                }
            }
            if !out && self.windows.get(&w).is_some_and(|w| w.mask() & KEYMAP != 0) {
                self.send_keymap(w)
            }
        }
    }
    /// Windows disappeared: move the focus and end grabs of hidden windows.
    pub fn after_hide(&mut self) {
        let f = self.input.focus;
        let gone = |s: &Self, w: u32| !s.windows.get(&w).is_some_and(|w| w.viewable);
        if f > 1 && gone(self, f) {
            let to = match self.input.revert {
                0 => 0,
                1 => 1,
                _ => {
                    let mut p = self.windows.get(&f).map_or(ROOT, |w| w.parent);
                    while p > 1 && gone(self, p) {
                        p = self.windows.get(&p).map_or(0, |w| w.parent)
                    }
                    p.max(1)
                }
            };
            self.set_focus(to, 1, self.now(), 0)
        }
        let hidden = |g: &Option<Grab>| g.as_ref().is_some_and(|g| gone(self, g.window));
        let (a, b) = (
            hidden(&self.input.pointer_grab),
            hidden(&self.input.key_grab),
        );
        if a {
            self.end_pointer_grab()
        }
        if b {
            self.end_key_grab()
        }
        let mut at = self.input.pointer.window;
        while at != 0 && gone(self, at) {
            at = self.windows.get(&at).map_or(0, |w| w.parent)
        }
        if self.input.pointer.inside {
            self.repoint()
        } else {
            self.enter(if at == 0 { ROOT } else { at })
        }
    }
    pub fn forget_window(&mut self, id: u32) {
        self.input.passive.retain(|p| p.window != id);
        if self.input.pointer.window == id {
            self.input.pointer.window = self.windows[&id].parent
        }
        if self.input.focus == id {
            self.after_hide()
        }
        self.damage_gone(id)
    }
    pub fn end_grabs_of(&mut self, client: u32) {
        let of = |g: &Option<Grab>| g.as_ref().is_some_and(|g| g.client == client);
        if of(&self.input.pointer_grab) {
            self.end_pointer_grab()
        }
        if of(&self.input.key_grab) {
            self.end_key_grab()
        }
    }

    fn passive_for(
        &self,
        path: &[u32],
        detail: u8,
        key: bool,
        mods: u16,
        below: Option<u32>,
    ) -> Option<Passive> {
        let from = below
            .and_then(|b| path.iter().position(|w| *w == b))
            .map_or(0, |i| i + 1);
        path.iter().skip(from).find_map(|w| {
            self.input
                .passive
                .iter()
                .find(|p| {
                    p.window == *w
                        && p.key == key
                        && (p.detail == 0 || p.detail == detail)
                        && (p.mods == ANY_MOD || p.mods == mods)
                })
                .cloned()
        })
    }
    fn start_passive(&mut self, p: Passive, what: What) {
        let grab = Grab {
            client: p.client,
            window: p.window,
            owner_events: p.owner_events,
            mask: p.mask,
            cursor: p.cursor,
            time: what.time,
            passive: true,
            implicit: false,
            key: if p.key { what.detail } else { 0 },
            xi: p.xi,
        };
        if p.key {
            self.input.key_grab = Some(grab);
            self.key_event(what);
        } else {
            let at = self.input.pointer.window;
            self.crossings(at, p.window, 1);
            self.input.pointer_grab = Some(grab);
            self.show_cursor();
            self.pointer_event(what);
            if p.sync_pointer {
                self.input.freeze.press = Some((what.detail, true))
            }
        }
        self.input.freeze.pointer |= p.sync_pointer;
        self.input.freeze.keys |= p.sync_keys;
    }
    pub fn end_pointer_grab(&mut self) {
        let Some(g) = self.input.pointer_grab.take() else {
            return;
        };
        if !g.implicit {
            let at = self.input.pointer.window;
            self.crossings(g.window, at, 2)
        }
        self.show_cursor();
        self.input.freeze.press = None;
        self.input.freeze.step_pointer = false;
        self.thaw(true, self.input.key_grab.is_none())
    }
    pub fn end_key_grab(&mut self) {
        if self.input.key_grab.take().is_none() {
            return;
        }
        self.input.freeze.step_keys = false;
        self.thaw(self.input.pointer_grab.is_none(), true)
    }
    fn thaw(&mut self, pointer: bool, keys: bool) {
        self.input.freeze.pointer &= !pointer;
        self.input.freeze.keys &= !keys;
        let queue = std::mem::take(&mut self.input.freeze.queue);
        for i in queue {
            self.take_input(i)
        }
    }

    /// Grab requests: 26 to 35.
    pub fn grab_request(&mut self, client: u32, op: u8, data: u8, r: &mut R) -> Done {
        let now = self.now();
        let when = |t: u32| if t == 0 { now } else { t };
        // Times wrap around, so compare the distance.
        let before = |a: u32, b: u32| (a.wrapping_sub(b) as i32) < 0;
        match op {
            26 => {
                let window = r.u32()?;
                let mask = r.u16()? as u32;
                let (pm, km) = (r.u8()?, r.u8()?);
                let (_confine, cursor, time) = (r.u32()?, r.u32()?, when(r.u32()?));
                let cursor = if cursor == 0 {
                    None
                } else {
                    Some(self.cursor(cursor)?)
                };
                let grab = Grab {
                    client,
                    window,
                    owner_events: data != 0,
                    mask,
                    cursor,
                    time,
                    passive: false,
                    implicit: false,
                    key: 0,
                    xi: None,
                };
                let status = self.grab_pointer(grab, pm == 0, km == 0)?;
                self.reply(client, status, |_| {});
            }
            27 => {
                let t = when(r.u32()?);
                let mine = |g: &Grab| g.client == client && !before(t, self.input.grab_time);
                if self.input.pointer_grab.as_ref().is_some_and(mine) {
                    self.end_pointer_grab()
                }
            }
            28 => {
                let window = r.u32()?;
                let mask = r.u16()? as u32;
                let (pm, km) = (r.u8()?, r.u8()?);
                let (_confine, cursor) = (r.u32()?, r.u32()?);
                let button = r.u8()?;
                r.skip(1)?;
                let mods = r.u16()?;
                let cursor = if cursor == 0 {
                    None
                } else {
                    Some(self.cursor(cursor)?)
                };
                self.add_passive(Passive {
                    client,
                    window,
                    detail: button,
                    mods,
                    key: false,
                    owner_events: data != 0,
                    mask,
                    sync_pointer: pm == 0,
                    sync_keys: km == 0,
                    cursor,
                    xi: None,
                })?
            }
            29 => {
                let window = r.u32()?;
                let mods = r.u16()?;
                self.window(window)?;
                self.drop_passive(client, window, data, mods, false)
            }
            30 => {
                let cursor = r.u32()?;
                let time = when(r.u32()?);
                let mask = r.u16()? as u32;
                let cursor = if cursor == 0 {
                    None
                } else {
                    Some(self.cursor(cursor)?)
                };
                if let Some(g) = &mut self.input.pointer_grab {
                    if g.client == client && !before(time, self.input.grab_time) {
                        g.mask = mask;
                        g.cursor = cursor;
                        self.show_cursor()
                    }
                }
            }
            31 => {
                let window = r.u32()?;
                let time = when(r.u32()?);
                let (pm, km) = (r.u8()?, r.u8()?);
                let grab = Grab {
                    client,
                    window,
                    owner_events: data != 0,
                    mask: 3,
                    cursor: None,
                    time,
                    passive: false,
                    implicit: false,
                    key: 0,
                    xi: None,
                };
                let status = self.grab_keys(grab, pm == 0, km == 0)?;
                self.reply(client, status, |_| {});
            }
            32 => {
                let t = when(r.u32()?);
                let mine = |g: &Grab| g.client == client && !before(t, self.input.key_grab_time);
                if self.input.key_grab.as_ref().is_some_and(mine) {
                    self.end_key_grab()
                }
            }
            33 => {
                let window = r.u32()?;
                let mods = r.u16()?;
                let key = r.u8()?;
                let (pm, km) = (r.u8()?, r.u8()?);
                self.add_passive(Passive {
                    client,
                    window,
                    detail: key,
                    mods,
                    key: true,
                    owner_events: data != 0,
                    mask: 3,
                    sync_pointer: pm == 0,
                    sync_keys: km == 0,
                    cursor: None,
                    xi: None,
                })?
            }
            34 => {
                let window = r.u32()?;
                let mods = r.u16()?;
                self.window(window)?;
                self.drop_passive(client, window, data, mods, true)
            }
            _ => {
                let time = when(r.u32()?);
                if !before(time, self.input.grab_time) {
                    self.allow(client, data)
                }
            }
        }
        Ok(())
    }
    pub fn grab_pointer(&mut self, g: Grab, sync_pointer: bool, sync_keys: bool) -> Done<u8> {
        let w = self.window(g.window)?;
        let now = self.now();
        let other = self
            .input
            .pointer_grab
            .as_ref()
            .is_some_and(|o| o.client != g.client);
        let status = if other {
            1
        } else if !w.viewable {
            3
        } else if (g.time.wrapping_sub(self.input.grab_time) as i32) < 0
            || (now.wrapping_sub(g.time) as i32) < 0
        {
            2
        } else {
            0
        };
        if status == 0 {
            let old = self.input.pointer_grab.take();
            let from = match &old {
                Some(o) if !o.implicit => o.window,
                _ => self.input.pointer.window,
            };
            self.crossings(from, g.window, 1);
            self.input.grab_time = g.time;
            self.input.pointer_grab = Some(g);
            self.input.freeze.pointer = sync_pointer;
            self.input.freeze.keys |= sync_keys;
            self.show_cursor();
            if !sync_pointer {
                self.thaw(true, false)
            }
        }
        Ok(status)
    }
    pub fn grab_keys(&mut self, g: Grab, sync_pointer: bool, sync_keys: bool) -> Done<u8> {
        let w = self.window(g.window)?;
        let now = self.now();
        let other = self
            .input
            .key_grab
            .as_ref()
            .is_some_and(|o| o.client != g.client);
        let status = if other {
            1
        } else if !w.viewable {
            3
        } else if (now.wrapping_sub(g.time) as i32) < 0 {
            2
        } else {
            0
        };
        if status == 0 {
            self.input.key_grab_time = g.time;
            self.input.key_grab = Some(g);
            self.input.freeze.keys = sync_keys;
            self.input.freeze.pointer |= sync_pointer;
            if !sync_keys {
                self.thaw(false, true)
            }
        }
        Ok(status)
    }
    pub fn add_passive(&mut self, p: Passive) -> Done {
        self.window(p.window)?;
        let clash = self.input.passive.iter().any(|q| {
            q.client != p.client
                && q.window == p.window
                && q.key == p.key
                && (q.detail == p.detail || q.detail == 0 || p.detail == 0)
                && (q.mods == p.mods || q.mods == ANY_MOD || p.mods == ANY_MOD)
        });
        if clash {
            return Err(Fail(BAD_ACCESS, 0));
        }
        self.drop_passive(p.client, p.window, p.detail, p.mods, p.key);
        if self.input.passive.len() > 20_000 {
            return Err(Fail(BAD_ALLOC, 0));
        }
        self.input.passive.push(p);
        Ok(())
    }
    pub fn drop_passive(&mut self, client: u32, window: u32, detail: u8, mods: u16, key: bool) {
        self.input.passive.retain(|q| {
            !(q.client == client
                && q.window == window
                && q.key == key
                && (detail == 0 || q.detail == detail)
                && (mods == ANY_MOD || q.mods == mods))
        })
    }
    pub fn allow(&mut self, client: u32, mode: u8) {
        let of = |g: &Option<Grab>| g.as_ref().is_some_and(|g| g.client == client);
        let pointer = of(&self.input.pointer_grab);
        let keys = of(&self.input.key_grab);
        if !pointer && !keys {
            return;
        }
        let f = &mut self.input.freeze;
        match mode {
            0 => self.thaw(true, false),
            1 => {
                f.step_pointer = true;
                self.thaw(true, false)
            }
            2 if f.pointer && pointer => {
                let press = f.press.take();
                let window = self.input.pointer_grab.as_ref().map(|g| g.window);
                let queue = std::mem::take(&mut self.input.freeze.queue);
                self.end_pointer_grab();
                if let Some((b, down)) = press {
                    self.button(b, down, window)
                }
                for i in queue {
                    self.take_input(i)
                }
            }
            3 => self.thaw(false, true),
            4 => {
                f.step_keys = true;
                self.thaw(false, true)
            }
            5 if keys => self.end_key_grab(),
            6 => self.thaw(true, true),
            7 => {
                f.step_pointer = true;
                f.step_keys = true;
                self.thaw(true, true)
            }
            _ => {}
        }
    }

    /// Pointer and focus requests: 38 to 44.
    pub fn pointer_request(&mut self, client: u32, op: u8, data: u8, r: &mut R) -> Done {
        match op {
            38 => {
                let id = r.u32()?;
                self.window(id)?;
                self.heard_hint();
                let (x, y, child) = self.where_in(id);
                let (rx, ry) = self.live_pointer();
                let state = self.input.state();
                self.reply(client, 1, |w| {
                    w.u32(ROOT)
                        .u32(child)
                        .i16(rx)
                        .i16(ry)
                        .i16(x)
                        .i16(y)
                        .u16(state);
                })
            }
            39 => {
                self.window(r.u32()?)?;
                self.heard_hint();
                self.reply(client, 0, |w| {
                    w.u32(0);
                })
            }
            41 => {
                let (from, to) = (r.u32()?, r.u32()?);
                let (sx, sy, sw, sh) = r.rect()?;
                let (dx, dy) = (r.i16()?, r.i16()?);
                let p = &self.input.pointer;
                let (px, py) = (p.x, p.y);
                if from != 0 {
                    self.window(from)?;
                    let (ox, oy) = self.root_xy(from);
                    let (x, y) = (px - ox - sx, py - oy - sy);
                    let w = &self.windows[&from];
                    let (sw, sh) = (
                        if sw == 0 { w.w - sx } else { sw },
                        if sh == 0 { w.h - sy } else { sh },
                    );
                    if x < 0 || y < 0 || x >= sw || y >= sh {
                        return Ok(());
                    }
                }
                let (x, y) = if to == 0 {
                    (px + dx, py + dy)
                } else {
                    self.window(to)?;
                    let (ox, oy) = self.root_xy(to);
                    (ox + dx, oy + dy)
                };
                // The pointer of this computer only moves inside the windows of this display.
                if self.input.pointer.inside && self.input.focus > 1 || self.rooted {
                    self.motion(if self.rooted { 0 } else { ROOT }, x, y);
                    self.host.run(Cmd::Warp(x, y))
                }
            }
            42 => {
                let (w, time) = (r.u32()?, r.u32()?);
                let now = self.now();
                let time = if time == 0 { now } else { time };
                if w > 1 && !self.window(w)?.viewable {
                    return Err(Fail(BAD_MATCH, w));
                }
                if (time.wrapping_sub(self.input.focus_time) as i32) >= 0
                    && (now.wrapping_sub(time) as i32) >= 0
                {
                    self.set_focus(w, data, time, 0);
                    self.wm_focused(w)
                }
            }
            43 => {
                let (f, revert) = (self.input.focus, self.input.revert);
                self.reply(client, revert, |w| {
                    w.u32(f);
                })
            }
            _ => {
                let keys = self.input.down;
                self.reply(client, 0, |w| {
                    w.bytes(&keys);
                })
            }
        }
        Ok(())
    }
    /// The pointer position, also when it is over windows of other programs.
    pub fn live_pointer(&self) -> (i32, i32) {
        if !self.input.pointer.inside {
            if let Some(p) = self.host.pointer() {
                return p;
            }
        }
        (self.input.pointer.x, self.input.pointer.y)
    }
    pub fn where_in(&self, id: u32) -> (i32, i32, u32) {
        let (px, py) = self.live_pointer();
        let (ox, oy) = self.root_xy(id);
        let child = self.child_toward(id, self.input.pointer.window);
        (px - ox, py - oy, child)
    }

    /// The cursor for the window under the pointer.
    pub fn show_cursor(&mut self) {
        let mut found: Option<Rc<Cursor>> = None;
        let grab = self.input.pointer_grab.as_ref();
        if let Some(g) = grab {
            found = g.cursor.clone()
        }
        let start = match (&found, grab) {
            (None, Some(g)) if !g.implicit && !self.inside(self.input.pointer.window, g.window) => {
                g.window
            }
            _ => self.input.pointer.window,
        };
        let mut at = start;
        while found.is_none() {
            let Some(w) = self.windows.get(&at) else {
                break;
            };
            found = w.cursor.clone();
            at = w.parent
        }
        let hidden = self.clients.values().any(|c| c.hides > 0);
        let look = match &found {
            _ if hidden => Look::Hidden,
            Some(c) => c.look.clone(),
            None => Look::ARROW,
        };
        if self.input.look.as_ref() != Some(&look) {
            self.input.look = Some(look.clone());
            self.host.run(Cmd::Look(look));
            let (serial, name) = found.map_or((0, 0), |c| (c.serial, c.name));
            let time = self.now();
            let e = Ev::new(
                EXTENSIONS[3].1 + 1,
                0,
                &[F::L(ROOT), F::L(serial), F::L(time), F::L(name)],
            );
            let all: Vec<u32> = self
                .clients
                .iter()
                .filter(|(_, c)| !c.cursor_watch.is_empty())
                .map(|(id, _)| *id)
                .collect();
            for c in all {
                self.send(c, &e)
            }
        }
    }
    /// The cursor that is shown now.
    pub fn current_cursor(&self) -> Option<Rc<Cursor>> {
        let g = self
            .input
            .pointer_grab
            .as_ref()
            .and_then(|g| g.cursor.clone());
        g.or_else(|| {
            let mut at = self.input.pointer.window;
            loop {
                let w = self.windows.get(&at)?;
                if w.cursor.is_some() {
                    return w.cursor.clone();
                }
                at = w.parent
            }
        })
    }
}
