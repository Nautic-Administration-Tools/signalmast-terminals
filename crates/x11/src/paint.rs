//! Drawing requests of the core protocol and the contexts they use.
use super::{
    draw::{self, Cap, Fill, Ink, Join, Pix, P},
    font::XFont,
    model::*,
    region::{Rect, Region},
    server::*,
    tree::Target,
    wire::*,
};
use std::rc::Rc;

/// The clip of a context together with the visible part of the target.
fn clip(t: &Target, gc: &Gc) -> Rc<Region> {
    match &gc.clip {
        None => t.clip.clone(),
        Some(c) => Rc::new(t.clip.and(&c.shifted(t.ox + gc.cx, t.oy + gc.cy))),
    }
}
fn ink<T>(t: &Target, gc: &Gc, f: impl FnOnce(&mut Pix, &Ink) -> T) -> T {
    let source = match gc.fill {
        1 => gc.tile.as_ref(),
        2 | 3 => gc.stipple.as_ref(),
        _ => None,
    };
    let (copy, held);
    let pic = match source {
        Some(s) if Rc::ptr_eq(s, &t.pix) => {
            copy = s.borrow().copy();
            Some(&copy)
        }
        Some(s) => {
            held = s.borrow();
            Some(&*held)
        }
        None => None,
    };
    let (x, y) = (t.ox + gc.tx, t.oy + gc.ty);
    let fill = match (gc.fill, pic) {
        (1, Some(p)) => Fill::Tile(p, x, y),
        (2, Some(p)) => Fill::Stipple(p, x, y, gc.fg),
        (3, Some(p)) => Fill::Opaque(p, x, y, gc.fg, gc.bg),
        _ => Fill::Solid(gc.fg),
    };
    let ink = Ink {
        func: gc.func,
        planes: gc.planes,
        fill,
    };
    f(&mut t.pix.borrow_mut(), &ink)
}
fn cap(gc: &Gc) -> Cap {
    [Cap::NotLast, Cap::Butt, Cap::Round, Cap::Projecting][gc.cap.min(3) as usize]
}
fn join(gc: &Gc) -> Join {
    [Join::Miter, Join::Round, Join::Bevel][gc.join.min(2) as usize]
}
/// Draw one line in the style of the context and return its extent.
fn stroke(t: &Target, clip: &Region, gc: &Gc, points: &[P], closed: bool) -> Rect {
    if gc.line == 0 || gc.dashes.is_empty() {
        ink(t, gc, |pix, ink| solid(pix, clip, gc, ink, points, closed));
    } else {
        let parts = draw::dashes(points, &gc.dashes, gc.dash_offset as i32);
        let mut other = gc.clone();
        other.fg = gc.bg;
        for (even, p) in parts {
            let gc = match (even, gc.line) {
                (true, _) => gc,
                (_, 2) => &other,
                _ => continue,
            };
            ink(t, gc, |pix, ink| solid(pix, clip, gc, ink, &p, false))
        }
    }
    let w = gc.width as f64
        * if gc.join == 0 && points.len() > 2 {
            6.
        } else {
            1.
        }
        + 2.;
    points.iter().fold(Rect::default(), |a, p| {
        a.around(&Rect {
            x1: (p.0 - w) as i32,
            y1: (p.1 - w) as i32,
            x2: (p.0 + w) as i32 + 1,
            y2: (p.1 + w) as i32 + 1,
        })
    })
}
fn solid(pix: &mut Pix, clip: &Region, gc: &Gc, ink: &Ink, points: &[P], closed: bool) {
    let area = clip.bounds();
    if gc.width <= 1 {
        let at = |p: &P| (p.0.round() as i32, p.1.round() as i32);
        let n = points.len();
        if n == 1 {
            let (x, y) = at(&points[0]);
            return draw::paint(pix, clip, Rect::new(x, y, 1, 1), ink);
        }
        for i in 1..n {
            if draw::stopping() {
                return;
            }
            let last = i == n - 1 && !closed && cap(gc) != Cap::NotLast;
            draw::thin(at(&points[i - 1]), at(&points[i]), last, area, |r| {
                draw::paint(pix, clip, r, ink)
            })
        }
        return;
    }
    let mut polys = vec![];
    draw::wide(
        points,
        gc.width as f64,
        cap(gc),
        join(gc),
        closed,
        &mut polys,
    );
    draw::polygon(&polys, false, area, |r| draw::paint(pix, clip, r, ink))
}

/// Rows of an image with 32-bit padding.
fn stride(w: i32, bits: i32) -> usize {
    ((w as usize * bits as usize).div_ceil(32)) * 4
}
pub fn bits_of(depth: u8) -> i32 {
    match depth {
        1 => 1,
        4 | 8 => 8,
        16 => 16,
        _ => 32,
    }
}
fn unpack(b: &[u8], w: i32, h: i32, depth: u8, meter: &draw::Meter) -> Done<Pix> {
    let bits = bits_of(depth);
    let line = stride(w, bits);
    if b.len() < line * h as usize {
        return Err(Fail(BAD_LENGTH, 0));
    }
    let mut p = Pix::new(w, h, depth, meter, usize::MAX).ok_or(Fail(BAD_ALLOC, 0))?;
    let mask = draw::depth_mask(depth);
    for y in 0..h {
        let s = &b[y as usize * line..][..line];
        let d = p.row_mut(0, w, y);
        match bits {
            1 => {
                for (x, d) in d.iter_mut().enumerate() {
                    *d = (s[x / 8] >> (x % 8) & 1) as u32
                }
            }
            8 => d.iter_mut().zip(s).for_each(|(d, s)| *d = *s as u32 & mask),
            16 => d
                .iter_mut()
                .zip(s.chunks_exact(2))
                .for_each(|(d, s)| *d = u16::from_le_bytes([s[0], s[1]]) as u32),
            _ => d
                .iter_mut()
                .zip(s.chunks_exact(4))
                .for_each(|(d, s)| *d = u32::from_le_bytes([s[0], s[1], s[2], s[3]])),
        }
    }
    Ok(p)
}

impl Server {
    pub fn gc_request(&mut self, id: u32, op: u8, data: u8, r: &mut R) -> Done {
        match op {
            55 => {
                let g = r.u32()?;
                self.new_id(id, g)?;
                let d = r.u32()?;
                let depth = match self.res.get(&d) {
                    Some(Res::Pixmap(p)) => p.borrow().depth,
                    _ => self.windows.get(&d).ok_or(Fail(BAD_DRAWABLE, d))?.depth,
                };
                let mut gc = Gc {
                    depth,
                    ..Default::default()
                };
                let values = r.u32()?;
                self.gc_values(&mut gc, values, r)?;
                self.room(gc.bytes())?;
                self.res.insert(g, Res::Gc(Rc::new(gc)));
            }
            56 => {
                let g = r.u32()?;
                let mut gc = (*self.gc(g)?).clone();
                let values = r.u32()?;
                self.gc_values(&mut gc, values, r)?;
                self.room(gc.bytes())?;
                self.res.insert(g, Res::Gc(Rc::new(gc)));
            }
            57 => {
                let (a, b, values) = (r.u32()?, r.u32()?, r.u32()?);
                let from = self.gc(a)?;
                let mut to = (*self.gc(b)?).clone();
                if from.depth != to.depth {
                    return Err(Fail(BAD_MATCH, b));
                }
                macro_rules! copy {
                    ($($bit:literal $field:ident),*) => {
                        $(if values & (1 << $bit) != 0 { to.$field = from.$field.clone() })*
                    };
                }
                copy!(0 func, 1 planes, 2 fg, 3 bg, 4 width, 5 line, 6 cap, 7 join, 8 fill,
                    9 even_odd, 10 tile, 11 stipple, 12 tx, 13 ty, 14 font, 14 font_id,
                    15 inferiors, 16 exposures, 17 cx, 18 cy, 19 clip, 20 dash_offset,
                    21 dashes, 22 pie);
                self.res.insert(b, Res::Gc(Rc::new(to)));
            }
            58 => {
                let g = r.u32()?;
                let mut gc = (*self.gc(g)?).clone();
                gc.dash_offset = r.u16()?;
                let n = r.size()? as usize;
                let list = r.bytes(n)?;
                if n == 0 || list.contains(&0) {
                    return Err(Fail(BAD_VALUE, 0));
                }
                gc.dashes = list.into();
                self.res.insert(g, Res::Gc(Rc::new(gc)));
            }
            59 => {
                let g = r.u32()?;
                let mut gc = (*self.gc(g)?).clone();
                (gc.cx, gc.cy) = (r.i16()?, r.i16()?);
                let _ = data;
                gc.clip = Some(Rc::new(rects(r)?));
                self.room(gc.bytes())?;
                self.res.insert(g, Res::Gc(Rc::new(gc)));
            }
            _ => {
                let g = r.u32()?;
                self.gc(g)?;
                self.free(g)
            }
        }
        Ok(())
    }
    fn gc_values(&self, gc: &mut Gc, values: u32, r: &mut R) -> Done {
        for bit in 0..23 {
            if values & (1 << bit) == 0 {
                continue;
            }
            let v = r.u32()?;
            let most = |n: u32| {
                if v > n {
                    Err(Fail(BAD_VALUE, v))
                } else {
                    Ok(v as u8)
                }
            };
            match bit {
                0 => gc.func = most(15)?,
                1 => gc.planes = v,
                2 => gc.fg = v,
                3 => gc.bg = v,
                4 => gc.width = v as u16,
                5 => gc.line = most(2)?,
                6 => gc.cap = most(3)?,
                7 => gc.join = most(2)?,
                8 => gc.fill = most(3)?,
                9 => gc.even_odd = most(1)? == 0,
                10 => {
                    let p = self.pixmap(v)?;
                    if p.borrow().depth != gc.depth {
                        return Err(Fail(BAD_MATCH, v));
                    }
                    gc.tile = Some(p)
                }
                11 => {
                    let p = self.pixmap(v)?;
                    if p.borrow().depth != 1 {
                        return Err(Fail(BAD_MATCH, v));
                    }
                    gc.stipple = Some(p)
                }
                12 => gc.tx = v as i16 as i32,
                13 => gc.ty = v as i16 as i32,
                14 => match self.res.get(&v) {
                    Some(Res::Font(f)) => {
                        gc.font = Some(f.clone());
                        gc.font_id = v
                    }
                    _ => return Err(Fail(BAD_FONT, v)),
                },
                15 => gc.inferiors = most(1)? == 1,
                16 => gc.exposures = v != 0,
                17 => gc.cx = v as i16 as i32,
                18 => gc.cy = v as i16 as i32,
                19 => {
                    gc.clip = if v == 0 {
                        None
                    } else {
                        let p = self.pixmap(v)?;
                        let p = p.borrow();
                        if p.depth != 1 {
                            return Err(Fail(BAD_MATCH, v));
                        }
                        Some(Rc::new(bitmap_region(&p)))
                    }
                }
                20 => gc.dash_offset = v as u16,
                21 if v as u8 == 0 => return Err(Fail(BAD_VALUE, v)),
                21 => gc.dashes = vec![v as u8, v as u8],
                _ => gc.pie = most(1)? == 1,
            }
        }
        Ok(())
    }
    fn begin(&self, r: &mut R) -> Done<(Target, Rc<Gc>, Rc<Region>)> {
        let (d, g) = (r.u32()?, r.u32()?);
        let gc = self.gc(g)?;
        let t = self.target(d, gc.inferiors)?;
        if gc.depth != t.depth {
            return Err(Fail(BAD_MATCH, g));
        }
        let clip = clip(&t, &gc);
        Ok((t, gc, clip))
    }

    pub fn draw_request(&mut self, id: u32, op: u8, data: u8, r: &mut R) -> Done {
        match op {
            61 => {
                let w = r.u32()?;
                let (x, y, ww, wh) = r.rect()?;
                let win = self.window(w)?;
                if win.input_only {
                    return Err(Fail(BAD_MATCH, w));
                }
                let ww = if ww == 0 { win.w - x } else { ww };
                let wh = if wh == 0 { win.h - y } else { wh };
                let area = Rect::new(x + win.ax, y + win.ay, ww, wh);
                let part = win.clip.and_rect(&area);
                let t = self.target(w, false)?;
                self.paint_background(w, &part);
                self.drew(&t, area);
                if data != 0 && !part.empty() {
                    let (ax, ay) = (self.windows[&w].ax, self.windows[&w].ay);
                    let list = part.shifted(-ax, -ay);
                    let n = list.rects().len();
                    for (i, p) in list.rects().iter().enumerate() {
                        let f = [
                            F::L(w),
                            fx(p.x1),
                            fx(p.y1),
                            fx(p.w()),
                            fx(p.h()),
                            F::S((n - 1 - i).min(65535) as u16),
                        ];
                        self.tell(w, mask::EXPOSURE, &Ev::new(12, 0, &f))
                    }
                }
                return Ok(());
            }
            62 | 63 => return self.copy_area(id, op, r),
            73 => return self.get_image(id, data, r),
            _ => {}
        }
        if op == 72 {
            return self.put_image(data, r);
        }
        let (t, gc, clip) = self.begin(r)?;
        let (ox, oy) = (t.ox, t.oy);
        let mut ext = Rect::default();
        let mut count = r.left();
        match op {
            64 | 65 | 69 => {
                let mut relative = data == 1;
                if op == 69 {
                    r.skip(1)?;
                    relative = r.u8()? == 1;
                    r.skip(2)?;
                    count = r.left()
                }
                let mut p: Vec<(i32, i32)> = Vec::with_capacity(count / 4);
                while r.left() >= 4 {
                    let (mut x, mut y) = (r.i16()?, r.i16()?);
                    match p.last() {
                        Some(q) if relative => {
                            x = x.wrapping_add(q.0);
                            y = y.wrapping_add(q.1)
                        }
                        _ => {
                            x += ox;
                            y += oy
                        }
                    }
                    p.push((x, y))
                }
                if op == 64 {
                    ink(&t, &gc, |pix, ink| {
                        for (x, y) in &p {
                            let q = Rect::new(*x, *y, 1, 1);
                            ext = ext.around(&q);
                            draw::paint(pix, &clip, q, ink)
                        }
                    })
                } else {
                    let p: Vec<P> = p.iter().map(|p| (p.0 as f64, p.1 as f64)).collect();
                    if op == 65 {
                        if !p.is_empty() {
                            let closed = p.len() > 2 && p.first() == p.last();
                            ext = stroke(&t, &clip, &gc, &p, closed)
                        }
                    } else {
                        for q in &p {
                            ext = ext.around(&Rect::new(q.0 as i32, q.1 as i32, 1, 1))
                        }
                        ink(&t, &gc, |pix, ink| {
                            draw::polygon(&[p], gc.even_odd, clip.bounds(), |r| {
                                draw::paint(pix, &clip, r, ink)
                            })
                        })
                    }
                }
            }
            66 => {
                while r.left() >= 8 && !draw::stopping() {
                    let mut p = [(0., 0.); 2];
                    for p in &mut p {
                        *p = ((r.i16()? + ox) as f64, (r.i16()? + oy) as f64)
                    }
                    ext = ext.around(&stroke(&t, &clip, &gc, &p, false))
                }
            }
            67 => {
                while r.left() >= 8 && !draw::stopping() {
                    let (x, y, w, h) = r.rect()?;
                    let (x1, y1) = ((x + ox) as f64, (y + oy) as f64);
                    let (x2, y2) = (x1 + w as f64, y1 + h as f64);
                    let p = [(x1, y1), (x2, y1), (x2, y2), (x1, y2), (x1, y1)];
                    ext = ext.around(&stroke(&t, &clip, &gc, &p, w > 0 && h > 0))
                }
            }
            68 | 71 => {
                while r.left() >= 12 && !draw::stopping() {
                    let (x, y, w, h) = r.rect()?;
                    let (a1, a2) = (r.i16()?, r.i16()?);
                    let (x, y) = (x + ox, y + oy);
                    let mut p = draw::arc_points(x, y, w, h, a1, a2);
                    if op == 68 {
                        let full = a2.abs() >= 23040;
                        if full {
                            p.push(p[0])
                        }
                        if gc.width <= 1 && gc.line == 0 {
                            // Points close together would paint pixels twice.
                            thin_arc(&t, &clip, &gc, &p);
                            ext = ext.around(&Rect::new(x - 1, y - 1, w + 3, h + 3))
                        } else {
                            let mut gc = (*gc).clone();
                            gc.join = 1;
                            ext = ext.around(&stroke(&t, &clip, &gc, &p, full))
                        }
                        continue;
                    }
                    if w == 0 || h == 0 {
                        continue;
                    }
                    if gc.pie && a2.abs() < 23040 {
                        p.push((x as f64 + w as f64 / 2., y as f64 + h as f64 / 2.))
                    }
                    // Pixel centers are half a pixel inside the box.
                    for p in &mut p {
                        p.0 -= 0.5;
                        p.1 -= 0.5
                    }
                    ext = ext.around(&Rect::new(x - 1, y - 1, w + 2, h + 2));
                    ink(&t, &gc, |pix, ink| {
                        draw::polygon(&[p], true, clip.bounds(), |r| {
                            draw::paint(pix, &clip, r, ink)
                        })
                    })
                }
            }
            70 => ink(&t, &gc, |pix, ink| -> Done {
                while r.left() >= 8 {
                    let (x, y, w, h) = r.rect()?;
                    let q = Rect::new(x + ox, y + oy, w, h);
                    ext = ext.around(&q);
                    draw::paint(pix, &clip, q, ink)
                }
                Ok(())
            })?,
            74..=77 => return self.text(&t, &gc, &clip, op, data, r),
            _ => return Err(Fail(BAD_REQUEST, 0)),
        }
        self.drew(&t, ext);
        Ok(())
    }

    fn text(&mut self, t: &Target, gc: &Gc, clip: &Region, op: u8, n: u8, r: &mut R) -> Done {
        let (mut x, y) = (r.i16()? + t.ox, r.i16()? + t.oy);
        let mut font = gc.font.clone();
        let wide = op % 2 == 1;
        let chars = |b: &[u8]| -> Vec<u16> {
            if wide {
                b.chunks_exact(2)
                    .map(|c| u16::from_be_bytes([c[0], c[1]]))
                    .collect()
            } else {
                b.iter().map(|c| *c as u16).collect()
            }
        };
        // Programs may draw without a font: they get the default one.
        let usual = || super::font::open(b"fixed").map(Rc::new);
        let size = if wide { 2 } else { 1 };
        let mut ext = Rect::default();
        if op >= 76 {
            let c = chars(r.bytes(n as usize * size)?);
            let Some(f) = font.or_else(usual) else {
                return Ok(());
            };
            let w = f.width(c.iter().copied());
            let area = Rect::new(x, y - f.ascent, w, f.ascent + f.descent);
            let plain = |color| Ink {
                func: 3,
                planes: gc.planes,
                fill: Fill::Solid(color),
            };
            let mut pix = t.pix.borrow_mut();
            draw::paint(&mut pix, clip, area, &plain(gc.bg));
            ext = glyphs(&mut pix, clip, &f, &c, x, y, &plain(gc.fg))
                .0
                .around(&area);
            drop(pix);
            self.drew(t, ext);
            return Ok(());
        }
        while r.left() > 1 {
            let len = r.u8()?;
            if len == 255 {
                let b = r.bytes(4)?;
                let id = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
                match self.res.get(&id) {
                    Some(Res::Font(f)) => font = Some(f.clone()),
                    _ => return Err(Fail(BAD_FONT, id)),
                }
                continue;
            }
            x += r.u8()? as i8 as i32;
            let c = chars(r.bytes(len as usize * size)?);
            let Some(f) = font.clone().or_else(usual) else {
                return Ok(());
            };
            let (e, end) = ink(t, gc, |pix, ink| glyphs(pix, clip, &f, &c, x, y, ink));
            ext = ext.around(&e);
            x = end
        }
        self.drew(t, ext);
        Ok(())
    }

    fn copy_area(&mut self, id: u32, op: u8, r: &mut R) -> Done {
        let (from, to, g) = (r.u32()?, r.u32()?, r.u32()?);
        let (sx, sy) = (r.i16()?, r.i16()?);
        let (dx, dy, w, h) = r.rect()?;
        let plane = if op == 63 { r.u32()? } else { 0 };
        let gc = self.gc(g)?;
        let s = self.target(from, gc.inferiors)?;
        let t = self.target(to, gc.inferiors)?;
        if gc.depth != t.depth || op == 62 && s.depth != t.depth {
            return Err(Fail(BAD_MATCH, from));
        }
        if op == 63 && (plane.count_ones() != 1 || plane & !draw::depth_mask(s.depth) != 0) {
            return Err(Fail(BAD_VALUE, plane));
        }
        let clip = clip(&t, &gc);
        let source = Rect::new(sx + s.ox, sy + s.oy, w, h);
        let dest = Rect::new(dx + t.ox, dy + t.oy, w, h);
        let (mx, my) = (dest.x1 - source.x1, dest.y1 - source.y1);
        let seen = s.clip.and_rect(&source).shifted(mx, my);
        let part = clip.and(&seen);
        let same = Rc::ptr_eq(&s.pix, &t.pix);
        let plain =
            gc.func == 3 && gc.planes & draw::depth_mask(t.depth) == draw::depth_mask(t.depth);
        if !part.empty() {
            if op == 63 {
                let mut p = s.pix.borrow().copy_part(source);
                for v in &mut p.d {
                    *v = if *v & plane != 0 { gc.fg } else { gc.bg }
                }
                let area = source.and(&s.pix.borrow().area());
                let mut pix = t.pix.borrow_mut();
                let (mx, my) = (area.x1 + mx, area.y1 + my);
                draw::copy(&mut pix, &part, dest, &p, mx, my, gc.func, gc.planes)
            } else if same && plain {
                draw::scroll(&mut t.pix.borrow_mut(), part.rects(), mx, my)
            } else if same {
                let p = s.pix.borrow().copy_part(source);
                let area = source.and(&s.pix.borrow().area());
                let mut pix = t.pix.borrow_mut();
                let (mx, my) = (area.x1 + mx, area.y1 + my);
                draw::copy(&mut pix, &part, dest, &p, mx, my, gc.func, gc.planes)
            } else {
                let from = s.pix.borrow();
                let mut pix = t.pix.borrow_mut();
                draw::copy(&mut pix, &part, dest, &from, mx, my, gc.func, gc.planes)
            }
        }
        let missing = clip.and_rect(&dest).minus(&seen);
        if !missing.empty() && t.owner.is_some() {
            self.paint_background(to, &missing)
        }
        self.drew(&t, dest);
        if gc.exposures {
            if missing.empty() {
                let e = Ev::new(14, 0, &[F::L(to), F::S(0), F::B(op)]);
                self.send(id, &e)
            } else {
                let list = missing.shifted(-t.ox, -t.oy);
                let n = list.rects().len();
                for (i, p) in list.rects().iter().enumerate() {
                    let f = [
                        F::L(to),
                        fx(p.x1),
                        fx(p.y1),
                        fx(p.w()),
                        fx(p.h()),
                        F::S(0),
                        F::S((n - 1 - i).min(65535) as u16),
                        F::B(op),
                    ];
                    self.send(id, &Ev::new(13, 0, &f))
                }
            }
        }
        Ok(())
    }

    fn put_image(&mut self, format: u8, r: &mut R) -> Done {
        let (d, g) = (r.u32()?, r.u32()?);
        let (w, h) = (r.size()?, r.size()?);
        let (x, y) = (r.i16()?, r.i16()?);
        let (left, depth) = (r.u8()? as i32, r.u8()?);
        r.skip(2)?;
        let gc = self.gc(g)?;
        let t = self.target(d, gc.inferiors)?;
        let fits = match format {
            0 => depth == 1,
            1 => depth == t.depth,
            2 => depth == t.depth && left == 0,
            _ => return Err(Fail(BAD_VALUE, format as u32)),
        };
        if !fits || gc.depth != t.depth || left > 31 {
            return Err(Fail(BAD_MATCH, d));
        }
        if w == 0 || h == 0 {
            return Ok(());
        }
        let b = r.rest();
        let whole = gc.func == 3 && gc.planes | !draw::depth_mask(depth) == !0;
        if format == 2 && whole && bits_of(depth) == 32 {
            let line = w as usize * 4;
            if b.len() < line * h as usize {
                return Err(Fail(BAD_LENGTH, 0));
            }
            let area = Rect::new(x + t.ox, y + t.oy, w, h);
            {
                // Most pictures come this way, so they are copied only once.
                let mut pix = t.pix.borrow_mut();
                let inside = pix.area();
                clip(&t, &gc).each(&area, |p| {
                    let p = p.and(&inside);
                    if p.empty() {
                        return;
                    }
                    for y in p.y1..p.y2 {
                        let at = (y - area.y1) as usize * line;
                        let s = &b[at + (p.x1 - area.x1) as usize * 4..];
                        let to = pix.row_mut(p.x1, p.x2, y);
                        for (d, s) in to.iter_mut().zip(s.chunks_exact(4)) {
                            *d = u32::from_le_bytes([s[0], s[1], s[2], s[3]])
                        }
                    }
                })
            }
            self.drew(&t, area);
            return Ok(());
        }
        let mut p = match format {
            2 => unpack(b, w, h, depth, &self.meter)?,
            _ => {
                let size = stride(w + left, 1) * h as usize;
                let planes = if format == 0 { 1 } else { depth as usize };
                if b.len() < size * planes {
                    return Err(Fail(BAD_LENGTH, 0));
                }
                let mut p =
                    Pix::new(w, h, t.depth, &self.meter, usize::MAX).ok_or(Fail(BAD_ALLOC, 0))?;
                // The most significant plane comes first.
                for i in 0..planes {
                    let one = unpack(&b[i * size..], w + left, h, 1, &self.meter)?;
                    for y in 0..h {
                        let s = one.row(left, w + left, y);
                        for (d, s) in p.row_mut(0, w, y).iter_mut().zip(s) {
                            *d = *d << 1 | s
                        }
                    }
                }
                p
            }
        };
        if format == 0 {
            for v in &mut p.d {
                *v = if *v != 0 { gc.fg } else { gc.bg }
            }
        }
        let clip = clip(&t, &gc);
        let (x, y) = (x + t.ox, y + t.oy);
        let area = Rect::new(x, y, w, h);
        draw::copy(
            &mut t.pix.borrow_mut(),
            &clip,
            area,
            &p,
            x,
            y,
            gc.func,
            gc.planes,
        );
        self.drew(&t, area);
        Ok(())
    }
    fn get_image(&mut self, id: u32, format: u8, r: &mut R) -> Done {
        let d = r.u32()?;
        let (x, y, w, h) = r.rect()?;
        let planes = r.u32()?;
        if !matches!(format, 1 | 2) {
            return Err(Fail(BAD_VALUE, format as u32));
        }
        let t = self.target(d, true)?;
        let (visual, area) = match self.windows.get(&d) {
            Some(w) => {
                if !w.viewable {
                    return Err(Fail(BAD_MATCH, d));
                }
                (
                    w.visual,
                    Rect::new(-w.bw, -w.bw, w.w + 2 * w.bw, w.h + 2 * w.bw),
                )
            }
            None => (0, t.pix.borrow().area()),
        };
        let part = Rect::new(x, y, w, h);
        if part.and(&area) != part || part.empty() {
            return Err(Fail(BAD_MATCH, d));
        }
        // A window can be much larger than what its parent shows.
        let size = match format {
            2 => stride(w, bits_of(t.depth)),
            _ => stride(w, 1) * (planes & draw::depth_mask(t.depth)).count_ones() as usize,
        };
        if size * h as usize > MOST_UNREAD {
            return Err(Fail(BAD_ALLOC, d));
        }
        let full = part.shift(t.ox, t.oy);
        let have = full.and(&t.pix.borrow().area());
        let mask = planes & draw::depth_mask(t.depth);
        if format == 2 && bits_of(t.depth) == 32 && have == full {
            let from = t.pix.clone();
            let from = from.borrow();
            self.reply(id, t.depth, |b| {
                b.u32(visual).zero(20);
                let start = b.b.len();
                b.zero(part.area() as usize * 4);
                let lines = b.b[start..].chunks_exact_mut(w as usize * 4);
                for (line, y) in lines.zip(full.y1..full.y2) {
                    let row = from.row(full.x1, full.x2, y);
                    for (d, s) in line.chunks_exact_mut(4).zip(row) {
                        d.copy_from_slice(&(s & mask).to_le_bytes())
                    }
                }
            });
            return Ok(());
        }
        let pix = t.pix.borrow().copy_part(full);
        // Parts that this screen does not have are black.
        let at = |px: i32, py: i32| {
            if t.owner.is_none() && visual != 0 || !have.has(px, py) {
                0
            } else {
                pix.at(px - have.x1, py - have.y1) & mask
            }
        };
        let bits = bits_of(t.depth);
        let depth = t.depth;
        self.reply(id, depth, |b| {
            b.u32(visual).zero(20);
            if format == 2 {
                let line = stride(w, bits);
                for py in full.y1..full.y2 {
                    let start = b.b.len();
                    b.zero(line);
                    let row = &mut b.b[start..];
                    for (i, px) in (full.x1..full.x2).enumerate() {
                        let v = at(px, py);
                        match bits {
                            1 => row[i / 8] |= ((v & 1) as u8) << (i % 8),
                            8 => row[i] = v as u8,
                            16 => row[i * 2..i * 2 + 2].copy_from_slice(&(v as u16).to_le_bytes()),
                            _ => row[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes()),
                        }
                    }
                }
            } else {
                let line = stride(w, 1);
                for plane in (0..depth).rev().filter(|p| planes & (1 << p) != 0) {
                    for py in full.y1..full.y2 {
                        let start = b.b.len();
                        b.zero(line);
                        for (i, px) in (full.x1..full.x2).enumerate() {
                            let bit = (at(px, py) >> plane & 1) as u8;
                            b.b[start + i / 8] |= bit << (i % 8)
                        }
                    }
                }
            }
        });
        Ok(())
    }
}
fn thin_arc(t: &Target, clip: &Region, gc: &Gc, p: &[P]) {
    let mut dots: Vec<(i32, i32)> = vec![];
    for w in p.windows(2) {
        let at = |p: P| (p.0.round() as i32, p.1.round() as i32);
        draw::thin(at(w[0]), at(w[1]), true, clip.bounds(), |r| {
            for y in r.y1..r.y2.min(r.y1 + 65536) {
                for x in r.x1.max(clip.bounds().x1)..r.x2.min(clip.bounds().x2) {
                    dots.push((y, x))
                }
            }
        })
    }
    dots.sort_unstable();
    dots.dedup();
    ink(t, gc, |pix, ink| {
        for (y, x) in dots {
            draw::paint(pix, clip, Rect::new(x, y, 1, 1), ink)
        }
    })
}
fn glyphs(
    pix: &mut Pix,
    clip: &Region,
    f: &XFont,
    text: &[u16],
    mut x: i32,
    y: i32,
    ink: &Ink,
) -> (Rect, i32) {
    let mut ext = Rect::default();
    for c in text {
        let g = f.glyph(*c);
        if g.w > 0 {
            let r = Rect::new(x + g.left, y - g.top, g.w, g.h);
            ext = ext.around(&r);
            draw::stamp(pix, clip, r.x1, r.y1, g.w, g.h, &g.alpha, ink)
        }
        x += g.advance
    }
    (ext, x)
}
pub fn rects(r: &mut R) -> Done<Region> {
    let mut list = Vec::with_capacity(r.left() / 8);
    while r.left() >= 8 {
        let (x, y, w, h) = r.rect()?;
        list.push(Rect::new(x, y, w, h))
    }
    Ok(Region::from_rects(&list))
}
pub fn bitmap_region(p: &Pix) -> Region {
    let mut list = vec![];
    for y in 0..p.h {
        let row = p.row(0, p.w, y);
        let mut x = 0;
        while x < row.len() {
            if row[x] & 1 == 0 {
                x += 1;
                continue;
            }
            let start = x;
            while x < row.len() && row[x] & 1 != 0 {
                x += 1
            }
            list.push(Rect::new(start as i32, y, (x - start) as i32, 1))
        }
    }
    Region::from_rects(&list)
}
