//! The window tree: which window shows which pixels, and what programs have to draw again.
use super::{
    draw::{self, Fill, Ink, Pix, Shared},
    model::{mask::*, *},
    region::{Rect, Region},
    server::*,
    wire::*,
};
use std::{collections::HashSet, rc::Rc};

/// A deeper tree would use the stack of the display thread.
const DEEPEST: usize = 500;

/// Where a request draws.
pub struct Target {
    pub pix: Shared,
    pub ox: i32,
    pub oy: i32,
    pub clip: Rc<Region>,
    pub depth: u8,
    /// The window with the canvas, and the window itself.
    pub owner: Option<u32>,
    pub draw: u32,
}
struct Change {
    id: u32,
    clip: Rc<Region>,
    border: Rc<Region>,
    ax: i32,
    ay: i32,
}
/// The window that was resized, and how far its picture moves. `None` drops the picture.
pub type Resized = Option<(u32, Option<(i32, i32)>)>;

impl Server {
    /// The window whose canvas shows `id`.
    pub fn owner(&self, mut id: u32) -> Option<u32> {
        loop {
            let w = self.windows.get(&id)?;
            if w.canvas.is_some() {
                return Some(id);
            }
            id = w.parent
        }
    }
    pub fn target(&self, id: u32, inferiors: bool) -> Done<Target> {
        if let Some(Res::Pixmap(p)) = self.res.get(&id) {
            let (area, depth) = {
                let p = p.borrow();
                (p.area(), p.depth)
            };
            return Ok(Target {
                pix: p.clone(),
                ox: 0,
                oy: 0,
                clip: Rc::new(Region::rect(area)),
                depth,
                owner: None,
                draw: id,
            });
        }
        let w = self.windows.get(&id).ok_or(Fail(BAD_DRAWABLE, id))?;
        if w.input_only {
            return Err(Fail(BAD_MATCH, id));
        }
        let owner = self.owner(id).filter(|_| w.viewable);
        let canvas = owner.and_then(|o| self.windows[&o].canvas.as_ref());
        let clip = match (canvas, inferiors) {
            (None, _) => self.no_clip.clone(),
            (_, false) => w.clip.clone(),
            (_, true) => Rc::new(w.border_clip.and_rect(&w.inner())),
        };
        Ok(Target {
            pix: canvas.map_or(self.blank.clone(), |c| c.pix.clone()),
            ox: w.ax,
            oy: w.ay,
            clip,
            depth: w.depth,
            owner,
            draw: id,
        })
    }
    /// Note new pixels in `r`, in canvas coordinates.
    pub fn drew(&mut self, t: &Target, r: Rect) {
        let r = r.and(&t.clip.bounds());
        if r.empty() {
            return;
        }
        if let Some(o) = t.owner {
            self.soil(o, r)
        }
        if !self.damages.is_empty() {
            let part = t.clip.and_rect(&r);
            self.damaged(t.draw, &part.shifted(-t.ox, -t.oy))
        }
    }
    fn soil(&mut self, owner: u32, r: Rect) {
        let canvas = self.windows.get_mut(&owner).and_then(|w| w.canvas.as_mut());
        let Some(c) = canvas else { return };
        if let Some(q) = c.dirty.last_mut() {
            if q.and(&r) == r {
                return;
            }
            let sum = q.around(&r);
            if sum.area() <= q.area() + r.area() + 4096 {
                *q = sum;
                return;
            }
        }
        c.dirty.push(r);
        if c.dirty.len() > 48 {
            let all = c.dirty.drain(..).fold(Rect::default(), |a, b| a.around(&b));
            c.dirty.push(all)
        }
    }

    pub fn new_canvas(&mut self, id: u32, w: i32, h: i32, frame: Option<SharedFrame>) -> Done {
        let depth = self.window(id)?.depth;
        let pix = self.pix(w, h, depth)?;
        let w = self.window_mut(id)?;
        w.canvas = Some(Canvas {
            pix,
            dirty: vec![],
            frame,
        });
        Ok(())
    }
    pub fn root_canvas(&mut self, w: i32, h: i32, frame: SharedFrame) {
        let _ = self.new_canvas(ROOT, w, h, Some(frame));
        self.revalidate(ROOT, None, None);
    }

    /// Note that `id` was mapped, hidden, stacked or shaped, so that the next calculation can
    /// leave out the windows beside it.
    pub fn mark(&mut self, mut id: u32) {
        while let Some(w) = self.windows.get(&id) {
            if !self.stale.insert(id) {
                return;
            }
            id = w.parent
        }
    }
    /// Calculate the visible parts below a canvas again, move pictures and expose the rest.
    pub fn revalidate(&mut self, top: u32, resized: Resized, old: Option<Shared>) {
        let Some(w) = self.windows.get(&top) else {
            return;
        };
        let Some(pix) = w.canvas.as_ref().map(|c| c.pix.clone()) else {
            return;
        };
        let bw = w.bw;
        let area = Region::rect(pix.borrow().area());
        let mut changes = vec![];
        let stale = std::mem::take(&mut self.stale);
        // Without a list of changed windows everything counts as changed.
        let some = !stale.is_empty() && resized.is_none() && old.is_none();
        let stale = some.then_some(&stale);
        self.place(top, bw, bw, &area, stale, &mut changes);
        // Pictures that stay visible but have another place on the canvas.
        let mut moves: Vec<(Region, i32, i32)> = vec![];
        let mut exposed: Vec<(u32, Region)> = vec![];
        let mut borders = vec![];
        let mut dirty = Region::default();
        for c in &changes {
            let Some(w) = self.windows.get(&c.id) else {
                continue;
            };
            let (mut dx, mut dy) = (w.ax - c.ax, w.ay - c.ay);
            let mut keep = true;
            if let Some((id, shift)) = resized {
                if id == c.id {
                    match shift {
                        Some((x, y)) => {
                            dx += x;
                            dy += y
                        }
                        None => keep = false,
                    }
                }
            }
            let moved = dx != 0 || dy != 0 || old.is_some();
            if !moved && keep && c.clip == w.clip {
                if w.bw > 0 && c.border != w.border_clip {
                    borders.push(c.id)
                }
                continue;
            }
            let kept = if keep {
                c.clip.shifted(dx, dy).and(&w.clip)
            } else {
                Region::default()
            };
            let new = w.clip.minus(&kept);
            if moved && !kept.empty() {
                dirty = dirty.or(&kept);
                match moves.iter_mut().find(|m| m.1 == dx && m.2 == dy) {
                    Some(m) => m.0 = m.0.or(&kept),
                    None => moves.push((kept, dx, dy)),
                }
            }
            if w.bw > 0 {
                borders.push(c.id)
            }
            if !new.empty() {
                dirty = dirty.or(&new);
                exposed.push((c.id, new))
            }
        }
        match (&moves[..], &old) {
            ([], _) => {}
            ([(r, dx, dy)], None) => draw::scroll(&mut pix.borrow_mut(), r.rects(), *dx, *dy),
            _ => {
                let copy;
                let old = old.as_ref().map(|o| o.borrow());
                let from = match &old {
                    Some(o) => &**o,
                    None => {
                        copy = pix.borrow().copy();
                        &copy
                    }
                };
                let mut pix = pix.borrow_mut();
                for (r, dx, dy) in &moves {
                    for p in r.rects() {
                        pix.blit(from, *p, *dx, *dy)
                    }
                }
            }
        }
        for id in borders {
            let w = &self.windows[&id];
            let mut inside = Region::rect(w.inner());
            if let Some(s) = &w.shape[1] {
                inside = inside.and(&s.shifted(w.ax, w.ay))
            }
            let part = w.border_clip.minus(&inside);
            dirty = dirty.or(&part);
            self.paint_with(id, &part, w.border.clone(), &pix)
        }
        for r in dirty.rects() {
            self.soil(top, *r)
        }
        for (id, part) in &exposed {
            self.paint_background(*id, part)
        }
        for (id, part) in &exposed {
            let w = &self.windows[id];
            let part = part.shifted(-w.ax, -w.ay);
            if !self.damages.is_empty() {
                self.damaged(*id, &part)
            }
            self.expose(*id, &part)
        }
        for c in &changes {
            self.look(c.id)
        }
    }
    /// Give `id` its place and return what it covers.
    fn place(
        &mut self,
        id: u32,
        ax: i32,
        ay: i32,
        free: &Region,
        stale: Option<&HashSet<u32>>,
        out: &mut Vec<Change>,
    ) -> Region {
        let Some(w) = self.windows.get_mut(&id) else {
            return Region::default();
        };
        let same = w.viewable && !w.input_only && (w.ax, w.ay) == (ax, ay);
        if same && stale.is_some_and(|s| !s.contains(&id)) {
            let mut seen = free.and_rect(&w.outer());
            if let Some(s) = &w.shape[0] {
                seen = seen.and(&s.shifted(ax, ay))
            }
            if seen == *w.border_clip {
                return seen;
            }
        }
        w.viewable = true;
        let old = (w.clip.clone(), w.border_clip.clone(), w.ax, w.ay);
        (w.ax, w.ay) = (ax, ay);
        let kids = w.kids.clone();
        if w.input_only {
            for k in kids {
                if let Some(k) = self.windows.get_mut(&k) {
                    k.viewable = k.mapped
                }
            }
            return Region::default();
        }
        let mut seen = free.and_rect(&w.outer());
        if let Some(s) = &w.shape[0] {
            seen = seen.and(&s.shifted(ax, ay))
        }
        let mut rest = seen.and_rect(&w.inner());
        if let Some(s) = &w.shape[1] {
            rest = rest.and(&s.shifted(ax, ay))
        }
        for k in kids.into_iter().rev() {
            let Some(k2) = self.windows.get(&k).filter(|k| k.mapped) else {
                continue;
            };
            let (x, y) = (ax + k2.x + k2.bw, ay + k2.y + k2.bw);
            let part = self.place(k, x, y, &rest, stale, out);
            if !part.empty() {
                rest = rest.minus(&part)
            }
        }
        if let Some(w) = self.windows.get_mut(&id) {
            if *w.clip != rest {
                w.clip = Rc::new(rest)
            }
            if *w.border_clip != seen {
                w.border_clip = Rc::new(seen.clone())
            }
        }
        out.push(Change {
            id,
            clip: old.0,
            border: old.1,
            ax: old.2,
            ay: old.3,
        });
        seen
    }
    /// Hide a window with its children.
    fn unplace(&mut self, id: u32) {
        let none = self.no_clip.clone();
        let Some(w) = self.windows.get_mut(&id) else {
            return;
        };
        if !w.viewable {
            return;
        }
        w.viewable = false;
        w.clip = none.clone();
        w.border_clip = none;
        w.visibility = 3;
        if w.canvas.is_some() && id != ROOT {
            w.canvas = None
        }
        for k in w.kids.clone() {
            self.unplace(k)
        }
    }
    fn paint_with(&self, id: u32, part: &Region, bg: Bg, pix: &Shared) {
        let (mut at, mut bg) = (id, bg);
        // A parent relative background repeats from the origin of the parent.
        while let Bg::Parent = bg {
            at = self.windows[&at].parent;
            match self.windows.get(&at) {
                Some(w) => bg = w.bg.clone(),
                None => return,
            }
        }
        let w = &self.windows[&at];
        let alpha = if w.depth == 32 { 0 } else { 0xff00_0000 };
        let fill = |pix: &mut Pix, ink: &Ink| {
            for r in part.rects() {
                draw::paint(pix, part, *r, ink)
            }
        };
        match &bg {
            Bg::Pixel(p) => fill(&mut pix.borrow_mut(), &Ink::solid(*p | alpha)),
            Bg::Pixmap(t) => {
                let tile = if Rc::ptr_eq(t, pix) {
                    return;
                } else {
                    t.borrow()
                };
                fill(
                    &mut pix.borrow_mut(),
                    &Ink {
                        func: 3,
                        planes: !0,
                        fill: Fill::Tile(&tile, w.ax, w.ay),
                    },
                )
            }
            _ => {}
        }
    }
    /// Fill part of a window, in canvas coordinates, with its background.
    pub fn paint_background(&self, id: u32, part: &Region) {
        let Some(o) = self.owner(id) else { return };
        let Some(c) = &self.windows[&o].canvas else {
            return;
        };
        self.paint_with(id, part, self.windows[&id].bg.clone(), &c.pix)
    }
    fn expose(&mut self, id: u32, part: &Region) {
        if self.windows[&id].mask() & EXPOSURE == 0 {
            return;
        }
        let bounds = [part.bounds()];
        let list = if part.rects().len() > 64 {
            &bounds
        } else {
            part.rects()
        };
        for (i, r) in list.iter().enumerate() {
            let e = Ev::new(
                12,
                0,
                &[
                    F::L(id),
                    fx(r.x1),
                    fx(r.y1),
                    fx(r.w()),
                    fx(r.h()),
                    F::S((list.len() - 1 - i) as u16),
                ],
            );
            self.tell(id, EXPOSURE, &e)
        }
    }
    /// Report whether other windows cover this one.
    fn look(&mut self, id: u32) {
        let Some(w) = self.windows.get_mut(&id) else {
            return;
        };
        let now = if w.border_clip.empty() {
            2
        } else if w.border_clip.area() == w.outer().area() {
            0
        } else {
            1
        };
        if now != std::mem::replace(&mut w.visibility, now) {
            self.tell(id, VISIBILITY, &Ev::new(15, 0, &[F::L(id), F::B(now)]))
        }
    }

    /// Send an event to every program that selected `mask` on a window.
    pub fn tell(&mut self, id: u32, mask: u32, e: &Ev) {
        let Some(w) = self.windows.get(&id) else {
            return;
        };
        if w.mask() & mask == 0 {
            return;
        }
        for (c, m) in w.masks.clone() {
            if m & mask != 0 {
                self.send(c, e)
            }
        }
    }
    /// Send a structure event about `id` to itself and its parent.
    pub fn tell_both(&mut self, id: u32, e: impl Fn(u32) -> Ev) {
        self.tell(id, STRUCTURE, &e(id));
        let parent = self.windows.get(&id).map_or(0, |w| w.parent);
        self.tell(parent, SUBSTRUCTURE, &e(parent))
    }
    /// Another program that manages the children of this window.
    pub fn redirector(&self, parent: u32, client: u32) -> bool {
        self.windows.get(&parent).is_some_and(|p| {
            p.masks
                .iter()
                .any(|(c, m)| m & SUB_REDIRECT != 0 && *c != client)
        })
    }

    pub fn create(&mut self, client: u32, depth: u8, r: &mut R) -> Done {
        let id = r.u32()?;
        self.new_id(client, id)?;
        let parent = r.u32()?;
        let (x, y, w, h) = r.rect()?;
        let bw = r.size()?;
        let class = r.u16()?;
        let visual = r.u32()?;
        let p = self.window(parent)?;
        let input_only = match class {
            0 => p.input_only,
            1 => false,
            2 => true,
            _ => return Err(Fail(BAD_VALUE, class as u32)),
        };
        if w == 0 || h == 0 {
            return Err(Fail(BAD_VALUE, 0));
        }
        let (pd, pv) = (p.depth, p.visual);
        let depth = if depth == 0 && !input_only { pd } else { depth };
        let visual = if visual == 0 { pv } else { visual };
        let fits = match visual {
            VISUAL => depth == 24,
            VISUAL_ALPHA => depth == 32,
            _ => false,
        };
        if input_only && (depth != 0 || bw != 0) || !input_only && (!fits || p.input_only) {
            return Err(Fail(BAD_MATCH, id));
        }
        if self.path(parent).len() > DEEPEST {
            return Err(Fail(BAD_ALLOC, id));
        }
        let mut win = self.blank_window(parent, x, y, w, h);
        win.bw = bw;
        win.depth = depth;
        win.visual = visual;
        win.input_only = input_only;
        win.cmap = if visual == pv {
            self.windows[&parent].cmap
        } else {
            0
        };
        win.border = if depth == pd {
            self.windows[&parent].border.clone()
        } else {
            Bg::Pixel(0)
        };
        self.windows.insert(id, win);
        let values = r.u32()?;
        if let Err(e) = self.attributes(client, id, values, r) {
            self.windows.remove(&id);
            return Err(e);
        }
        if let Some(p) = self.windows.get_mut(&parent) {
            p.kids.push(id)
        }
        let overrides = self.windows[&id].overrides;
        let e = Ev::new(
            16,
            0,
            &[
                F::L(parent),
                F::L(id),
                fx(x),
                fx(y),
                fx(w),
                fx(h),
                fx(bw),
                F::B(overrides as u8),
            ],
        );
        self.tell(parent, SUBSTRUCTURE, &e);
        Ok(())
    }
    /// The value list of CreateWindow and ChangeWindowAttributes.
    pub fn attributes(&mut self, client: u32, id: u32, values: u32, r: &mut R) -> Done {
        let (depth, input_only, parent) = {
            let w = self.window(id)?;
            (w.depth, w.input_only, w.parent)
        };
        if input_only && values & 0x51df != 0 {
            return Err(Fail(BAD_MATCH, id));
        }
        let same_depth = |s: &Server, p: u32| -> Done<Shared> {
            let pix = s.pixmap(p)?;
            if pix.borrow().depth != depth {
                return Err(Fail(BAD_MATCH, p));
            }
            Ok(pix)
        };
        for bit in 0..15 {
            if values & (1 << bit) == 0 {
                continue;
            }
            let v = r.u32()?;
            match bit {
                0 => {
                    let bg = match v {
                        0 => Bg::None,
                        1 => Bg::Parent,
                        p => Bg::Pixmap(same_depth(self, p)?),
                    };
                    self.window_mut(id)?.bg = bg
                }
                1 => self.window_mut(id)?.bg = Bg::Pixel(v),
                2 | 3 => {
                    let border = match (bit, v) {
                        (3, p) => Bg::Pixel(p),
                        (_, 0) => self
                            .windows
                            .get(&parent)
                            .map_or(Bg::Pixel(0), |p| p.border.clone()),
                        (_, p) => Bg::Pixmap(same_depth(self, p)?),
                    };
                    self.window_mut(id)?.border = border;
                    self.repaint_border(id)
                }
                4 | 5 if v > 10 => return Err(Fail(BAD_VALUE, v)),
                4 => self.window_mut(id)?.bit_gravity = v as u8,
                5 => self.window_mut(id)?.win_gravity = v as u8,
                6 => self.window_mut(id)?.backing = v.min(2) as u8,
                7 => self.window_mut(id)?.planes = v,
                8 => self.window_mut(id)?.backing_pixel = v,
                9 => self.window_mut(id)?.overrides = v != 0,
                10 => self.window_mut(id)?.save_under = v != 0,
                11 => {
                    if v & !0x1ff_ffff != 0 {
                        return Err(Fail(BAD_VALUE, v));
                    }
                    // Only one program can manage windows. Signalmast does it for separate windows.
                    if id == ROOT && !self.rooted && v & SUB_REDIRECT != 0 {
                        return Err(Fail(BAD_ACCESS, id));
                    }
                    let w = self.window_mut(id)?;
                    let taken = w.masks.iter().filter(|m| m.0 != client);
                    let taken = taken.fold(0, |a, m| a | m.1);
                    if v & taken & (BUTTON_PRESS | SUB_REDIRECT | RESIZE) != 0 {
                        return Err(Fail(BAD_ACCESS, id));
                    }
                    w.masks.retain(|m| m.0 != client);
                    if v != 0 {
                        w.masks.push((client, v))
                    }
                }
                12 => self.window_mut(id)?.dont = v & 0x3fff,
                13 => {
                    if v != 0 && !matches!(self.res.get(&v), Some(Res::Colormap(_))) {
                        return Err(Fail(BAD_COLORMAP, v));
                    }
                    self.window_mut(id)?.cmap = v;
                    let e = Ev::new(32, 0, &[F::L(id), F::L(v), F::B(1), F::B(1)]);
                    self.tell(id, COLORMAP, &e)
                }
                _ => {
                    let c = if v == 0 { None } else { Some(self.cursor(v)?) };
                    self.window_mut(id)?.cursor = c;
                    self.show_cursor()
                }
            }
        }
        if values & 0x200 != 0 {
            self.wm_restyle(id)
        }
        Ok(())
    }
    fn repaint_border(&mut self, id: u32) {
        let w = &self.windows[&id];
        if !w.viewable || w.bw == 0 {
            return;
        }
        let Some(o) = self.owner(id) else { return };
        let part = w.border_clip.minus(&Region::rect(w.inner()));
        let Some(c) = &self.windows[&o].canvas else {
            return;
        };
        self.paint_with(id, &part, w.border.clone(), &c.pix);
        self.soil(o, part.bounds())
    }

    /// MapWindow with the rights of the window manager.
    /// Map all children, from top to bottom, and calculate their visible parts once.
    pub fn map_kids(&mut self, client: u32, id: u32) -> Done {
        let kids = self.window(id)?.kids.clone();
        let owner = self.owner(id).filter(|_| self.windows[&id].viewable);
        let whole = owner.filter(|_| id != ROOT && !self.redirector(id, client));
        for k in kids.into_iter().rev() {
            match self.windows.get_mut(&k) {
                Some(w) if whole.is_some() => {
                    if !std::mem::replace(&mut w.mapped, true) {
                        let flag = w.overrides as u8;
                        self.tell_both(k, |to| Ev::new(19, 0, &[F::L(to), F::L(k), F::B(flag)]));
                        self.mark(k)
                    }
                }
                Some(_) => self.map(client, k)?,
                None => {}
            }
        }
        if let Some(o) = whole {
            if !self.stale.is_empty() {
                self.revalidate(o, None, None);
                self.repoint()
            }
        }
        Ok(())
    }
    pub fn map(&mut self, client: u32, id: u32) -> Done {
        let w = self.window(id)?;
        let (parent, overrides) = (w.parent, w.overrides);
        if w.mapped || id == ROOT {
            return Ok(());
        }
        if !overrides && self.redirector(parent, client) {
            let e = Ev::new(20, 0, &[F::L(parent), F::L(id)]);
            self.tell(parent, SUB_REDIRECT, &e);
            return Ok(());
        }
        if !self.rooted && parent == ROOT && !self.windows[&id].input_only {
            if self.wm_full() {
                return Err(Fail(BAD_ALLOC, id));
            }
            // Signalmast chooses the place before the program hears about it.
            self.wm_before_map(id);
        }
        self.window_mut(id)?.mapped = true;
        self.tell_both(id, |to| {
            Ev::new(19, 0, &[F::L(to), F::L(id), F::B(overrides as u8)])
        });
        self.appear(id)?;
        self.repoint();
        Ok(())
    }
    /// Show a window that was mapped, when its parent is visible.
    fn appear(&mut self, id: u32) -> Done {
        let w = self.window(id)?;
        let parent = w.parent;
        if !self.window(parent)?.viewable {
            return Ok(());
        }
        let (cw, ch, only) = (w.w + 2 * w.bw, w.h + 2 * w.bw, w.input_only);
        if !only && !self.rooted && parent == ROOT {
            self.new_canvas(id, cw, ch, Some(SharedFrame::default()))?;
            self.revalidate(id, None, None);
            self.wm_mapped(id)
        } else {
            match self.owner(parent) {
                Some(o) => {
                    self.mark(id);
                    self.revalidate(o, None, None)
                }
                None => self.window_mut(id)?.viewable = true,
            }
        }
        Ok(())
    }
    pub fn unmap(&mut self, id: u32, from_configure: bool) -> Done {
        let w = self.window(id)?;
        if !w.mapped || id == ROOT {
            return Ok(());
        }
        let parent = w.parent;
        let top = !self.rooted && parent == ROOT && !w.input_only;
        let seen = w.viewable;
        self.window_mut(id)?.mapped = false;
        self.unplace(id);
        self.tell_both(id, |to| {
            Ev::new(18, 0, &[F::L(to), F::L(id), F::B(from_configure as u8)])
        });
        if top {
            self.wm_unmapped(id)
        } else if seen {
            if let Some(o) = self.owner(parent) {
                self.mark(id);
                self.revalidate(o, None, None)
            }
        }
        self.after_hide();
        Ok(())
    }
    pub fn destroy(&mut self, id: u32) {
        if id == ROOT || id == HELPER || !self.windows.contains_key(&id) {
            return;
        }
        let _ = self.unmap(id, false);
        for k in self.windows[&id].kids.clone().into_iter().rev() {
            self.destroy(k)
        }
        self.tell_both(id, |to| Ev::new(17, 0, &[F::L(to), F::L(id)]));
        self.forget_window(id);
        let Some(w) = self.windows.remove(&id) else {
            return;
        };
        if let Some(p) = self.windows.get_mut(&w.parent) {
            p.kids.retain(|k| *k != id)
        }
        let bytes: usize = w.props.iter().map(|p| p.1.data.len()).sum();
        self.props = self.props.saturating_sub(bytes);
        self.selections.retain(|_, s| s.window != id);
        self.after_hide()
    }
    pub fn reparent(&mut self, id: u32, parent: u32, x: i32, y: i32) -> Done {
        let w = self.window(id)?;
        let (was, bw, old, overrides) = (w.mapped, w.bw, w.parent, w.overrides);
        let _ = bw;
        let p = self.window(parent)?;
        if p.input_only && !w.input_only || id == ROOT || id == HELPER {
            return Err(Fail(BAD_MATCH, id));
        }
        let mut up = parent;
        while up != 0 {
            if up == id {
                return Err(Fail(BAD_MATCH, parent));
            }
            up = self.windows[&up].parent
        }
        let mut deep = self.path(parent).len();
        let mut level = vec![id];
        while !level.is_empty() {
            deep += 1;
            let kids = level.iter().filter_map(|w| self.windows.get(w));
            level = kids.flat_map(|w| w.kids.iter().copied()).collect()
        }
        if deep > DEEPEST + 1 {
            return Err(Fail(BAD_ALLOC, id));
        }
        self.unmap(id, false)?;
        if let Some(p) = self.windows.get_mut(&old) {
            p.kids.retain(|k| *k != id)
        }
        let w = self.window_mut(id)?;
        (w.parent, w.x, w.y) = (parent, x, y);
        self.window_mut(parent)?.kids.push(id);
        let e = |to| {
            Ev::new(
                21,
                0,
                &[
                    F::L(to),
                    F::L(id),
                    F::L(parent),
                    fx(x),
                    fx(y),
                    F::B(overrides as u8),
                ],
            )
        };
        self.tell(old, SUBSTRUCTURE, &e(old));
        self.tell_both(id, e);
        if was {
            self.map(0, id)?
        }
        Ok(())
    }
    /// Return a window of a program that ended to the screen.
    pub fn rescue(&mut self, id: u32, client: u32) {
        let Some(w) = self.windows.get(&id) else {
            return;
        };
        if self
            .windows
            .get(&w.parent)
            .is_some_and(|_| w.parent != ROOT && w.parent >> 21 == client)
        {
            let (x, y) = self.root_xy(id);
            let was = w.mapped;
            let _ = self.reparent(id, ROOT, x, y);
            if !was {
                let _ = self.map(0, id);
            }
        } else if !w.mapped {
            let _ = self.map(0, id);
        }
    }
    /// Position of the window content on the screen.
    pub fn root_xy(&self, mut id: u32) -> (i32, i32) {
        let (mut x, mut y) = (0, 0);
        while id != ROOT {
            let Some(w) = self.windows.get(&id) else {
                break;
            };
            x += w.x + w.bw;
            y += w.y + w.bw;
            id = w.parent
        }
        (x, y)
    }

    pub fn configure_request(&mut self, client: u32, id: u32, r: &mut R) -> Done {
        let values = r.u16()?;
        r.skip(2)?;
        let w = self.window(id)?;
        let (mut x, mut y, mut wd, mut hd, mut bw) = (w.x, w.y, w.w, w.h, w.bw);
        let (parent, overrides, only) = (w.parent, w.overrides, w.input_only);
        let (mut sibling, mut mode) = (0, None);
        for bit in 0..7 {
            if values & (1 << bit) == 0 {
                continue;
            }
            let v = r.u32()?;
            let signed = v as u16 as i16 as i32;
            let size = v as u16 as i32;
            match bit {
                0 => x = signed,
                1 => y = signed,
                2 | 3 if size == 0 => return Err(Fail(BAD_VALUE, 0)),
                2 => wd = size,
                3 => hd = size,
                4 if only && size != 0 => return Err(Fail(BAD_MATCH, id)),
                4 => bw = size,
                5 => sibling = v,
                _ if v > 4 => return Err(Fail(BAD_VALUE, v)),
                _ => mode = Some(v as u8),
            }
        }
        if sibling != 0 {
            let s = self.window(sibling)?;
            if mode.is_none() || s.parent != parent || sibling == id {
                return Err(Fail(BAD_MATCH, sibling));
            }
        }
        if id == ROOT {
            return Ok(());
        }
        if !overrides && self.redirector(parent, client) {
            let e = Ev::new(
                23,
                mode.unwrap_or(0),
                &[
                    F::L(parent),
                    F::L(id),
                    F::L(sibling),
                    fx(x),
                    fx(y),
                    fx(wd),
                    fx(hd),
                    fx(bw),
                    F::S(values),
                ],
            );
            self.tell(parent, SUB_REDIRECT, &e);
            return Ok(());
        }
        let w = &self.windows[&id];
        if (wd, hd) != (w.w, w.h) {
            let other = w.masks.iter().find(|m| m.1 & RESIZE != 0 && m.0 != client);
            if let Some(&(c, _)) = other {
                self.send(c, &Ev::new(25, 0, &[F::L(id), fx(wd), fx(hd)]));
                (wd, hd) = (self.windows[&id].w, self.windows[&id].h)
            }
        }
        if !self.rooted && parent == ROOT {
            (x, y, wd, hd) = self.wm_configure(id, values, (x, y, wd, hd));
        }
        let old = self.order(id);
        if let Some(m) = mode {
            self.restack(id, sibling, m)
        }
        let restacked = old != self.order(id);
        self.configure(id, (x, y, wd, hd, bw), restacked)?;
        if restacked && !self.rooted && parent == ROOT {
            let raised = self.windows[&ROOT].kids.last() == Some(&id);
            self.wm_restacked(id, raised)
        }
        Ok(())
    }
    fn order(&self, id: u32) -> Option<u32> {
        let kids = &self.windows.get(&self.windows.get(&id)?.parent)?.kids;
        let at = kids.iter().position(|k| *k == id)?;
        at.checked_sub(1).map(|i| kids[i])
    }
    pub fn restack(&mut self, id: u32, sibling: u32, mode: u8) {
        let parent = self.windows[&id].parent;
        let kids = &self.windows[&parent].kids;
        let Some(at) = kids.iter().position(|k| *k == id) else {
            return;
        };
        let frame = |k: u32| {
            let w = &self.windows[&k];
            Rect::new(w.x, w.y, w.w + 2 * w.bw, w.h + 2 * w.bw)
        };
        let me = frame(id);
        let meets = |list: &[u32]| {
            list.iter().any(|&k| {
                (sibling == 0 || k == sibling)
                    && self.windows[&k].mapped
                    && !frame(k).and(&me).empty()
            })
        };
        let covered = meets(&kids[at + 1..]);
        let covers = meets(&kids[..at]);
        let mode = match mode {
            2 if covered => 0,
            3 if covers => 1,
            4 if covered => 0,
            4 if covers => 1,
            m @ (0 | 1) => m,
            _ => return,
        };
        let Some(p) = self.windows.get_mut(&parent) else {
            return;
        };
        p.kids.remove(at);
        let beside = p.kids.iter().position(|k| *k == sibling);
        let to = match (mode, beside) {
            (0, Some(i)) => i + 1,
            (0, None) => p.kids.len(),
            (_, Some(i)) => i,
            (_, None) => 0,
        };
        p.kids.insert(to, id)
    }
    /// Set the geometry and tell everybody.
    pub fn configure(
        &mut self,
        id: u32,
        (x, y, wd, hd, bw): (i32, i32, i32, i32, i32),
        restacked: bool,
    ) -> Done {
        let above = self.order(id).unwrap_or(0);
        let w = self.window(id)?;
        let old = (w.x, w.y, w.w, w.h, w.bw);
        if old == (x, y, wd, hd, bw) && !restacked {
            return Ok(());
        }
        let (dw, dh) = (wd - w.w, hd - w.h);
        let (parent, viewable, gravity) = (w.parent, w.viewable, w.bit_gravity);
        let (canvas, kids, overrides) = (w.canvas.is_some(), w.kids.clone(), w.overrides);
        // Get the memory first, so that a failure changes nothing.
        let fresh = if canvas && (dw, dh, bw) != (0, 0, w.bw) {
            Some(self.pix(wd + 2 * bw, hd + 2 * bw, w.depth)?)
        } else {
            None
        };
        let w = self.window_mut(id)?;
        (w.x, w.y, w.w, w.h, w.bw) = (x, y, wd, hd, bw);
        self.tell_both(id, |to| {
            configure_event(to, id, above, (x, y, wd, hd, bw), overrides)
        });
        self.wm_moved(id);
        let mut resized = None;
        if dw != 0 || dh != 0 {
            resized = Some((
                id,
                shift(gravity, dw, dh, x - old.0, y - old.1).filter(|_| gravity != 0),
            ));
            for k in kids {
                let Some(q) = self.windows.get_mut(&k) else {
                    continue;
                };
                let gravity = q.win_gravity;
                if gravity == 0 {
                    self.unmap(k, true)?;
                    continue;
                }
                let Some((mx, my)) = shift(gravity, dw, dh, x - old.0, y - old.1) else {
                    continue;
                };
                if (mx, my) != (0, 0) {
                    q.x += mx;
                    q.y += my;
                    let (kx, ky) = (q.x, q.y);
                    self.tell_both(k, |to| Ev::new(24, 0, &[F::L(to), F::L(k), fx(kx), fx(ky)]))
                }
            }
        }
        if viewable {
            if let Some(new) = fresh {
                let c = self.window_mut(id)?.canvas.as_mut();
                let before = c.map(|c| {
                    c.dirty.clear();
                    c.dirty.push(new.borrow().area());
                    std::mem::replace(&mut c.pix, new)
                });
                self.revalidate(id, resized, before)
            }
            if !canvas {
                if let Some(o) = self.owner(parent) {
                    self.revalidate(o, resized, None)
                }
            }
            self.repoint()
        }
        Ok(())
    }
    pub fn circulate(&mut self, client: u32, id: u32, lower: bool) -> Done {
        let kids = self.window(id)?.kids.clone();
        let frame = |k: u32| {
            let w = &self.windows[&k];
            Rect::new(w.x, w.y, w.w + 2 * w.bw, w.h + 2 * w.bw)
        };
        let meets = |a: u32, b: &[u32]| {
            self.windows[&a].mapped
                && b.iter()
                    .any(|&b| self.windows[&b].mapped && !frame(a).and(&frame(b)).empty())
        };
        let found = if lower {
            (0..kids.len()).rev().find(|&i| meets(kids[i], &kids[..i]))
        } else {
            (0..kids.len()).find(|&i| meets(kids[i], &kids[i + 1..]))
        };
        let Some(k) = found.map(|i| kids[i]) else {
            return Ok(());
        };
        let fields = |to| [F::L(to), F::L(k), F::L(0), F::B(lower as u8)];
        if self.redirector(id, client) {
            self.tell(id, SUB_REDIRECT, &Ev::new(27, 0, &fields(id)));
            return Ok(());
        }
        self.restack(k, 0, lower as u8);
        self.tell_both(k, |to| Ev::new(26, 0, &fields(to)));
        if let Some(o) = self.owner(id) {
            self.mark(k);
            self.revalidate(o, None, None)
        }
        self.repoint();
        Ok(())
    }

    /// Give finished pixels to the windows of this computer.
    pub fn show(&mut self) {
        let mut done = vec![];
        let mut damage = vec![];
        for (id, w) in &mut self.windows {
            let Some(c) = &mut w.canvas else { continue };
            if c.dirty.is_empty() {
                continue;
            }
            let Some(frame) = &c.frame else {
                damage.push(*id);
                continue;
            };
            let pix = c.pix.borrow();
            let mut f = lock(frame);
            // The other side takes the whole list, so one message is enough.
            let waiting = !f.dirty.is_empty();
            if (f.w, f.h) != (pix.w as usize, pix.h as usize) {
                f.w = pix.w as usize;
                f.h = pix.h as usize;
                f.data.clone_from(&pix.d);
                f.dirty = vec![pix.area()];
                c.dirty.clear();
            }
            for r in c.dirty.drain(..) {
                let r = r.and(&pix.area());
                if r.empty() {
                    continue;
                }
                for y in r.y1..r.y2 {
                    let at = y as usize * f.w;
                    f.data[at + r.x1 as usize..at + r.x2 as usize]
                        .copy_from_slice(pix.row(r.x1, r.x2, y))
                }
                f.dirty.push(r);
            }
            if f.dirty.len() > 64 {
                let all = f.dirty.drain(..).fold(Rect::default(), |a, b| a.around(&b));
                f.dirty.push(all)
            }
            if !waiting {
                done.push(*id)
            }
        }
        for id in done {
            self.host.run(Cmd::Dirty(id))
        }
        for id in damage {
            if let Some(c) = self.windows.get_mut(&id).and_then(|w| w.canvas.as_mut()) {
                c.dirty.clear()
            }
        }
    }
}
pub fn configure_event(
    to: u32,
    id: u32,
    above: u32,
    (x, y, w, h, bw): (i32, i32, i32, i32, i32),
    overrides: bool,
) -> Ev {
    Ev::new(
        22,
        0,
        &[
            F::L(to),
            F::L(id),
            F::L(above),
            fx(x),
            fx(y),
            fx(w),
            fx(h),
            fx(bw),
            F::B(overrides as u8),
        ],
    )
}
/// How far a picture or child moves inside a window that changes its size.
fn shift(gravity: u8, dw: i32, dh: i32, dx: i32, dy: i32) -> Option<(i32, i32)> {
    Some(match gravity {
        0 => return None,
        10 => (-dx, -dy),
        g => {
            let part = |n: u8, d: i32| match n {
                0 => 0,
                1 => d / 2,
                _ => d,
            };
            (part((g - 1) % 3, dw), part((g - 1) / 3, dh))
        }
    })
}
