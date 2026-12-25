//! The software renderer for core drawing requests.
use super::region::{Rect, Region};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{atomic::AtomicBool, atomic::Ordering, Arc},
};

thread_local! {
    /// Set when the display closes, so that a very long request does not keep its thread alive.
    pub static STOP: RefCell<Arc<AtomicBool>> = RefCell::default();
}
pub fn stopping() -> bool {
    STOP.with(|s| s.borrow().load(Ordering::Relaxed))
}

/// Counts the memory of all pictures of a display.
pub type Meter = Rc<Cell<usize>>;

/// Pixels of a pixmap or of a window with its children. Every depth uses one `u32` per pixel.
pub struct Pix {
    pub w: i32,
    pub h: i32,
    pub depth: u8,
    pub d: Vec<u32>,
    meter: Meter,
}
pub type Shared = Rc<RefCell<Pix>>;
impl Pix {
    pub fn new(w: i32, h: i32, depth: u8, meter: &Meter, most: usize) -> Option<Pix> {
        let n = (w.max(0) as usize).checked_mul(h.max(0) as usize)?;
        if meter.get() + n * 4 > most {
            return None;
        }
        meter.set(meter.get() + n * 4);
        Some(Pix {
            w,
            h,
            depth,
            d: vec![0; n],
            meter: meter.clone(),
        })
    }
    /// A copy that is not counted. For short use only.
    pub fn copy(&self) -> Pix {
        Pix {
            w: self.w,
            h: self.h,
            depth: self.depth,
            d: self.d.clone(),
            meter: {
                let m = Meter::default();
                m.set(self.d.len() * 4);
                m
            },
        }
    }
    /// A copy of the part inside this picture, for short use.
    pub fn copy_part(&self, r: Rect) -> Pix {
        let r = r.and(&self.area());
        let mut d = Vec::with_capacity(r.area() as usize);
        if !r.empty() {
            for y in r.y1..r.y2 {
                d.extend_from_slice(self.row(r.x1, r.x2, y))
            }
        }
        let meter = Meter::default();
        meter.set(d.len() * 4);
        Pix {
            w: r.w().max(0),
            h: r.h().max(0),
            depth: self.depth,
            d,
            meter,
        }
    }
    pub fn area(&self) -> Rect {
        Rect::new(0, 0, self.w, self.h)
    }
    pub fn at(&self, x: i32, y: i32) -> u32 {
        self.d[y as usize * self.w as usize + x as usize]
    }
    pub fn row(&self, x1: i32, x2: i32, y: i32) -> &[u32] {
        let o = y as usize * self.w as usize;
        &self.d[o + x1 as usize..o + x2 as usize]
    }
    pub fn row_mut(&mut self, x1: i32, x2: i32, y: i32) -> &mut [u32] {
        let o = y as usize * self.w as usize;
        &mut self.d[o + x1 as usize..o + x2 as usize]
    }
    /// Copy pixels from another picture, or within the same rows of memory order.
    pub fn blit(&mut self, src: &Pix, to: Rect, dx: i32, dy: i32) {
        let to = to.and(&self.area()).and(&src.area().shift(dx, dy));
        if to.empty() {
            return;
        }
        for y in to.y1..to.y2 {
            self.row_mut(to.x1, to.x2, y)
                .copy_from_slice(src.row(to.x1 - dx, to.x2 - dx, y - dy))
        }
    }
}
impl Drop for Pix {
    fn drop(&mut self) {
        self.meter
            .set(self.meter.get().saturating_sub(self.d.len() * 4))
    }
}
pub fn depth_mask(depth: u8) -> u32 {
    if depth >= 32 {
        !0
    } else {
        (1 << depth) - 1
    }
}

pub fn rop(func: u8, s: u32, d: u32) -> u32 {
    match func {
        0 => 0,
        1 => s & d,
        2 => s & !d,
        3 => s,
        4 => !s & d,
        5 => d,
        6 => s ^ d,
        7 => s | d,
        8 => !(s | d),
        9 => !(s ^ d),
        10 => !d,
        11 => s | !d,
        12 => !s,
        13 => !s | d,
        14 => !(s & d),
        _ => !0,
    }
}

pub enum Fill<'a> {
    Solid(u32),
    /// A repeated picture with its origin.
    Tile(&'a Pix, i32, i32),
    /// Draws where the repeated bitmap is set.
    Stipple(&'a Pix, i32, i32, u32),
    /// Draws the foreground where the bitmap is set and the background elsewhere.
    Opaque(&'a Pix, i32, i32, u32, u32),
}
pub struct Ink<'a> {
    pub func: u8,
    pub planes: u32,
    pub fill: Fill<'a>,
}
impl Ink<'_> {
    pub fn solid(p: u32) -> Self {
        Self {
            func: 3,
            planes: !0,
            fill: Fill::Solid(p),
        }
    }
}

/// Fill `r`, which must be inside the picture.
pub fn fill(dst: &mut Pix, r: Rect, ink: &Ink) {
    let full = depth_mask(dst.depth);
    let pm = ink.planes & full;
    let plain = pm == full;
    if let Fill::Solid(c) = ink.fill {
        if ink.func == 3 && plain {
            for y in r.y1..r.y2 {
                dst.row_mut(r.x1, r.x2, y).fill(c)
            }
        } else {
            for y in r.y1..r.y2 {
                for d in dst.row_mut(r.x1, r.x2, y) {
                    *d = (rop(ink.func, c, *d) & pm) | (*d & !pm)
                }
            }
        }
        return;
    }
    let (t, ox, oy) = match ink.fill {
        Fill::Tile(t, x, y) | Fill::Stipple(t, x, y, _) | Fill::Opaque(t, x, y, ..) => (t, x, y),
        Fill::Solid(_) => return,
    };
    if t.w <= 0 || t.h <= 0 {
        return;
    }
    for y in r.y1..r.y2 {
        let line = t.row(0, t.w, (y - oy).rem_euclid(t.h));
        let mut tx = (r.x1 - ox).rem_euclid(t.w) as usize;
        for d in dst.row_mut(r.x1, r.x2, y) {
            let s = line[tx];
            tx += 1;
            if tx == line.len() {
                tx = 0
            }
            let s = match ink.fill {
                Fill::Stipple(_, _, _, fg) => {
                    if s & 1 == 0 {
                        continue;
                    }
                    fg
                }
                Fill::Opaque(_, _, _, fg, bg) => {
                    if s & 1 == 0 {
                        bg
                    } else {
                        fg
                    }
                }
                _ => s,
            };
            *d = (rop(ink.func, s, *d) & pm) | (*d & !pm)
        }
    }
}

/// Fill the part of `r` inside `clip`.
pub fn paint(dst: &mut Pix, clip: &Region, r: Rect, ink: &Ink) {
    let area = dst.area();
    clip.each(&r, |p| {
        let p = p.and(&area);
        if !p.empty() && !stopping() {
            fill(dst, p, ink)
        }
    })
}

/// Copy from `src` with a function. `dx`, `dy` is the distance from source to destination.
/// `src` may be the picture before the change, so overlapping copies are right.
#[allow(clippy::too_many_arguments)]
pub fn copy(
    dst: &mut Pix,
    clip: &Region,
    r: Rect,
    src: &Pix,
    dx: i32,
    dy: i32,
    func: u8,
    planes: u32,
) {
    let area = dst.area().and(&src.area().shift(dx, dy));
    let full = depth_mask(dst.depth);
    let pm = planes & full;
    clip.each(&r, |p| {
        let p = p.and(&area);
        if p.empty() || stopping() {
            return;
        }
        for y in p.y1..p.y2 {
            let s = src.row(p.x1 - dx, p.x2 - dx, y - dy);
            let d = dst.row_mut(p.x1, p.x2, y);
            if func == 3 && pm == full {
                d.copy_from_slice(s)
            } else {
                for (d, s) in d.iter_mut().zip(s) {
                    *d = (rop(func, *s, *d) & pm) | (*d & !pm)
                }
            }
        }
    })
}
/// Copy inside one picture without a second buffer.
pub fn scroll(pix: &mut Pix, parts: &[Rect], dx: i32, dy: i32) {
    let area = pix.area().and(&pix.area().shift(dx, dy));
    let w = pix.w as usize;
    let mut order: Vec<Rect> = parts
        .iter()
        .map(|p| p.and(&area))
        .filter(|p| !p.empty())
        .collect();
    // Copy the side that is read by others last.
    order.sort_by_key(|r| {
        (
            if dy > 0 { -r.y1 } else { r.y1 },
            if dx > 0 { -r.x1 } else { r.x1 },
        )
    });
    for p in order {
        let mut line = |y: i32| {
            let s = (y - dy) as usize * w;
            pix.d.copy_within(
                s + (p.x1 - dx) as usize..s + (p.x2 - dx) as usize,
                y as usize * w + p.x1 as usize,
            )
        };
        if dy > 0 {
            (p.y1..p.y2).rev().for_each(&mut line)
        } else {
            (p.y1..p.y2).for_each(&mut line)
        }
    }
}

pub type P = (f64, f64);

/// Emit the pixels inside the polygons as rows. Pixel centers have integer coordinates.
pub fn polygon(polys: &[Vec<P>], even_odd: bool, area: Rect, mut out: impl FnMut(Rect)) {
    struct Edge {
        y1: i32,
        y2: i32,
        x: f64,
        step: f64,
        up: bool,
    }
    let mut edges = vec![];
    for p in polys {
        for i in 0..p.len() {
            let (a, b) = (p[i], p[(i + 1) % p.len()]);
            let up = a.1 > b.1;
            let (a, b) = if up { (b, a) } else { (a, b) };
            let (y1, y2) = (a.1.ceil() as i32, b.1.ceil() as i32);
            let (y1, y2) = (y1.max(area.y1), y2.min(area.y2));
            if y1 >= y2 {
                continue;
            }
            let step = (b.0 - a.0) / (b.1 - a.1);
            edges.push(Edge {
                y1,
                y2,
                x: a.0 + (y1 as f64 - a.1) * step,
                step,
                up,
            });
        }
    }
    edges.sort_by_key(|e| e.y1);
    let Some(first) = edges.first() else { return };
    let mut y = first.y1;
    let mut live: Vec<usize> = vec![];
    let mut next = 0;
    while y < area.y2 && (next < edges.len() || !live.is_empty()) {
        if live.is_empty() {
            y = y.max(edges[next].y1)
        }
        while next < edges.len() && edges[next].y1 <= y {
            live.push(next);
            next += 1
        }
        live.retain(|&i| edges[i].y2 > y);
        live.sort_by(|&a, &b| edges[a].x.total_cmp(&edges[b].x));
        let (mut wind, mut start) = (0, 0.);
        let mut last = i32::MIN;
        for &i in &live {
            let e = &edges[i];
            let was = if even_odd { wind & 1 } else { wind };
            wind += if even_odd || e.up { 1 } else { -1 };
            let is = if even_odd { wind & 1 } else { wind };
            if was == 0 && is != 0 {
                start = e.x
            } else if was != 0 && is == 0 {
                let x1 = (start.ceil() as i32).max(area.x1).max(last);
                let x2 = (e.x.ceil() as i32).min(area.x2);
                if x1 < x2 {
                    last = x2;
                    out(Rect {
                        x1,
                        y1: y,
                        x2,
                        y2: y + 1,
                    })
                }
            }
        }
        for &i in &live {
            edges[i].x += edges[i].step
        }
        y += 1;
        if stopping() {
            return;
        }
    }
}

/// Pixels of a line of width zero as short rows. `last` includes the end point.
pub fn thin(a: (i32, i32), b: (i32, i32), last: bool, area: Rect, mut out: impl FnMut(Rect)) {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    if dy == 0 || dx == 0 {
        let end = i32::from(last);
        let (mut r, back) = (
            Rect {
                x1: a.0.min(b.0),
                y1: a.1.min(b.1),
                x2: a.0.max(b.0) + 1,
                y2: a.1.max(b.1) + 1,
            },
            dx < 0 || dy < 0,
        );
        if dx == 0 && dy == 0 {
            if last {
                out(r)
            }
            return;
        }
        match (dy == 0, back) {
            (true, false) => r.x2 -= 1 - end,
            (true, true) => r.x1 += 1 - end,
            (false, false) => r.y2 -= 1 - end,
            (false, true) => r.y1 += 1 - end,
        }
        return out(r);
    }
    let (sx, sy) = (dx.signum(), dy.signum());
    let (ax, ay) = (dx.abs() as i64, dy.abs() as i64);
    let steps = ax.max(ay) - i64::from(!last);
    let n = ax.max(ay);
    // Skip the steps outside the visible area along the long side.
    let (from, to) = {
        let (p, s, lo, hi) = if ax >= ay {
            (a.0, sx, area.x1, area.x2)
        } else {
            (a.1, sy, area.y1, area.y2)
        };
        let (f, t) = if s > 0 {
            (lo - p, hi - 1 - p)
        } else {
            (p - hi + 1, p - lo)
        };
        ((f as i64).max(0), (t as i64).min(steps))
    };
    let mut run: Option<Rect> = None;
    for i in from..=to {
        let minor = |m: i64| ((2 * m * i + n) / (2 * n)) as i32;
        let (x, y) = if ax >= ay {
            (a.0 + sx * i as i32, a.1 + sy * minor(ay))
        } else {
            (a.0 + sx * minor(ax), a.1 + sy * i as i32)
        };
        match &mut run {
            Some(r) if r.y1 == y => {
                r.x1 = r.x1.min(x);
                r.x2 = r.x2.max(x + 1)
            }
            _ => {
                if let Some(r) = run.replace(Rect::new(x, y, 1, 1)) {
                    out(r)
                }
            }
        }
    }
    if let Some(r) = run {
        out(r)
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Cap {
    NotLast,
    Butt,
    Round,
    Projecting,
}
#[derive(Clone, Copy, PartialEq)]
pub enum Join {
    Miter,
    Round,
    Bevel,
}
fn disc(c: P, r: f64) -> Vec<P> {
    let n = ((r * 3.) as usize).clamp(8, 128);
    (0..n)
        .map(|i| {
            let a = i as f64 / n as f64 * std::f64::consts::TAU;
            (c.0 + r * a.cos(), c.1 + r * a.sin())
        })
        .collect()
}
fn turned(mut p: Vec<P>) -> Vec<P> {
    let sum: f64 = (0..p.len())
        .map(|i| {
            let (a, b) = (p[i], p[(i + 1) % p.len()]);
            a.0 * b.1 - b.0 * a.1
        })
        .sum();
    if sum < 0. {
        p.reverse()
    }
    p
}
/// Outline of a wide line as polygons that all turn the same way.
pub fn wide(points: &[P], width: f64, cap: Cap, join: Join, closed: bool, out: &mut Vec<Vec<P>>) {
    let h = width / 2.;
    let mut p: Vec<P> = Vec::with_capacity(points.len());
    for q in points {
        if p.last() != Some(q) {
            p.push(*q)
        }
    }
    let closed = closed && p.len() > 2;
    if p.len() < 2 {
        if let Some(&(x, y)) = p.first() {
            match cap {
                Cap::Round => out.push(disc((x, y), h)),
                Cap::Projecting => out.push(vec![
                    (x - h, y - h),
                    (x + h, y - h),
                    (x + h, y + h),
                    (x - h, y + h),
                ]),
                _ => {}
            }
        }
        return;
    }
    let normal = |a: P, b: P| {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let l = dx.hypot(dy);
        (dx / l * h, dy / l * h)
    };
    let n = p.len();
    for i in 0..n - 1 {
        let (mut a, mut b) = (p[i], p[i + 1]);
        let (ux, uy) = normal(a, b);
        if cap == Cap::Projecting && !closed {
            if i == 0 {
                a = (a.0 - ux, a.1 - uy)
            }
            if i == n - 2 {
                b = (b.0 + ux, b.1 + uy)
            }
        }
        out.push(turned(vec![
            (a.0 - uy, a.1 + ux),
            (b.0 - uy, b.1 + ux),
            (b.0 + uy, b.1 - ux),
            (a.0 + uy, a.1 - ux),
        ]));
    }
    if cap == Cap::Round && !closed {
        out.push(disc(p[0], h));
        out.push(disc(p[n - 1], h));
    }
    let mut corner = |a: P, m: P, b: P| {
        if join == Join::Round {
            return out.push(disc(m, h));
        }
        let (u, v) = (normal(a, m), normal(m, b));
        let cross = u.0 * v.1 - u.1 * v.0;
        if cross == 0. {
            return;
        }
        let s = -cross.signum();
        let q1 = (m.0 - s * u.1, m.1 + s * u.0);
        let q2 = (m.0 - s * v.1, m.1 + s * v.0);
        let mut tri = vec![m, q1];
        if join == Join::Miter {
            // The X limit is an angle of eleven degrees.
            let cos = (u.0 * v.0 + u.1 * v.1) / (h * h);
            if cos > -0.9816 {
                let k = 1. / (1. + cos);
                tri.push((
                    m.0 + (q1.0 - m.0 + q2.0 - m.0) * k,
                    m.1 + (q1.1 - m.1 + q2.1 - m.1) * k,
                ))
            }
        }
        tri.push(q2);
        out.push(turned(tri))
    };
    for i in 1..n - 1 {
        corner(p[i - 1], p[i], p[i + 1])
    }
    if closed {
        corner(p[n - 2], p[0], p[1])
    }
}

/// Cut a line into dashes. Returns (is even dash, points).
pub fn dashes(points: &[P], list: &[u8], offset: i32) -> Vec<(bool, Vec<P>)> {
    let mut list: Vec<f64> = list.iter().map(|&d| d.max(1) as f64).collect();
    if list.is_empty() {
        list = vec![4., 4.]
    }
    if list.len() % 2 == 1 {
        list.extend_from_within(..)
    }
    let total: f64 = list.iter().sum();
    let mut left = (offset as f64).rem_euclid(total);
    let mut i = 0;
    while left >= list[i] {
        left -= list[i];
        i = (i + 1) % list.len()
    }
    let mut left = list[i] - left;
    let mut out = vec![];
    let mut now = points.first().map(|p| vec![*p]).unwrap_or_default();
    for w in points.windows(2) {
        let (a, b) = (w[0], w[1]);
        // Thin lines count steps along the long side.
        let len = (b.0 - a.0).abs().max((b.1 - a.1).abs());
        let mut at = 0.;
        while len - at > left {
            at += left;
            let q = (a.0 + (b.0 - a.0) * at / len, a.1 + (b.1 - a.1) * at / len);
            now.push(q);
            out.push((i % 2 == 0, std::mem::replace(&mut now, vec![q])));
            i = (i + 1) % list.len();
            left = list[i];
            // A dash is at least one pixel, so this ends. A hostile list cannot use much memory.
            if out.len() > 200_000 {
                return out;
            }
        }
        left -= len - at;
        now.push(b)
    }
    if now.len() > 1 {
        out.push((i % 2 == 0, now))
    }
    out
}

/// Points on an arc. Angles are in degrees times 64, counted against the clock.
pub fn arc_points(x: i32, y: i32, w: i32, h: i32, a1: i32, a2: i32) -> Vec<P> {
    let (rx, ry) = (w as f64 / 2., h as f64 / 2.);
    let (cx, cy) = (x as f64 + rx, y as f64 + ry);
    let a2 = a2.clamp(-23040, 23040);
    let full = a2.abs() == 23040;
    let n = (((rx + ry) * a2.abs() as f64 / 11520.) as usize).clamp(8, 4096);
    (0..=n - usize::from(full))
        .map(|i| {
            let a =
                (a1 as f64 + a2 as f64 * i as f64 / n as f64) / 64. * std::f64::consts::PI / 180.;
            (cx + rx * a.cos(), cy - ry * a.sin())
        })
        .collect()
}

/// Draw `alpha` (one byte per pixel) in a color. Smooth edges need a plain copy in full color.
#[allow(clippy::too_many_arguments)]
pub fn stamp(
    dst: &mut Pix,
    clip: &Region,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    alpha: &[u8],
    ink: &Ink,
) {
    let r = Rect::new(x, y, w, h).and(&dst.area());
    let smooth = match ink.fill {
        Fill::Solid(c) if ink.func == 3 && dst.depth >= 24 && ink.planes & 0xffffff == 0xffffff => {
            Some(c)
        }
        _ => None,
    };
    clip.each(&r, |p| {
        for py in p.y1..p.y2 {
            let line = &alpha[((py - y) * w) as usize..];
            for px in p.x1..p.x2 {
                let a = line[(px - x) as usize] as u32;
                if a == 0 {
                    continue;
                }
                match smooth {
                    Some(c) if a < 255 => {
                        let d = &mut dst.row_mut(px, px + 1, py)[0];
                        *d = mix(*d, c, a)
                    }
                    Some(c) => dst.row_mut(px, px + 1, py)[0] = c,
                    None if a >= 110 => fill(dst, Rect::new(px, py, 1, 1), ink),
                    None => {}
                }
            }
        }
    })
}
fn mix(d: u32, s: u32, a: u32) -> u32 {
    let b = 255 - a;
    let two = |d: u32, s: u32| {
        let t = (d & 0xff00ff) * b + (s & 0xff00ff) * a + 0x800080;
        ((t + ((t >> 8) & 0xff00ff)) >> 8) & 0xff00ff
    };
    two(d, s) | two(d >> 8, s >> 8) << 8
}
