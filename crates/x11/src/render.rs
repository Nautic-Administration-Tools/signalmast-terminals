//! The RENDER extension: pictures with transparency, smooth text, gradients and transforms.
use super::{
    draw::{self, Pix, Shared, P},
    model::*,
    paint::{bitmap_region, rects},
    region::{Rect, Region},
    server::*,
    tree::Target,
    wire::*,
};
use std::{
    cell::{Ref, RefCell},
    collections::HashMap,
    ops::Deref,
    rc::Rc,
};

const ERRORS: u8 = EXTENSIONS[4].2;
const BAD_FORMAT: u8 = ERRORS;
const BAD_PICTURE: u8 = ERRORS + 1;
const BAD_OP: u8 = ERRORS + 2;
const BAD_SET: u8 = ERRORS + 3;
const BAD_GLYPH: u8 = ERRORS + 4;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Fmt {
    Argb = 1,
    Rgb,
    A8,
    A1,
    A4,
    Rgb565,
}
impl Fmt {
    const ALL: [Fmt; 6] = [Fmt::Argb, Fmt::Rgb, Fmt::A8, Fmt::A1, Fmt::A4, Fmt::Rgb565];
    fn from(id: u32) -> Done<Fmt> {
        Self::ALL
            .into_iter()
            .find(|f| *f as u32 == id)
            .ok_or(Fail(BAD_FORMAT, id))
    }
    pub fn depth(self) -> u8 {
        match self {
            Fmt::Argb => 32,
            Fmt::Rgb => 24,
            Fmt::A8 => 8,
            Fmt::A1 => 1,
            Fmt::A4 => 4,
            Fmt::Rgb565 => 16,
        }
    }
    /// A stored pixel as premultiplied color.
    fn load(self, v: u32) -> u32 {
        match self {
            Fmt::Argb => v,
            Fmt::Rgb => v | 0xff00_0000,
            Fmt::A8 => v << 24,
            Fmt::A1 => (v & 1) * 0xff00_0000,
            Fmt::A4 => (v & 15) * 17 << 24,
            Fmt::Rgb565 => {
                let (r, g, b) = (v >> 11 & 31, v >> 5 & 63, v & 31);
                0xff00_0000 | (r << 3 | r >> 2) << 16 | (g << 2 | g >> 4) << 8 | b << 3 | b >> 2
            }
        }
    }
    fn store(self, v: u32) -> u32 {
        match self {
            Fmt::Argb => v,
            Fmt::Rgb => v & 0xffffff,
            Fmt::A8 => v >> 24,
            Fmt::A1 => v >> 31,
            Fmt::A4 => v >> 28,
            Fmt::Rgb565 => (v >> 19 & 31) << 11 | (v >> 10 & 63) << 5 | v >> 3 & 31,
        }
    }
}

#[derive(Clone)]
pub enum Paint {
    Window(u32),
    Pixmap(u32, Shared),
    Solid(u32),
    Linear(P, P, Rc<Vec<u32>>),
    Radial(P, f64, P, f64, Rc<Vec<u32>>),
    Conical(P, f64, Rc<Vec<u32>>),
}
#[derive(Clone)]
pub struct Picture {
    pub paint: Paint,
    fmt: Fmt,
    /// None, normal, pad or reflect.
    repeat: u8,
    matrix: Option<[f64; 9]>,
    smooth: bool,
    clip: Option<Rc<Region>>,
    cx: i32,
    cy: i32,
    components: bool,
    inferiors: bool,
}
impl Picture {
    pub fn bytes(&self) -> usize {
        let table = match &self.paint {
            Paint::Linear(.., t) | Paint::Radial(.., t) | Paint::Conical(.., t) => t.len() * 4,
            _ => 0,
        };
        table + self.clip.as_ref().map_or(0, |c| c.bytes())
    }
    fn new(paint: Paint, fmt: Fmt) -> Self {
        Self {
            paint,
            fmt,
            repeat: 0,
            matrix: None,
            smooth: false,
            clip: None,
            cx: 0,
            cy: 0,
            components: false,
            inferiors: false,
        }
    }
}
struct Mask {
    w: i32,
    h: i32,
    x: i32,
    y: i32,
    dx: i32,
    dy: i32,
    /// Alpha, or a color per pixel for text on flat screens.
    alpha: Vec<u8>,
    color: Vec<u32>,
}
pub struct GlyphSet {
    fmt: Fmt,
    glyphs: RefCell<HashMap<u32, Rc<Mask>>>,
    meter: draw::Meter,
    size: std::cell::Cell<usize>,
}
impl GlyphSet {
    /// Forget the memory of a glyph that was removed or replaced.
    fn gone(&self, m: &Mask) {
        let n = m.bytes().min(self.size.get());
        self.size.set(self.size.get() - n);
        self.meter.set(self.meter.get().saturating_sub(n))
    }
}
impl Mask {
    fn bytes(&self) -> usize {
        self.alpha.len() + self.color.len() * 4 + 100
    }
}
impl Drop for GlyphSet {
    fn drop(&mut self) {
        self.meter
            .set(self.meter.get().saturating_sub(self.size.get()))
    }
}

/// Multiply all four parts by `a` / 255.
fn scale(c: u32, a: u32) -> u32 {
    let two = |v: u32| {
        let t = (v & 0xff00ff) * a + 0x800080;
        (t + (t >> 8 & 0xff00ff)) >> 8 & 0xff00ff
    };
    two(c) | two(c >> 8) << 8
}
fn add(a: u32, b: u32) -> u32 {
    let two = |a: u32, b: u32| {
        let t = (a & 0xff00ff) + (b & 0xff00ff);
        let over = (t >> 8 & 0x10001) * 255;
        (t | over) & 0xff00ff
    };
    two(a, b) | two(a >> 8, b >> 8) << 8
}
fn div255(v: u32) -> u32 {
    let t = v + 128;
    (t + (t >> 8)) >> 8
}
/// One color part. `s` and `d` are premultiplied, `sa` and `da` are their alphas.
fn part(op: u8, s: u32, sa: u32, d: u32, da: u32) -> u32 {
    let (fa, fb) = match op {
        0 => (0, 0),
        1 => (255, 0),
        2 => (0, 255),
        3 => (255, 255 - sa),
        4 => (255 - da, 255),
        5 => (da, 0),
        6 => (0, sa),
        7 => (255 - da, 0),
        8 => (0, 255 - sa),
        9 => (da, 255 - sa),
        10 => (255 - da, sa),
        11 => (255 - da, 255 - sa),
        13 => {
            let room = 255 - da;
            let fa = if sa <= room {
                255
            } else {
                room * 255 / sa.max(1)
            };
            (fa, 255)
        }
        _ => (255, 255),
    };
    (div255(s * fa) + div255(d * fb)).min(255)
}
/// PDF blend modes. The formula works on plain colors from 0 to 1.
fn blend(op: u8, s: u32, sa: u32, d: u32, da: u32) -> u32 {
    let (sf, df) = (sa as f32 / 255., da as f32 / 255.);
    let cs = if sa == 0 { 0. } else { s as f32 / sa as f32 };
    let cd = if da == 0 { 0. } else { d as f32 / da as f32 };
    let hard = |cs: f32, cd: f32| {
        if cs <= 0.5 {
            2. * cs * cd
        } else {
            1. - 2. * (1. - cs) * (1. - cd)
        }
    };
    let b = match op {
        0x30 => cs * cd,
        0x31 => cs + cd - cs * cd,
        0x32 => hard(cd, cs),
        0x33 => cs.min(cd),
        0x34 => cs.max(cd),
        0x35 => {
            if cd <= 0. {
                0.
            } else if cs >= 1. {
                1.
            } else {
                (cd / (1. - cs)).min(1.)
            }
        }
        0x36 => {
            if cd >= 1. {
                1.
            } else if cs <= 0. {
                0.
            } else {
                1. - ((1. - cd) / cs).min(1.)
            }
        }
        0x37 => hard(cs, cd),
        0x38 => {
            let g = if cd <= 0.25 {
                ((16. * cd - 12.) * cd + 4.) * cd
            } else {
                cd.sqrt()
            };
            if cs <= 0.5 {
                cd - (1. - 2. * cs) * cd * (1. - cd)
            } else {
                cd + (2. * cs - 1.) * (g - cd)
            }
        }
        0x39 => (cs - cd).abs(),
        0x3a => cs + cd - 2. * cs * cd,
        _ => cs,
    };
    let c = (1. - df) * sf * cs + (1. - sf) * df * cd + sf * df * b;
    (c * 255. + 0.5).clamp(0., 255.) as u32
}
/// Combine a pixel. `m` has a mask value for every part.
fn combine(op: u8, s: u32, m: u32, components: bool, d: u32) -> u32 {
    let at = |v: u32, i: u32| v >> i & 0xff;
    let (sa, da) = (at(s, 24), at(d, 24));
    let mut out = 0;
    for i in [0, 8, 16, 24] {
        let mv = if components { at(m, i) } else { at(m, 24) };
        let (sv, sv_a) = (div255(at(s, i) * mv), div255(sa * mv));
        let v = if op >= 0x30 {
            if i == 24 {
                part(3, sv, sv_a, da, da)
            } else {
                blend(op, sv, sv_a, at(d, i), da)
            }
        } else {
            part(op, sv, sv_a, at(d, i), da)
        };
        out |= v << i
    }
    out
}

/// Pixels of a source, borrowed or copied when the target is the same picture.
enum Hold<'a> {
    Ref(Ref<'a, Pix>),
    Own(Pix),
}
impl Deref for Hold<'_> {
    type Target = Pix;
    fn deref(&self) -> &Pix {
        match self {
            Hold::Ref(r) => r,
            Hold::Own(p) => p,
        }
    }
}
enum From<'a> {
    Solid(u32),
    Pixels {
        pix: Hold<'a>,
        /// The part of the picture that is the source.
        area: Rect,
        fmt: Fmt,
    },
    Color(&'a Paint),
}
struct Source<'a> {
    from: From<'a>,
    repeat: u8,
    matrix: Option<[f64; 9]>,
    smooth: bool,
}
fn wrap(v: i32, n: i32, repeat: u8) -> Option<i32> {
    if v >= 0 && v < n {
        return Some(v);
    }
    if n <= 0 {
        return None;
    }
    match repeat {
        1 => Some(v.rem_euclid(n)),
        2 => Some(v.clamp(0, n - 1)),
        3 => {
            let m = v.rem_euclid(2 * n);
            Some(if m < n { m } else { 2 * n - 1 - m })
        }
        _ => None,
    }
}
impl Source<'_> {
    /// Fill `out` with the pixels from (x, y) to the right.
    fn row(&self, x: i32, y: i32, out: &mut [u32]) {
        match &self.from {
            From::Solid(c) => out.fill(*c),
            From::Color(p) => {
                for (i, o) in out.iter_mut().enumerate() {
                    let at = self.at(x + i as i32, y);
                    *o = gradient(p, self.repeat, at)
                }
            }
            From::Pixels { pix, area, fmt } => {
                let (w, h) = (area.w(), area.h());
                let get = |x: i32, y: i32| match (wrap(x, w, self.repeat), wrap(y, h, self.repeat))
                {
                    (Some(x), Some(y)) => fmt.load(pix.at(area.x1 + x, area.y1 + y)),
                    _ => 0,
                };
                if self.matrix.is_none() {
                    let Some(sy) = wrap(y, h, self.repeat) else {
                        return out.fill(0);
                    };
                    let n = out.len() as i32;
                    let row = pix.row(area.x1, area.x2, area.y1 + sy);
                    let mut i = 0;
                    while i < n {
                        let sx = x.saturating_add(i);
                        if self.repeat == 3 || self.repeat == 2 && !(0..w).contains(&sx) {
                            out[i as usize] = get(sx, y);
                            i += 1;
                            continue;
                        }
                        // Copy up to the edge at once.
                        let from = if self.repeat == 1 {
                            sx.rem_euclid(w)
                        } else {
                            sx
                        };
                        if from < 0 {
                            let end = (n - i).min(from.saturating_neg());
                            out[i as usize..(i + end) as usize].fill(0);
                            i += end;
                            continue;
                        }
                        if from >= w {
                            out[i as usize..].fill(0);
                            break;
                        }
                        let count = (w - from).min(n - i);
                        let part = &row[from as usize..(from + count) as usize];
                        let to = &mut out[i as usize..(i + count) as usize];
                        if *fmt == Fmt::Argb {
                            to.copy_from_slice(part)
                        } else {
                            to.iter_mut().zip(part).for_each(|(o, v)| *o = fmt.load(*v))
                        }
                        i += count
                    }
                    return;
                }
                for (i, o) in out.iter_mut().enumerate() {
                    let (u, v) = self.at(x + i as i32, y);
                    if !u.is_finite() || !v.is_finite() || u.abs() > 1e9 || v.abs() > 1e9 {
                        *o = 0;
                        continue;
                    }
                    if !self.smooth {
                        // Exactly on an edge belongs to the pixel before it.
                        let e = 1. / 65536.;
                        *o = get((u - e).floor() as i32, (v - e).floor() as i32);
                        continue;
                    }
                    let (u, v) = (u - 0.5, v - 0.5);
                    let (fx, fy) = (u.floor(), v.floor());
                    let (ix, iy) = (fx as i32, fy as i32);
                    let (a, b) = (((u - fx) * 256.) as u32, ((v - fy) * 256.) as u32);
                    let p = [
                        (get(ix, iy), (256 - a) * (256 - b)),
                        (get(ix + 1, iy), a * (256 - b)),
                        (get(ix, iy + 1), (256 - a) * b),
                        (get(ix + 1, iy + 1), a * b),
                    ];
                    *o = [0, 8, 16, 24].into_iter().fold(0, |all, s| {
                        let sum: u32 = p.iter().map(|(c, k)| (c >> s & 0xff) * k).sum();
                        all | (sum + 0x8000 >> 16) << s
                    })
                }
            }
        }
    }
    /// The place in the source for the center of a target pixel.
    fn at(&self, x: i32, y: i32) -> P {
        let (x, y) = (x as f64 + 0.5, y as f64 + 0.5);
        match &self.matrix {
            None => (x, y),
            Some(m) => {
                let w = m[6] * x + m[7] * y + m[8];
                (
                    (m[0] * x + m[1] * y + m[2]) / w,
                    (m[3] * x + m[4] * y + m[5]) / w,
                )
            }
        }
    }
}
const STEPS: usize = 1024;
fn gradient(p: &Paint, repeat: u8, (x, y): P) -> u32 {
    let (t, colors) = match p {
        Paint::Linear(a, b, c) => {
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let l = dx * dx + dy * dy;
            if l == 0. {
                (0., c)
            } else {
                (((x - a.0) * dx + (y - a.1) * dy) / l, c)
            }
        }
        Paint::Radial(a, r1, b, r2, c) => {
            // The largest circle through this point that has a radius.
            let (cx, cy, dr) = (b.0 - a.0, b.1 - a.1, r2 - r1);
            let (px, py) = (x - a.0, y - a.1);
            let qa = cx * cx + cy * cy - dr * dr;
            let qb = px * cx + py * cy + r1 * dr;
            let qc = px * px + py * py - r1 * r1;
            let good = |t: f64| r1 + t * dr >= 0. && (repeat != 0 || (0. ..=1.).contains(&t));
            let t = if qa.abs() < 1e-9 {
                if qb == 0. {
                    return 0;
                }
                qc / (2. * qb)
            } else {
                let disc = qb * qb - qa * qc;
                if disc < 0. {
                    return 0;
                }
                let s = disc.sqrt();
                let (t1, t2) = ((qb + s) / qa, (qb - s) / qa);
                let (t1, t2) = if t1 >= t2 { (t1, t2) } else { (t2, t1) };
                if good(t1) {
                    t1
                } else {
                    t2
                }
            };
            if !good(t) {
                return 0;
            }
            (t, c)
        }
        Paint::Conical(a, angle, c) => {
            let v = (y - a.1).atan2(x - a.0) + angle.to_radians();
            (1. - (v / std::f64::consts::TAU).rem_euclid(1.), c)
        }
        _ => return 0,
    };
    let t = match repeat {
        0 if !(0. ..=1.).contains(&t) => return 0,
        1 => t.rem_euclid(1.),
        3 => {
            let m = t.rem_euclid(2.);
            if m > 1. {
                2. - m
            } else {
                m
            }
        }
        _ => t.clamp(0., 1.),
    };
    if t.is_nan() {
        return 0;
    }
    colors[(t * (STEPS - 1) as f64).round() as usize]
}
/// A table of colors between the stops of a gradient.
fn stops(r: &mut R) -> Done<Rc<Vec<u32>>> {
    let n = r.u32()? as usize;
    if n == 0 || n > r.left() / 12 {
        return Err(Fail(BAD_VALUE, n as u32));
    }
    let mut at = Vec::with_capacity(n);
    for _ in 0..n {
        at.push(r.i32()? as f64 / 65536.)
    }
    let mut colors = Vec::with_capacity(n);
    for _ in 0..n {
        let c = [r.u16()?, r.u16()?, r.u16()?, r.u16()?];
        colors.push(c.map(|v| v as f64 / 65535.))
    }
    let mut i = 0;
    Ok(Rc::new(
        (0..STEPS)
            .map(|s| {
                let t = s as f64 / (STEPS - 1) as f64;
                while i < n && at[i] < t {
                    i += 1
                }
                let c = if i == 0 {
                    colors[0]
                } else if i == n {
                    colors[n - 1]
                } else {
                    let k = (t - at[i - 1]) / (at[i] - at[i - 1]).max(1e-9);
                    std::array::from_fn(|j| colors[i - 1][j] * (1. - k) + colors[i][j] * k)
                };
                premultiplied(c)
            })
            .collect(),
    ))
}
/// Red, green, blue and alpha from 0 to 1.
fn premultiplied([r, g, b, a]: [f64; 4]) -> u32 {
    let v = |c: f64| (c * a * 255.).round().clamp(0., 255.) as u32;
    (a * 255.).round().clamp(0., 255.) as u32 * (1 << 24) | v(r) << 16 | v(g) << 8 | v(b)
}
/// Colors in requests are premultiplied already.
fn color(r: &mut R) -> Done<u32> {
    let c = [r.u16()?, r.u16()?, r.u16()?, r.u16()?].map(|v| v as u32 >> 8);
    Ok(c[3] << 24 | c[0] << 16 | c[1] << 8 | c[2])
}

/// Add the coverage of a convex shape to a mask with 8 bits.
fn cover(mask: &mut Pix, at: (i32, i32), p: &[P]) {
    const FINE: i32 = 15;
    let low = p.iter().fold(f64::MAX, |a, p| a.min(p.1)) - at.1 as f64;
    let high = p.iter().fold(f64::MIN, |a, p| a.max(p.1)) - at.1 as f64;
    if !low.is_finite() || !high.is_finite() {
        return;
    }
    let (y1, y2) = (
        (low.floor() as i32).max(0),
        (high.ceil() as i32).min(mask.h),
    );
    let w = mask.w as f64;
    for y in y1..y2 {
        let row = mask.row_mut(0, mask.w, y);
        for k in 0..FINE {
            let sy = y as f64 + (k as f64 + 0.5) / FINE as f64 + at.1 as f64;
            let (mut x1, mut x2) = (f64::MAX, f64::MIN);
            for i in 0..p.len() {
                let (a, b) = (p[i], p[(i + 1) % p.len()]);
                if (a.1 <= sy) != (b.1 <= sy) {
                    let x = a.0 + (b.0 - a.0) * (sy - a.1) / (b.1 - a.1);
                    x1 = x1.min(x);
                    x2 = x2.max(x)
                }
            }
            let (x1, x2) = (
                (x1 - at.0 as f64).clamp(0., w),
                (x2 - at.0 as f64).clamp(0., w),
            );
            if x1 >= x2 {
                continue;
            }
            // Parts are kept in 1/256 of one fine row. `finish` brings them to 8 bits.
            let (i1, i2) = (x1 as usize, x2 as usize);
            if i1 == i2 {
                row[i1] += ((x2 - x1) * 256.) as u32;
                continue;
            }
            row[i1] += ((i1 as f64 + 1. - x1) * 256.) as u32;
            row[i1 + 1..i2].iter_mut().for_each(|v| *v += 256);
            if i2 < row.len() {
                row[i2] += ((x2 - i2 as f64) * 256.) as u32
            }
        }
    }
}
fn finish(mask: &mut Pix, sharp: bool) {
    for v in &mut mask.d {
        *v = (*v * 17 + 128 >> 8).min(255);
        if sharp {
            *v = if *v >= 128 { 255 } else { 0 }
        }
    }
}

impl Server {
    fn picture(&self, id: u32) -> Done<&Picture> {
        match self.res.get(&id) {
            Some(Res::Picture(p)) => Ok(p),
            _ => Err(Fail(BAD_PICTURE, id)),
        }
    }
    fn glyph_set(&self, id: u32) -> Done<Rc<GlyphSet>> {
        match self.res.get(&id) {
            Some(Res::Glyphs(g)) => Ok(g.clone()),
            _ => Err(Fail(BAD_SET, id)),
        }
    }
    /// Where a picture is drawn, and the clip.
    fn render_target(&self, id: u32) -> Done<(Target, Rc<Region>, Fmt)> {
        let p = self.picture(id)?;
        let t = match &p.paint {
            Paint::Window(w) => self.target(*w, p.inferiors)?,
            Paint::Pixmap(id, pix) => {
                let (area, depth) = (pix.borrow().area(), pix.borrow().depth);
                Target {
                    pix: pix.clone(),
                    ox: 0,
                    oy: 0,
                    clip: Rc::new(Region::rect(area)),
                    depth,
                    owner: None,
                    draw: *id,
                }
            }
            _ => return Err(Fail(BAD_MATCH, id)),
        };
        let clip = match &p.clip {
            Some(c) => Rc::new(t.clip.and(&c.shifted(t.ox + p.cx, t.oy + p.cy))),
            None => t.clip.clone(),
        };
        Ok((t, clip, p.fmt))
    }
    fn source<'a>(&'a self, p: &'a Picture, target: &Shared) -> Done<Source<'a>> {
        let hold = |pix: &'a Shared| {
            if Rc::ptr_eq(pix, target) {
                Hold::Own(pix.borrow().copy())
            } else {
                Hold::Ref(pix.borrow())
            }
        };
        let from = match &p.paint {
            Paint::Solid(c) => From::Solid(*c),
            Paint::Pixmap(_, pix) => {
                let pix = hold(pix);
                let area = pix.area();
                if area.w() == 1 && area.h() == 1 && p.repeat != 0 {
                    From::Solid(p.fmt.load(pix.at(0, 0)))
                } else {
                    From::Pixels {
                        pix,
                        area,
                        fmt: p.fmt,
                    }
                }
            }
            Paint::Window(w) => {
                let win = self.window(*w)?;
                let owner = self.owner(*w).filter(|_| win.viewable);
                let pix = match owner.and_then(|o| self.windows[&o].canvas.as_ref()) {
                    Some(c) => hold(&c.pix),
                    None => Hold::Ref(self.blank.borrow()),
                };
                // Parts outside the canvas do not exist.
                let area = win.inner().and(&pix.area());
                if area != win.inner() || area.empty() {
                    let mut own = Pix::new(win.w, win.h, 24, &self.meter, MOST_PIXELS)
                        .ok_or(Fail(BAD_ALLOC, 0))?;
                    if !area.empty() {
                        own.blit(&pix, area.shift(-win.ax, -win.ay), -win.ax, -win.ay)
                    }
                    let area = own.area();
                    From::Pixels {
                        pix: Hold::Own(own),
                        area,
                        fmt: p.fmt,
                    }
                } else {
                    From::Pixels {
                        pix,
                        area,
                        fmt: p.fmt,
                    }
                }
            }
            other => From::Color(other),
        };
        Ok(Source {
            from,
            repeat: p.repeat,
            matrix: p.matrix,
            smooth: p.smooth,
        })
    }

    pub fn render(&mut self, id: u32, minor: u8, r: &mut R) -> Done {
        match minor {
            0 => self.reply(id, 0, |w| {
                w.u32(0).u32(11);
            }),
            1 => self.reply(id, 0, |w| {
                w.u32(6).u32(1).u32(6).u32(2).u32(1).u32(0);
                let shifts: [[u16; 8]; 6] = [
                    [16, 255, 8, 255, 0, 255, 24, 255],
                    [16, 255, 8, 255, 0, 255, 0, 0],
                    [0, 0, 0, 0, 0, 0, 0, 255],
                    [0, 0, 0, 0, 0, 0, 0, 1],
                    [0, 0, 0, 0, 0, 0, 0, 15],
                    [11, 31, 5, 63, 0, 31, 0, 0],
                ];
                for (f, s) in Fmt::ALL.into_iter().zip(shifts) {
                    w.u32(f as u32).u8(1).u8(f.depth()).u16(0);
                    for v in s {
                        w.u16(v);
                    }
                    w.u32(0);
                }
                w.u32(6).u32(Fmt::Rgb as u32);
                for (depth, v) in [
                    (24u8, Some((VISUAL, Fmt::Rgb))),
                    (1, None),
                    (4, None),
                    (8, None),
                    (16, None),
                    (32, Some((VISUAL_ALPHA, Fmt::Argb))),
                ] {
                    w.u8(depth).u8(0).u16(v.is_some() as u16).u32(0);
                    if let Some((v, f)) = v {
                        w.u32(v).u32(f as u32);
                    }
                }
                w.u32(0);
            }),
            2 => return Err(Fail(BAD_MATCH, 0)),
            4 => {
                let p = r.u32()?;
                self.new_id(id, p)?;
                let (d, f) = (r.u32()?, Fmt::from(r.u32()?)?);
                let (paint, depth) = match self.res.get(&d) {
                    Some(Res::Pixmap(x)) => (Paint::Pixmap(d, x.clone()), x.borrow().depth),
                    _ => {
                        let w = self.windows.get(&d).ok_or(Fail(BAD_DRAWABLE, d))?;
                        (Paint::Window(d), w.depth)
                    }
                };
                if depth != f.depth() {
                    return Err(Fail(BAD_MATCH, d));
                }
                let mut pic = Picture::new(paint, f);
                self.picture_values(&mut pic, r)?;
                self.room(pic.bytes())?;
                self.res.insert(p, Res::Picture(Box::new(pic)));
            }
            5 => {
                let p = r.u32()?;
                let mut pic = self.picture(p)?.clone();
                self.picture_values(&mut pic, r)?;
                self.room(pic.bytes())?;
                self.res.insert(p, Res::Picture(Box::new(pic)));
            }
            6 => {
                let p = r.u32()?;
                let mut pic = self.picture(p)?.clone();
                (pic.cx, pic.cy) = (r.i16()?, r.i16()?);
                pic.clip = Some(Rc::new(rects(r)?));
                self.room(pic.bytes())?;
                self.res.insert(p, Res::Picture(Box::new(pic)));
            }
            7 => {
                let p = r.u32()?;
                self.picture(p)?;
                self.free(p)
            }
            8 => {
                let op = operator(r)?;
                let (src, mask, dst) = (r.u32()?, r.u32()?, r.u32()?);
                let (sx, sy) = (r.i16()?, r.i16()?);
                let (mx, my) = (r.i16()?, r.i16()?);
                let (dx, dy, w, h) = r.rect()?;
                let (t, clip, fmt) = self.render_target(dst)?;
                let area = Rect::new(dx + t.ox, dy + t.oy, w, h);
                {
                    let src = self.source(self.picture(src)?, &t.pix)?;
                    let mask = if mask == 0 {
                        None
                    } else {
                        let p = self.picture(mask)?;
                        Some((
                            self.source(p, &t.pix)?,
                            p.components,
                            area.x1 - mx,
                            area.y1 - my,
                        ))
                    };
                    let at = (area.x1 - sx, area.y1 - sy);
                    compose(&t, &clip, fmt, op, &src, at, mask, area)
                }
                self.drew(&t, area)
            }
            10..=13 => self.shapes(minor, r)?,
            17 => {
                let g = r.u32()?;
                self.new_id(id, g)?;
                let fmt = Fmt::from(r.u32()?)?;
                self.res.insert(
                    g,
                    Res::Glyphs(Rc::new(GlyphSet {
                        fmt,
                        glyphs: Default::default(),
                        meter: self.meter.clone(),
                        size: Default::default(),
                    })),
                );
            }
            18 => {
                let g = r.u32()?;
                self.new_id(id, g)?;
                let old = self.glyph_set(r.u32()?)?;
                self.res.insert(g, Res::Glyphs(old));
            }
            19 => {
                let g = r.u32()?;
                self.glyph_set(g)?;
                self.free(g)
            }
            20 => self.add_glyphs(r)?,
            22 => {
                let g = self.glyph_set(r.u32()?)?;
                let mut all = g.glyphs.borrow_mut();
                while r.left() >= 4 {
                    let n = r.u32()?;
                    let old = all.remove(&n).ok_or(Fail(BAD_GLYPH, n))?;
                    g.gone(&old)
                }
            }
            23..=25 => self.text_glyphs(1 << (minor - 23), r)?,
            26 => {
                let op = operator(r)?;
                let dst = r.u32()?;
                let c = color(r)?;
                let (t, clip, fmt) = self.render_target(dst)?;
                let src = Source {
                    from: From::Solid(c),
                    repeat: 1,
                    matrix: None,
                    smooth: false,
                };
                let mut ext = Rect::default();
                while r.left() >= 8 {
                    let (x, y, w, h) = r.rect()?;
                    let area = Rect::new(x + t.ox, y + t.oy, w, h);
                    ext = ext.around(&area);
                    compose(&t, &clip, fmt, op, &src, (0, 0), None, area)
                }
                self.drew(&t, ext)
            }
            27 => {
                let c = r.u32()?;
                self.new_id(id, c)?;
                let p = r.u32()?;
                let (hx, hy) = (r.size()?, r.size()?);
                let look = {
                    let p = self.picture(p)?;
                    let Paint::Pixmap(_, pix) = &p.paint else {
                        return Err(Fail(BAD_MATCH, c));
                    };
                    let pix = pix.borrow();
                    if pix.w > 256 || pix.h > 256 || hx >= pix.w || hy >= pix.h {
                        return Err(Fail(BAD_MATCH, c));
                    }
                    let argb: Vec<u32> = pix.d.iter().map(|v| p.fmt.load(*v)).collect();
                    if argb.iter().all(|v| v >> 24 == 0) {
                        Look::Hidden
                    } else {
                        Look::Image {
                            w: pix.w,
                            h: pix.h,
                            hx,
                            hy,
                            argb: argb.into(),
                        }
                    }
                };
                let made = self.cursor_from(look, None)?;
                self.res.insert(c, Res::Cursor(Rc::new(made)));
            }
            28 => {
                let p = r.u32()?;
                let mut m = [0.; 9];
                for v in &mut m {
                    *v = r.i32()? as f64 / 65536.
                }
                let mut pic = self.picture(p)?.clone();
                let plain = m == [1., 0., 0., 0., 1., 0., 0., 0., 1.];
                pic.matrix = (!plain).then_some(m);
                self.res.insert(p, Res::Picture(Box::new(pic)));
            }
            29 => {
                r.u32()?;
                self.reply(id, 0, |w| {
                    let names = ["nearest", "bilinear", "fast", "good", "best"];
                    w.u32(5).u32(5).zero(16);
                    for alias in [0xffffu16, 0xffff, 0, 1, 1] {
                        w.u16(alias);
                    }
                    w.u16(0);
                    for n in names {
                        w.u8(n.len() as u8).bytes(n.as_bytes());
                    }
                })
            }
            30 => {
                let p = r.u32()?;
                let n = r.size()? as usize;
                r.skip(2)?;
                let name = r.bytes(n)?;
                let smooth = !matches!(name, b"nearest" | b"fast");
                let mut pic = self.picture(p)?.clone();
                pic.smooth = smooth;
                self.res.insert(p, Res::Picture(Box::new(pic)));
            }
            31 => {
                let c = r.u32()?;
                self.new_id(id, c)?;
                // Moving pointers show their first picture.
                let first = self.cursor(r.u32()?)?;
                self.res.insert(c, Res::Cursor(first));
            }
            32 => self.add_traps(r)?,
            33..=36 => {
                let p = r.u32()?;
                self.new_id(id, p)?;
                let fixed = |r: &mut R| r.i32().map(|v| v as f64 / 65536.);
                let paint = match minor {
                    33 => {
                        let c = color(r)?;
                        Paint::Solid(c)
                    }
                    34 => {
                        let a = (fixed(r)?, fixed(r)?);
                        let b = (fixed(r)?, fixed(r)?);
                        Paint::Linear(a, b, stops(r)?)
                    }
                    35 => {
                        let a = (fixed(r)?, fixed(r)?);
                        let b = (fixed(r)?, fixed(r)?);
                        let (r1, r2) = (fixed(r)?, fixed(r)?);
                        Paint::Radial(a, r1, b, r2, stops(r)?)
                    }
                    _ => {
                        let a = (fixed(r)?, fixed(r)?);
                        let angle = fixed(r)?;
                        Paint::Conical(a, angle, stops(r)?)
                    }
                };
                let pic = Picture::new(paint, Fmt::Argb);
                self.room(pic.bytes())?;
                self.res.insert(p, Res::Picture(Box::new(pic)));
            }
            _ => return Err(Fail(BAD_REQUEST, 0)),
        }
        Ok(())
    }
    fn picture_values(&self, p: &mut Picture, r: &mut R) -> Done {
        let values = r.u32()?;
        for bit in 0..13 {
            if values & (1 << bit) == 0 {
                continue;
            }
            let v = r.u32()?;
            match bit {
                0 if v > 3 => return Err(Fail(BAD_VALUE, v)),
                0 => p.repeat = v as u8,
                4 => p.cx = v as i16 as i32,
                5 => p.cy = v as i16 as i32,
                6 => {
                    p.clip = if v == 0 {
                        None
                    } else {
                        let x = self.pixmap(v)?;
                        let x = x.borrow();
                        if x.depth != 1 {
                            return Err(Fail(BAD_MATCH, v));
                        }
                        Some(Rc::new(bitmap_region(&x)))
                    }
                }
                8 => p.inferiors = v == 1,
                12 => p.components = v != 0,
                _ => {}
            }
        }
        Ok(())
    }
    /// Clip of a picture from a region, for XFIXES.
    pub fn picture_clip(&mut self, id: u32, clip: Option<Rc<Region>>, x: i32, y: i32) -> Done {
        let mut p = self.picture(id)?.clone();
        p.clip = clip;
        (p.cx, p.cy) = (x, y);
        self.room(p.bytes())?;
        self.res.insert(id, Res::Picture(Box::new(p)));
        Ok(())
    }
    pub fn picture_region(&self, id: u32) -> Done<Region> {
        let p = self.picture(id)?;
        Ok(match &p.clip {
            Some(c) => c.shifted(p.cx, p.cy),
            None => Region::default(),
        })
    }

    fn add_glyphs(&mut self, r: &mut R) -> Done {
        let set = self.glyph_set(r.u32()?)?;
        let n = r.u32()? as usize;
        if n > r.left() / 16 {
            return Err(Fail(BAD_LENGTH, 0));
        }
        let mut ids = Vec::with_capacity(n);
        for _ in 0..n {
            ids.push(r.u32()?)
        }
        let mut info = Vec::with_capacity(n);
        for _ in 0..n {
            let (w, h) = (r.size()?, r.size()?);
            info.push((w, h, r.i16()?, r.i16()?, r.i16()?, r.i16()?))
        }
        for (id, (w, h, x, y, dx, dy)) in ids.into_iter().zip(info) {
            let bits = super::paint::bits_of(set.fmt.depth()) as usize;
            let line = (w as usize * bits).div_ceil(32) * 4;
            let b = r.bytes(line * h as usize)?;
            let mut m = Mask {
                w,
                h,
                x,
                y,
                dx,
                dy,
                alpha: vec![],
                color: vec![],
            };
            for row in b.chunks_exact(line.max(1)) {
                match set.fmt {
                    Fmt::A8 => m.alpha.extend(&row[..w as usize]),
                    Fmt::A4 => m
                        .alpha
                        .extend(row[..w as usize].iter().map(|v| (v & 15) * 17)),
                    Fmt::A1 => m
                        .alpha
                        .extend((0..w as usize).map(|i| (row[i / 8] >> (i % 8) & 1) * 255)),
                    f => m
                        .color
                        .extend(row.chunks_exact(bits / 8).take(w as usize).map(|c| {
                            let v = match c {
                                [a, b, c, d] => u32::from_le_bytes([*a, *b, *c, *d]),
                                [a, b, ..] => u16::from_le_bytes([*a, *b]) as u32,
                                _ => 0,
                            };
                            f.load(v)
                        })),
                }
            }
            let size = m.bytes();
            if self.meter.get() + size > MOST_PIXELS {
                return Err(Fail(BAD_ALLOC, 0));
            }
            self.meter.set(self.meter.get() + size);
            set.size.set(set.size.get() + size);
            let old = set.glyphs.borrow_mut().insert(id, Rc::new(m));
            if let Some(old) = old {
                set.gone(&old)
            }
        }
        Ok(())
    }
    fn text_glyphs(&mut self, size: usize, r: &mut R) -> Done {
        let op = operator(r)?;
        let (src, dst, _format) = (r.u32()?, r.u32()?, r.u32()?);
        let mut set = self.glyph_set(r.u32()?)?;
        let (sx, sy) = (r.i16()?, r.i16()?);
        let (t, clip, fmt) = self.render_target(dst)?;
        let mut ext = Rect::default();
        {
            let src = self.source(self.picture(src)?, &t.pix)?;
            let (mut x, mut y) = (0, 0);
            let mut origin = None;
            while r.left() >= 8 {
                let n = r.u8()?;
                r.skip(3)?;
                let (dx, dy) = (r.i16()?, r.i16()?);
                if n == 255 {
                    set = self.glyph_set(r.u32()?)?;
                    continue;
                }
                x += dx;
                y += dy;
                let (ox, oy) = *origin.get_or_insert((x, y));
                let mut ids = R::new(r.padded(n as usize * size)?, r.big);
                for _ in 0..n {
                    let id = match size {
                        1 => ids.u8()? as u32,
                        2 => ids.u16()? as u32,
                        _ => ids.u32()?,
                    };
                    let g = set.glyphs.borrow().get(&id).cloned();
                    let g = g.ok_or(Fail(BAD_GLYPH, id))?;
                    if g.w > 0 && g.h > 0 {
                        let area = Rect::new(x - g.x + t.ox, y - g.y + t.oy, g.w, g.h);
                        ext = ext.around(&area);
                        let at = (ox + t.ox - sx, oy + t.oy - sy);
                        glyph(&t, &clip, fmt, op, &src, at, &g, area)
                    }
                    x += g.dx;
                    y += g.dy
                }
            }
        }
        self.drew(&t, ext);
        Ok(())
    }

    /// Trapezoids and triangles: requests 10 to 13.
    fn shapes(&mut self, minor: u8, r: &mut R) -> Done {
        let op = operator(r)?;
        let (src, dst, format) = (r.u32()?, r.u32()?, r.u32()?);
        let (sx, sy) = (r.i16()?, r.i16()?);
        let sharp = format == Fmt::A1 as u32;
        let mut list: Vec<Vec<P>> = vec![];
        let mut start = None;
        let fixed = |r: &mut R| r.i32().map(|v| v as f64 / 65536.);
        let point = |r: &mut R| -> Done<P> { Ok((fixed(r)?, fixed(r)?)) };
        if minor == 10 {
            while r.left() >= 40 {
                let (top, bottom) = (fixed(r)?, fixed(r)?);
                let line = [point(r)?, point(r)?, point(r)?, point(r)?];
                start.get_or_insert(line[0]);
                if top >= bottom || line[0].1 == line[1].1 || line[2].1 == line[3].1 {
                    continue;
                }
                let x = |i: usize, y: f64| {
                    let (a, b) = (line[i], line[i + 1]);
                    a.0 + (b.0 - a.0) * (y - a.1) / (b.1 - a.1)
                };
                list.push(vec![
                    (x(0, top), top),
                    (x(2, top), top),
                    (x(2, bottom), bottom),
                    (x(0, bottom), bottom),
                ])
            }
        } else {
            let mut p = vec![];
            while r.left() >= 8 {
                p.push(point(r)?)
            }
            start = p.first().copied();
            match minor {
                11 => list.extend(p.chunks_exact(3).map(<[P]>::to_vec)),
                12 => list.extend(p.windows(3).map(<[P]>::to_vec)),
                _ => list.extend(p.windows(2).skip(1).map(|w| vec![p[0], w[0], w[1]])),
            }
        }
        let Some(start) = start else { return Ok(()) };
        let (t, clip, fmt) = self.render_target(dst)?;
        let groups: Vec<&[Vec<P>]> = if format == 0 {
            list.chunks(1).collect()
        } else {
            vec![&list[..]]
        };
        let mut ext = Rect::default();
        for g in groups {
            let mut area = Rect::default();
            for p in g.iter().flatten() {
                let (x, y) = (p.0.clamp(-1e6, 1e6), p.1.clamp(-1e6, 1e6));
                area = area.around(&Rect::new(x.floor() as i32, y.floor() as i32, 2, 2))
            }
            let area = area.shift(t.ox, t.oy).and(&clip.bounds());
            if area.empty() || draw::stopping() {
                continue;
            }
            let mut mask = Pix::new(area.w(), area.h(), 8, &Default::default(), usize::MAX)
                .ok_or(Fail(BAD_ALLOC, 0))?;
            for p in g {
                if draw::stopping() {
                    break;
                }
                cover(&mut mask, (area.x1 - t.ox, area.y1 - t.oy), p)
            }
            finish(&mut mask, sharp);
            let src = self.source(self.picture(src)?, &t.pix)?;
            let at = (
                start.0.floor() as i32 + t.ox - sx,
                start.1.floor() as i32 + t.oy - sy,
            );
            let m = Source {
                from: From::Pixels {
                    area: mask.area(),
                    pix: Hold::Own(mask),
                    fmt: Fmt::A8,
                },
                repeat: 0,
                matrix: None,
                smooth: false,
            };
            compose(
                &t,
                &clip,
                fmt,
                op,
                &src,
                at,
                Some((m, false, area.x1, area.y1)),
                area,
            );
            ext = ext.around(&area)
        }
        self.drew(&t, ext);
        Ok(())
    }
    /// AddTraps: add the coverage of simple trapezoids to a mask picture.
    fn add_traps(&mut self, r: &mut R) -> Done {
        let dst = r.u32()?;
        let (x, y) = (r.i16()?, r.i16()?);
        let (t, clip, fmt) = self.render_target(dst)?;
        let area = clip.bounds();
        if area.empty() {
            return Ok(());
        }
        let mut mask = Pix::new(area.w(), area.h(), 8, &Default::default(), usize::MAX)
            .ok_or(Fail(BAD_ALLOC, 0))?;
        while r.left() >= 24 && !draw::stopping() {
            let mut v = [0.; 6];
            for v in &mut v {
                *v = r.i32()? as f64 / 65536.
            }
            let p = [(v[0], v[2]), (v[1], v[2]), (v[4], v[5]), (v[3], v[5])]
                .map(|p| (p.0 + x as f64, p.1 + y as f64));
            cover(&mut mask, (area.x1 - t.ox, area.y1 - t.oy), &p)
        }
        finish(&mut mask, fmt == Fmt::A1);
        let src = Source {
            from: From::Pixels {
                area: mask.area(),
                pix: Hold::Own(mask),
                fmt: Fmt::A8,
            },
            repeat: 0,
            matrix: None,
            smooth: false,
        };
        compose(&t, &clip, fmt, 12, &src, (area.x1, area.y1), None, area);
        self.drew(&t, area);
        Ok(())
    }
}
fn operator(r: &mut R) -> Done<u8> {
    let op = r.u8()?;
    r.skip(3)?;
    match op {
        0..=13 | 0x30..=0x3e => Ok(op),
        // The disjoint and conjoint forms differ only at edges that share a pixel.
        0x10..=0x1b | 0x20..=0x2b => Ok(op & 15),
        _ => Err(Fail(BAD_OP, op as u32)),
    }
}

/// Combine a source and a mask with the target. `at` and the mask position are where their
/// origins are on the canvas.
#[allow(clippy::too_many_arguments)]
fn compose(
    t: &Target,
    clip: &Region,
    fmt: Fmt,
    op: u8,
    src: &Source,
    at: (i32, i32),
    mask: Option<(Source, bool, i32, i32)>,
    area: Rect,
) {
    if op == 2 {
        return;
    }
    let mut pix = t.pix.borrow_mut();
    let bounds = pix.area();
    let area = area.and(&clip.bounds()).and(&bounds);
    if area.empty() {
        return;
    }
    let mut s = vec![0; area.w() as usize];
    let mut m = vec![0; if mask.is_some() { s.len() } else { 0 }];
    clip.each(&area, |p| {
        let p = p.and(&bounds);
        if p.empty() || draw::stopping() {
            return;
        }
        let n = p.w() as usize;
        let (s, m) = (&mut s[..n], &mut m[..]);
        for y in p.y1..p.y2 {
            src.row(p.x1 - at.0, y - at.1, s);
            let row = pix.row_mut(p.x1, p.x2, y);
            let Some((mask, components, mx, my)) = &mask else {
                match op {
                    0 => row.fill(fmt.store(0)),
                    1 => row
                        .iter_mut()
                        .zip(&*s)
                        .for_each(|(d, s)| *d = fmt.store(*s)),
                    3 => {
                        for (d, s) in row.iter_mut().zip(&*s) {
                            match s >> 24 {
                                255 => *d = fmt.store(*s),
                                0 if *s == 0 => {}
                                a => *d = fmt.store(add(*s, scale(fmt.load(*d), 255 - a))),
                            }
                        }
                    }
                    _ => {
                        for (d, s) in row.iter_mut().zip(&*s) {
                            *d = fmt.store(combine(op, *s, !0, false, fmt.load(*d)))
                        }
                    }
                }
                continue;
            };
            let m = &mut m[..n];
            mask.row(p.x1 - mx, y - my, m);
            for ((d, s), m) in row.iter_mut().zip(&*s).zip(&*m) {
                if op == 3 && !components {
                    if m >> 24 == 0 {
                        continue;
                    }
                    let v = scale(*s, m >> 24);
                    *d = fmt.store(add(v, scale(fmt.load(*d), 255 - (v >> 24))))
                } else {
                    *d = fmt.store(combine(op, *s, *m, *components, fmt.load(*d)))
                }
            }
        }
    })
}
#[allow(clippy::too_many_arguments)]
fn glyph(
    t: &Target,
    clip: &Region,
    fmt: Fmt,
    op: u8,
    src: &Source,
    at: (i32, i32),
    g: &Mask,
    area: Rect,
) {
    let mut pix = t.pix.borrow_mut();
    let bounds = pix.area();
    let mut s = vec![0; g.w as usize];
    clip.each(&area, |p| {
        let p = p.and(&bounds);
        if p.empty() {
            return;
        }
        let s = &mut s[..p.w() as usize];
        for y in p.y1..p.y2 {
            src.row(p.x1 - at.0, y - at.1, s);
            let from = ((y - area.y1) * g.w + p.x1 - area.x1) as usize;
            let row = pix.row_mut(p.x1, p.x2, y);
            if g.color.is_empty() {
                let m = &g.alpha[from..from + row.len()];
                for ((d, s), m) in row.iter_mut().zip(&*s).zip(m) {
                    if *m == 0 && matches!(op, 3 | 12) {
                        continue;
                    }
                    *d = fmt.store(if op == 3 {
                        let v = scale(*s, *m as u32);
                        add(v, scale(fmt.load(*d), 255 - (v >> 24)))
                    } else {
                        combine(op, *s, (*m as u32) << 24, false, fmt.load(*d))
                    })
                }
            } else {
                let m = &g.color[from..from + row.len()];
                for ((d, s), m) in row.iter_mut().zip(&*s).zip(m) {
                    *d = fmt.store(combine(op, *s, *m, true, fmt.load(*d)))
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn x11_render_operators_follow_porter_duff() {
        let (red, half, blue) = (0xffff0000, 0x80800000, 0xff0000ff);
        let near = |a: u32, b: u32| {
            [0, 8, 16, 24]
                .iter()
                .all(|s| ((a >> s & 255) as i32 - (b >> s & 255) as i32).abs() <= 1)
        };
        for (op, s, d, want) in [
            (0, red, blue, 0),
            (1, half, blue, half),
            (3, half, blue, 0xff80007f),
            (3, red, blue, red),
            (4, red, blue, blue),
            (5, red, half, 0x80800000),
            (8, half, blue, 0x7f00007f),
            (12, half, half, 0xffff0000),
            (0x30, red, blue, 0xff000000),
            (0x31, red, blue, 0xffff00ff),
        ] {
            let got = combine(op, s, !0, false, d);
            assert!(near(got, want), "{op}: {got:08x} {want:08x}");
            if op == 3 {
                let fast = add(s, scale(d, 255 - (s >> 24)));
                assert!(near(fast, want), "{fast:08x}");
            }
        }
        // A mask per color part.
        assert!(near(combine(3, red, 0xffff0000, true, blue), 0xffff00ff));
    }
    #[test]
    fn x11_render_forgets_the_memory_of_removed_glyphs() {
        let meter = draw::Meter::default();
        let set = GlyphSet {
            fmt: Fmt::A8,
            glyphs: Default::default(),
            meter: meter.clone(),
            size: Default::default(),
        };
        let config = Config {
            cookie: vec![],
            peer: std::net::Ipv4Addr::LOCALHOST.into(),
            rooted: false,
            size: (100, 100),
            dpi: 96,
            monitors: vec![],
            primary: false,
        };
        let host = super::super::tests::Fake(Default::default());
        let frame = SharedFrame::default();
        let mut s = Server::new(config, Box::new(host), Default::default(), frame);
        s.meter = meter.clone();
        let g = 5;
        s.res.insert(g, Res::Glyphs(Rc::new(set)));
        let mut ask = |minor: u8, body: &[u32]| {
            let b: Vec<u8> = body.iter().flat_map(|v| v.to_le_bytes()).collect();
            s.render(1, minor, &mut R::new(&b, false)).unwrap();
            meter.get()
        };
        let glyph = [g, 1, 7, 4 | (1 << 16), 0, 0, 0x0102_0304];
        assert_eq!(ask(20, &glyph), 104);
        assert_eq!(ask(20, &glyph), 104, "replaced");
        assert_eq!(ask(22, &[g, 7]), 0);
    }
    #[test]
    fn x11_render_coverage_adds_up() {
        let mut m = Pix::new(8, 4, 8, &Default::default(), usize::MAX).unwrap();
        let p = [(1.5, 1.), (4.25, 1.), (4.25, 3.), (1.5, 3.)];
        cover(&mut m, (0, 0), &p);
        // The other half of the same pixels.
        cover(
            &mut m,
            (0, 0),
            &[(4.25, 1.), (6., 1.), (6., 3.), (4.25, 3.)],
        );
        finish(&mut m, false);
        assert_eq!(m.row(0, 8, 1), [0, 128, 255, 255, 255, 255, 0, 0]);
        assert_eq!(m.row(0, 8, 0), [0; 8]);
    }
}
