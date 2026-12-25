//! The core protocol: everything except drawing, windows and grabs, which have their own files.
use super::{
    atoms::*,
    colors,
    draw::Pix,
    font::{self, Special, XFont},
    model::*,
    region::Rect,
    server::*,
    wire::*,
};
use std::rc::Rc;

fn swap(format: u8, data: &[u8], big: bool) -> Vec<u8> {
    if big == cfg!(target_endian = "big") || format == 8 {
        return data.into();
    }
    let n = format as usize / 8;
    data.chunks_exact(n)
        .flat_map(|c| c.iter().rev().copied())
        .collect()
}

impl Server {
    pub fn core(&mut self, id: u32, op: u8, data: u8, r: &mut R) -> Done {
        match op {
            1 => self.create(id, data, r)?,
            2 => {
                let (w, values) = (r.u32()?, r.u32()?);
                self.window(w)?;
                self.attributes(id, w, values, r)?
            }
            3 => {
                let w = self.window(r.u32()?)?;
                let (all, mine) = (w.mask(), w.mask_of(id));
                let state = match (w.mapped, w.viewable) {
                    (false, _) => 0,
                    (_, false) => 1,
                    _ => 2,
                };
                let f = (
                    [w.backing, w.bit_gravity, w.win_gravity],
                    [w.visual, w.planes, w.backing_pixel, w.cmap],
                    [w.save_under as u8, state, w.overrides as u8],
                    if w.input_only { 2 } else { 1 },
                    w.dont as u16,
                );
                self.reply(id, f.0[0], |b| {
                    b.u32(f.1[0]).u16(f.3).u8(f.0[1]).u8(f.0[2]);
                    b.u32(f.1[1])
                        .u32(f.1[2])
                        .u8(f.2[0])
                        .u8(1)
                        .u8(f.2[1])
                        .u8(f.2[2]);
                    b.u32(f.1[3]).u32(all).u32(mine).u16(f.4).u16(0);
                })
            }
            4 => {
                let w = r.u32()?;
                self.window(w)?;
                self.destroy(w)
            }
            9 => {
                let w = r.u32()?;
                self.map_kids(id, w)?
            }
            5 | 11 => {
                let w = r.u32()?;
                for k in self.window(w)?.kids.clone().into_iter().rev() {
                    match op {
                        5 => self.destroy(k),
                        _ => self.unmap(k, false)?,
                    }
                }
            }
            6 => {
                let w = r.u32()?;
                self.window(w)?;
                if w >> 21 == id {
                    return Err(Fail(BAD_MATCH, w));
                }
                if let Some(c) = self.clients.get_mut(&id) {
                    c.save_set.retain(|s| *s != w);
                    if data == 0 {
                        c.save_set.push(w)
                    }
                }
            }
            7 => {
                let (w, p) = (r.u32()?, r.u32()?);
                let (x, y) = (r.i16()?, r.i16()?);
                self.window(w)?;
                self.window(p)?;
                self.reparent(w, p, x, y)?
            }
            8 => {
                let w = r.u32()?;
                self.map(id, w)?
            }
            10 => {
                let w = r.u32()?;
                self.unmap(w, false)?
            }
            12 => {
                let w = r.u32()?;
                self.configure_request(id, w, r)?
            }
            13 => {
                let w = r.u32()?;
                self.circulate(id, w, data != 0)?
            }
            14 => {
                let d = r.u32()?;
                let g = match self.res.get(&d) {
                    Some(Res::Pixmap(p)) => {
                        let p = p.borrow();
                        (p.depth, 0, 0, p.w, p.h, 0)
                    }
                    _ => {
                        let w = self.windows.get(&d).ok_or(Fail(BAD_DRAWABLE, d))?;
                        let depth = if w.input_only { 0 } else { w.depth };
                        (depth, w.x, w.y, w.w, w.h, w.bw)
                    }
                };
                self.reply(id, g.0, |b| {
                    b.u32(ROOT)
                        .i16(g.1)
                        .i16(g.2)
                        .u16(g.3 as u16)
                        .u16(g.4 as u16);
                    b.u16(g.5 as u16);
                })
            }
            15 => {
                let w = self.window(r.u32()?)?;
                let (parent, kids) = (w.parent, w.kids.clone());
                self.reply(id, 0, |b| {
                    b.u32(ROOT).u32(parent).u16(kids.len() as u16).zero(14);
                    for k in kids {
                        b.u32(k);
                    }
                })
            }
            16 => {
                let n = r.size()? as usize;
                r.skip(2)?;
                let a = self.atoms.intern(r.bytes(n)?, data != 0);
                let a = a.ok_or(Fail(BAD_ALLOC, 0))?;
                self.reply(id, 0, |b| {
                    b.u32(a);
                })
            }
            17 => {
                let a = r.u32()?;
                let name = self.atoms.name(a).ok_or(Fail(BAD_ATOM, a))?.to_vec();
                self.reply(id, 0, |b| {
                    b.u16(name.len() as u16).zero(22).bytes(&name);
                })
            }
            18 => self.change_property(data, r)?,
            19 => {
                let (w, a) = (r.u32()?, r.u32()?);
                self.window(w)?;
                self.atom(a)?;
                self.delete_property(w, a)
            }
            20 => self.get_property(id, data != 0, r)?,
            21 => {
                let w = self.window(r.u32()?)?;
                let list: Vec<u32> = w.props.iter().map(|p| p.0).collect();
                self.reply(id, 0, |b| {
                    b.u16(list.len() as u16).zero(22);
                    for a in list {
                        b.u32(a);
                    }
                })
            }
            22..=24 => self.selection_request(id, op, r)?,
            25 => self.send_event(id, data != 0, r)?,
            26..=35 => self.grab_request(id, op, data, r)?,
            36 => self.grabbed = Some(id),
            37 => {
                if self.grabbed == Some(id) {
                    self.release_server()
                }
            }
            38 | 39 | 41..=44 => self.pointer_request(id, op, data, r)?,
            40 => {
                let (from, to) = (r.u32()?, r.u32()?);
                let (x, y) = (r.i16()?, r.i16()?);
                self.window(from)?;
                self.window(to)?;
                let (a, b) = (self.root_xy(from), self.root_xy(to));
                let (x, y) = (x + a.0 - b.0, y + a.1 - b.1);
                let child = self.windows[&to].kids.iter().rev().copied().find(|k| {
                    let w = &self.windows[k];
                    w.mapped
                        && Rect::new(w.x, w.y, w.w + 2 * w.bw, w.h + 2 * w.bw).has(x, y)
                        && w.shape[0]
                            .as_ref()
                            .map_or(true, |s| s.has(x - w.x - w.bw, y - w.y - w.bw))
                });
                self.reply(id, 1, |b| {
                    b.u32(child.unwrap_or(0)).i16(x).i16(y);
                })
            }
            45..=52 => self.font_request(id, op, r)?,
            53 => {
                let p = r.u32()?;
                self.new_id(id, p)?;
                let d = r.u32()?;
                let (w, h) = (r.size()?, r.size()?);
                if !self.windows.contains_key(&d) {
                    self.pixmap(d).map_err(|_| Fail(BAD_DRAWABLE, d))?;
                }
                if w == 0 || h == 0 || !matches!(data, 1 | 4 | 8 | 16 | 24 | 32) {
                    return Err(Fail(BAD_VALUE, data as u32));
                }
                let pix = self.pix(w, h, data)?;
                self.res.insert(p, Res::Pixmap(pix));
            }
            54 => {
                let p = r.u32()?;
                self.pixmap(p)?;
                self.free(p);
                self.damage_gone(p)
            }
            55..=60 => self.gc_request(id, op, data, r)?,
            61..=77 => self.draw_request(id, op, data, r)?,
            78..=92 => self.color_request(id, op, r)?,
            93..=97 => self.cursor_request(id, op, data, r)?,
            98 => {
                let n = r.size()? as usize;
                r.skip(2)?;
                let name = r.bytes(n)?;
                let at = EXTENSIONS.iter().position(|e| e.0.as_bytes() == name);
                self.reply(id, 0, |b| {
                    if let Some(i) = at {
                        b.u8(1).u8(128 + i as u8);
                        b.u8(EXTENSIONS[i].1).u8(EXTENSIONS[i].2);
                    }
                })
            }
            99 => self.reply(id, EXTENSIONS.len() as u8, |b| {
                b.zero(24);
                for e in EXTENSIONS {
                    b.u8(e.0.len() as u8).bytes(e.0.as_bytes());
                }
            }),
            100..=119 => self.keyboard_request(id, op, data, r)?,
            127 => {}
            _ => return Err(Fail(BAD_REQUEST, 0)),
        }
        Ok(())
    }

    fn change_property(&mut self, mode: u8, r: &mut R) -> Done {
        let (id, atom, ty) = (r.u32()?, r.u32()?, r.u32()?);
        let format = r.u8()?;
        r.skip(3)?;
        let n = r.u32()? as usize;
        self.window(id)?;
        self.atom(atom)?;
        self.atom(ty)?;
        if !matches!(format, 8 | 16 | 32) || mode > 2 {
            return Err(Fail(BAD_VALUE, format as u32));
        }
        let bytes = n
            .checked_mul(format as usize / 8)
            .ok_or(Fail(BAD_LENGTH, 0))?;
        let data = swap(format, r.bytes(bytes)?, r.big);
        self.room_for_props(0, data.len())?;
        let old = self.window(id)?.prop(atom);
        if mode != 0 {
            if let Some(p) = old {
                if p.ty != ty || p.format != format {
                    self.props -= data.len();
                    return Err(Fail(BAD_MATCH, id));
                }
            }
        }
        let was = old.map_or(0, |p| p.data.len());
        let w = self.window_mut(id)?;
        match w.props.iter_mut().find(|p| p.0 == atom).map(|p| &mut p.1) {
            Some(p) if mode == 2 => p.data.extend(data),
            Some(p) if mode == 1 => {
                let end = std::mem::replace(&mut p.data, data);
                p.data.extend(end)
            }
            Some(p) => {
                *p = Prop { ty, format, data };
                self.props = self.props.saturating_sub(was)
            }
            None => w.props.push((atom, Prop { ty, format, data })),
        }
        self.property_event(id, atom, false);
        if id == HELPER {
            self.helper_written()
        } else {
            self.wm_property(id, atom)
        }
        Ok(())
    }
    pub fn delete_property(&mut self, id: u32, atom: u32) {
        let Some(w) = self.windows.get_mut(&id) else {
            return;
        };
        if let Some(i) = w.props.iter().position(|p| p.0 == atom) {
            let p = w.props.remove(i);
            self.props = self.props.saturating_sub(p.1.data.len());
            self.property_event(id, atom, true)
        }
    }
    fn get_property(&mut self, client: u32, delete: bool, r: &mut R) -> Done {
        let (id, atom, ty) = (r.u32()?, r.u32()?, r.u32()?);
        let (offset, length) = (r.u32()? as usize, r.u32()? as usize);
        self.atom(atom)?;
        let big = r.big;
        let Some(p) = self.window(id)?.prop(atom) else {
            self.reply(client, 0, |b| {
                b.zero(12);
            });
            return Ok(());
        };
        let (pt, format, size) = (p.ty, p.format, p.data.len());
        if ty != 0 && ty != pt {
            self.reply(client, format, |b| {
                b.u32(pt).u32(size as u32).u32(0);
            });
            return Ok(());
        }
        let from = offset * 4;
        if from > size {
            return Err(Fail(BAD_VALUE, offset as u32));
        }
        let n = (size - from).min(length.saturating_mul(4));
        let left = size - from - n;
        let data = swap(format, &p.data[from..from + n], big);
        self.reply(client, format, |b| {
            b.u32(pt).u32(left as u32);
            b.u32((n / (format as usize / 8)) as u32)
                .zero(12)
                .bytes(&data);
        });
        if delete && left == 0 {
            self.delete_property(id, atom)
        }
        Ok(())
    }
    fn send_event(&mut self, client: u32, propagate: bool, r: &mut R) -> Done {
        let (to, mask) = (r.u32()?, r.u32()?);
        let b = r.bytes(32)?;
        let e = Ev::sent(b, r.big);
        let long = |i: usize| match e.f.get(i) {
            Some(F::L(v)) => *v,
            _ => 0,
        };
        let id = match to {
            0 => self.input.pointer.window,
            1 => match self.input.focus {
                0 => return Ok(()),
                1 => self.input.pointer.window,
                f if self.inside(self.input.pointer.window, f) => self.input.pointer.window,
                f => f,
            },
            w => w,
        };
        self.window(id)?;
        if id == HELPER {
            if b[0] & 0x7f == 31 {
                self.selection_answer(long(2), long(4))
            }
            return Ok(());
        }
        if id == ROOT && !self.rooted && b[0] & 0x7f == 33 && b[1] == 32 {
            let d: Vec<u32> = (2..7).map(long).collect();
            self.wm_message(long(0), long(1), &d)
        }
        if mask == 0 {
            // The event goes to the program that made the window.
            self.send(id >> 21, &e);
            return Ok(());
        }
        let mut at = id;
        loop {
            let w = &self.windows[&at];
            if w.mask() & mask != 0 {
                self.tell(at, mask, &e);
                break;
            }
            if !propagate || w.parent == 0 || to == 1 && at == self.input.focus {
                break;
            }
            at = w.parent
        }
        let _ = client;
        Ok(())
    }

    fn font(&self, id: u32) -> Done<Rc<XFont>> {
        match self.res.get(&id) {
            Some(Res::Font(f)) => Ok(f.clone()),
            Some(Res::Gc(g)) => g.font.clone().ok_or(Fail(BAD_FONT, id)),
            _ => Err(Fail(BAD_FONT, id)),
        }
    }
    fn font_info(&mut self, f: &XFont) -> (W, Vec<(u32, u32)>, Vec<u16>) {
        let mut own = |s: &str| self.atoms.intern(s.as_bytes(), false).unwrap_or(0);
        let part: Vec<&str> = f.name.split('-').collect();
        let set = part.get(13).copied().unwrap_or("iso8859").to_uppercase();
        let code = part.get(14).copied().unwrap_or("1");
        let average = part.get(12).and_then(|w| w.parse().ok()).unwrap_or(60);
        let slant = part.get(4).copied().unwrap_or("r").to_uppercase();
        let props = vec![
            (FONT, own(&f.name)),
            (own("PIXEL_SIZE"), f.px as u32),
            (POINT_SIZE, f.points as u32),
            (own("RESOLUTION_X"), 75),
            (own("RESOLUTION_Y"), 75),
            (RESOLUTION, 104),
            (
                own("SPACING"),
                own(if f.cell.is_some() { "C" } else { "P" }),
            ),
            (own("AVERAGE_WIDTH"), average),
            (own("CHARSET_REGISTRY"), own(&set)),
            (own("CHARSET_ENCODING"), own(code)),
            (FAMILY_NAME, own(f.family)),
            (
                own("WEIGHT_NAME"),
                own(if f.bold { "Bold" } else { "Medium" }),
            ),
            (own("SLANT"), own(&slant)),
            (own("FONT_ASCENT"), f.ascent as u32),
            (own("FONT_DESCENT"), f.descent as u32),
        ];
        // Fonts with fixed cells need no list: all characters have the same size.
        let chars: Vec<u16> = if f.cell.is_some() {
            vec![]
        } else {
            (0..=f.rows() as u16)
                .flat_map(|h| (0..256).map(move |l| h << 8 | l))
                .collect()
        };
        let mut low = [i32::MAX; 5];
        let mut high = [i32::MIN; 5];
        for c in chars.iter().copied().chain([b'M' as u16]) {
            if !f.has(c) && c != b'M' as u16 {
                continue;
            }
            for (i, v) in f.metrics(c).into_iter().enumerate() {
                low[i] = low[i].min(v);
                high[i] = high[i].max(v)
            }
        }
        let mut b = W {
            b: vec![],
            big: false,
        };
        // The caller writes these numbers again in the byte order of the program.
        for v in low.into_iter().chain(high) {
            b.i16(v);
        }
        (b, props, chars)
    }
    fn font_head(w: &mut W, f: &XFont, bounds: &W, props: &[(u32, u32)], last: u32) {
        let mut r = R::new(&bounds.b, false);
        for _ in 0..2 {
            for _ in 0..5 {
                w.i16(r.i16().unwrap_or(0));
            }
            w.u16(0).u32(0);
        }
        w.u16(0).u16(255).u16(0).u16(props.len() as u16);
        w.u8(0).u8(0).u8(f.rows()).u8(f.cell.is_some() as u8);
        w.i16(f.ascent).i16(f.descent).u32(last);
        for (a, v) in props {
            w.u32(*a).u32(*v);
        }
    }
    fn font_request(&mut self, id: u32, op: u8, r: &mut R) -> Done {
        match op {
            45 => {
                let f = r.u32()?;
                self.new_id(id, f)?;
                let n = r.size()? as usize;
                r.skip(2)?;
                let name = r.bytes(n)?;
                let font = font::open(name).ok_or(Fail(BAD_NAME, 0))?;
                self.res.insert(f, Res::Font(Rc::new(font)));
            }
            46 => {
                let f = r.u32()?;
                match self.res.get(&f) {
                    Some(Res::Font(_)) => self.free(f),
                    _ => return Err(Fail(BAD_FONT, f)),
                }
            }
            47 => {
                let f = self.font(r.u32()?)?;
                let (bounds, props, chars) = self.font_info(&f);
                self.reply(id, 0, |w| {
                    Self::font_head(w, &f, &bounds, &props, chars.len() as u32);
                    for c in chars {
                        let m = if f.has(c) { f.metrics(c) } else { [0; 5] };
                        for v in m {
                            w.i16(v);
                        }
                        w.u16(0);
                    }
                })
            }
            48 => {
                let odd = r.b[1] != 0;
                let f = self.font(r.u32()?)?;
                let b = r.rest();
                let mut n = b.len() / 2;
                if odd {
                    n = n.saturating_sub(1)
                }
                let mut sum = [i32::MAX, i32::MIN, 0, i32::MIN, i32::MIN];
                for c in b.chunks_exact(2).take(n) {
                    let m = f.metrics(u16::from_be_bytes([c[0], c[1]]));
                    sum[0] = sum[0].min(sum[2] + m[0]);
                    sum[1] = sum[1].max(sum[2] + m[1]);
                    sum[2] += m[2];
                    sum[3] = sum[3].max(m[3]);
                    sum[4] = sum[4].max(m[4])
                }
                if n == 0 {
                    sum = [0; 5]
                }
                self.reply(id, 0, |w| {
                    w.i16(f.ascent).i16(f.descent).i16(sum[3]).i16(sum[4]);
                    w.u32(sum[2] as u32).u32(sum[0] as u32).u32(sum[1] as u32);
                })
            }
            49 | 50 => {
                let most = r.size()? as usize;
                let n = r.size()? as usize;
                let names = font::list(r.bytes(n)?, most);
                if op == 49 {
                    self.reply(id, 0, |w| {
                        w.u16(names.len() as u16).zero(22);
                        for n in names {
                            w.u8(n.len() as u8).bytes(n.as_bytes());
                        }
                    });
                    return Ok(());
                }
                let n = names.len().min(300);
                for (i, name) in names.into_iter().take(n).enumerate() {
                    let Some(f) = font::open(name.as_bytes()) else {
                        continue;
                    };
                    let (bounds, props, _) = self.font_info(&f);
                    self.reply(id, name.len() as u8, |w| {
                        Self::font_head(w, &f, &bounds, &props, (n - i - 1) as u32);
                        w.bytes(name.as_bytes());
                    })
                }
                self.reply(id, 0, |w| {
                    w.zero(52);
                })
            }
            51 => {}
            _ => self.reply(id, 0, |w| {
                w.u16(1).zero(22).u8(8).bytes(b"built-in");
            }),
        }
        Ok(())
    }

    fn color_request(&mut self, id: u32, op: u8, r: &mut R) -> Done {
        let map = |s: &Self, c: u32| match s.res.get(&c) {
            Some(Res::Colormap(v)) => Ok(*v),
            _ => Err(Fail(BAD_COLORMAP, c)),
        };
        let wide = |v: u32| (v & 0xff) as u16 * 257;
        let pixel = |v: u32, r: u32, g: u32, b: u32| {
            let p = (r >> 8) << 16 | (g >> 8) << 8 | b >> 8;
            if v == VISUAL_ALPHA {
                p | 0xff00_0000
            } else {
                p
            }
        };
        match op {
            78 => {
                let c = r.u32()?;
                self.new_id(id, c)?;
                self.window(r.u32()?)?;
                let v = r.u32()?;
                if !matches!(v, VISUAL | VISUAL_ALPHA) || r.b[1] != 0 {
                    return Err(Fail(BAD_MATCH, v));
                }
                self.res.insert(c, Res::Colormap(v));
            }
            79 => {
                let c = r.u32()?;
                map(self, c)?;
                if c != CMAP {
                    self.free(c)
                }
            }
            80 => {
                let c = r.u32()?;
                self.new_id(id, c)?;
                let v = map(self, r.u32()?)?;
                self.res.insert(c, Res::Colormap(v));
            }
            81 | 82 => {
                map(self, r.u32()?)?;
            }
            83 => self.reply(id, 0, |w| {
                w.u16(1).zero(22).u32(CMAP);
            }),
            84 => {
                let v = map(self, r.u32()?)?;
                let c = [r.u16()? as u32, r.u16()? as u32, r.u16()? as u32];
                let p = pixel(v, c[0], c[1], c[2]);
                self.reply(id, 0, |w| {
                    w.u16(wide(p >> 16)).u16(wide(p >> 8)).u16(wide(p)).u16(0);
                    w.u32(p);
                })
            }
            85 | 92 => {
                let v = map(self, r.u32()?)?;
                let n = r.size()? as usize;
                r.skip(2)?;
                let c = colors::find(r.bytes(n)?).ok_or(Fail(BAD_NAME, 0))?;
                let w3 = [wide(c >> 16), wide(c >> 8), wide(c)];
                let p = pixel(v, w3[0] as u32, w3[1] as u32, w3[2] as u32);
                self.reply(id, 0, |w| {
                    if op == 85 {
                        w.u32(p);
                    }
                    for v in w3.into_iter().chain(w3) {
                        w.u16(v);
                    }
                })
            }
            // Colors of this screen are fixed, so programs cannot own cells.
            86 | 87 => return Err(Fail(BAD_ALLOC, 0)),
            88 => {}
            89 | 90 => return Err(Fail(BAD_ACCESS, 0)),
            _ => {
                map(self, r.u32()?)?;
                let mut list = vec![];
                while r.left() >= 4 {
                    list.push(r.u32()?)
                }
                self.reply(id, 0, |w| {
                    w.u16(list.len() as u16).zero(22);
                    for p in list {
                        w.u16(wide(p >> 16)).u16(wide(p >> 8)).u16(wide(p)).u16(0);
                    }
                })
            }
        }
        Ok(())
    }

    pub fn cursor_from(
        &mut self,
        look: Look,
        bits: Option<(Vec<bool>, Vec<bool>)>,
    ) -> Done<Cursor> {
        self.cursor_serial += 1;
        let made = Cursor {
            look,
            bits,
            name: 0,
            serial: self.cursor_serial,
        };
        self.room(made.bytes())?;
        Ok(made)
    }
    fn cursor_request(&mut self, id: u32, op: u8, data: u8, r: &mut R) -> Done {
        let colors = |r: &mut R| -> Done<[u32; 2]> {
            let mut c = [0xffu32 << 24; 2];
            for c in &mut c {
                for s in [16, 8, 0] {
                    *c |= (r.u16()? as u32 >> 8) << s
                }
            }
            Ok(c)
        };
        match op {
            93 => {
                let c = r.u32()?;
                self.new_id(id, c)?;
                let (source, mask) = (r.u32()?, r.u32()?);
                let colors = colors(r)?;
                let (hx, hy) = (r.size()?, r.size()?);
                let source = self.pixmap(source)?;
                let s = source.borrow();
                if s.depth != 1 || s.w > 256 || s.h > 256 || hx > s.w || hy > s.h {
                    return Err(Fail(BAD_MATCH, c));
                }
                let set = |p: &Pix| p.d.iter().map(|v| v & 1 != 0).collect::<Vec<_>>();
                let shape = if mask == 0 {
                    vec![true; s.d.len()]
                } else {
                    let m = self.pixmap(mask)?;
                    let m = m.borrow();
                    if (m.w, m.h, m.depth) != (s.w, s.h, 1) {
                        return Err(Fail(BAD_MATCH, mask));
                    }
                    set(&m)
                };
                let bits = (set(&s), shape);
                let look = two_colors(&bits, colors, s.w, s.h, hx, hy);
                let made = self.cursor_from(look, Some(bits))?;
                self.res.insert(c, Res::Cursor(Rc::new(made)));
            }
            94 => {
                let c = r.u32()?;
                self.new_id(id, c)?;
                let (sf, mf) = (r.u32()?, r.u32()?);
                let (sc, mc) = (r.u16()?, r.u16()?);
                let colors = colors(r)?;
                let source = self.font(sf)?;
                let made = match source.special {
                    Special::Cursor if sc < 154 => self.cursor_from(Look::Named(sc as u8), None)?,
                    Special::Nil => self.cursor_from(Look::Hidden, None)?,
                    _ => {
                        let mask = if mf == 0 { None } else { Some(self.font(mf)?) };
                        let g = source.glyph(sc);
                        let (w, h) = (g.w.clamp(1, 64), g.h.clamp(1, 64));
                        let on = |g: &font::Glyph, x: i32, y: i32| {
                            let (x, y) = (x - g.left, y + g.top);
                            x >= 0
                                && y >= 0
                                && x < g.w
                                && y < g.h
                                && g.alpha[(y * g.w + x) as usize] > 127
                        };
                        let each = |g: &font::Glyph| -> Vec<bool> {
                            (0..w * h)
                                .map(|i| {
                                    on(
                                        g,
                                        i % w + source.glyph(sc).left,
                                        i / w - source.glyph(sc).top,
                                    )
                                })
                                .collect()
                        };
                        let shape = match &mask {
                            Some(m) => each(&m.glyph(mc)),
                            None => vec![true; (w * h) as usize],
                        };
                        let bits = (each(&g), shape);
                        let look = two_colors(&bits, colors, w, h, -g.left, g.top);
                        self.cursor_from(look, Some(bits))?
                    }
                };
                self.res.insert(c, Res::Cursor(Rc::new(made)));
            }
            95 => {
                let c = r.u32()?;
                self.cursor(c)?;
                self.free(c)
            }
            96 => {
                let id = r.u32()?;
                let c = self.cursor(id)?;
                let colors = colors(r)?;
                if let (Some(bits), Look::Image { w, h, hx, hy, .. }) = (&c.bits, &c.look) {
                    let look = two_colors(bits, colors, *w, *h, *hx, *hy);
                    let made = Rc::new(self.cursor_from(look, c.bits.clone())?);
                    self.res.insert(id, Res::Cursor(made.clone()));
                    for w in self.windows.values_mut() {
                        if w.cursor.as_ref().is_some_and(|o| Rc::ptr_eq(o, &c)) {
                            w.cursor = Some(made.clone())
                        }
                    }
                    self.show_cursor()
                }
            }
            _ => {
                r.skip(4)?;
                let (w, h) = (r.u16()?, r.u16()?);
                let (w, h) = if data == 0 {
                    (w.min(64), h.min(64))
                } else {
                    (w, h)
                };
                self.reply(id, 0, |b| {
                    b.u16(w).u16(h);
                })
            }
        }
        Ok(())
    }

    fn keyboard_request(&mut self, id: u32, op: u8, data: u8, r: &mut R) -> Done {
        match op {
            100 => {
                let (first, per) = (r.u8()?, r.u8()? as usize);
                r.skip(2)?;
                if first < 8 || per == 0 || first as usize + data as usize > 256 {
                    return Err(Fail(BAD_VALUE, first as u32));
                }
                for i in 0..data as usize {
                    let mut s = [0; 4];
                    for level in 0..per {
                        let v = r.u32()?;
                        match level {
                            0 | 1 => s[level] = v,
                            // The third level follows the unused second group.
                            4 | 5 => s[level - 2] = v,
                            _ => {}
                        }
                    }
                    if s[1] == 0 {
                        s[1] = match s[0] {
                            c @ 0x61..=0x7a => c - 32,
                            c => c,
                        }
                    }
                    self.keys.syms[first as usize + i] = s
                }
                self.mapping_changed(0)
            }
            101 => {
                let (first, n) = (r.u8()?, r.u8()?);
                if first < 8 || first as usize + n as usize > 256 {
                    return Err(Fail(BAD_VALUE, first as u32));
                }
                let k = self.keys.clone();
                self.reply(id, 7, |w| {
                    w.zero(24);
                    for c in first as usize..first as usize + n as usize {
                        let [a, b, c, d] = k.syms[c];
                        for s in [a, b, a, b, c, d, 0] {
                            w.u32(s);
                        }
                    }
                })
            }
            102 | 105 => {}
            103 => self.reply(id, 1, |w| {
                w.u32(0)
                    .u8(0)
                    .u8(50)
                    .u16(400)
                    .u16(100)
                    .u16(0)
                    .bytes(&[0xff; 32]);
            }),
            104 => self.host.run(Cmd::Bell),
            106 => self.reply(id, 0, |w| {
                w.u16(2).u16(1).u16(4);
            }),
            107 => self.saver = (r.i16()? as i16, r.i16()? as i16, r.u8()?, r.u8()?),
            108 => {
                let s = self.saver;
                self.reply(id, 0, |w| {
                    w.u16(s.0.max(0) as u16)
                        .u16(s.1.max(0) as u16)
                        .u8(s.2)
                        .u8(s.3);
                })
            }
            // Access always needs the cookie. Programs cannot open the display for others.
            109 | 111 => return Err(Fail(BAD_ACCESS, 0)),
            110 => self.reply(id, 1, |w| {
                w.u16(0);
            }),
            112 => {
                if let Some(c) = self.clients.get_mut(&id) {
                    c.close_mode = data
                }
            }
            113 => {
                let v = r.u32()?;
                if v == 0 {
                    let gone: Vec<u32> =
                        (1..256).filter(|c| !self.clients.contains_key(c)).collect();
                    for c in gone {
                        self.free_client(c)
                    }
                } else if !self.windows.contains_key(&v) && !self.res.contains_key(&v) {
                    return Err(Fail(BAD_VALUE, v));
                } else if self.clients.contains_key(&(v >> 21)) {
                    self.kill(v >> 21)
                } else {
                    self.free_client(v >> 21)
                }
            }
            114 => {
                let id = r.u32()?;
                let n = r.size()? as usize;
                let by = r.i16()?;
                let mut names = vec![];
                for _ in 0..n {
                    let a = r.u32()?;
                    self.atom(a)?;
                    if names.contains(&a) || self.window(id)?.prop(a).is_none() {
                        return Err(Fail(BAD_MATCH, a));
                    }
                    names.push(a)
                }
                if n == 0 || by.rem_euclid(n as i32) == 0 {
                    return Ok(());
                }
                let w = self.window_mut(id)?;
                let old: Vec<Prop> = names.iter().filter_map(|a| w.prop(*a).cloned()).collect();
                for (i, p) in old.into_iter().enumerate() {
                    let to = names[(i as i32 + by).rem_euclid(n as i32) as usize];
                    if let Some(q) = w.props.iter_mut().find(|q| q.0 == to) {
                        q.1 = p
                    }
                }
                for a in names {
                    self.property_event(id, a, false)
                }
            }
            115 => {}
            116 => self.reply(id, 0, |_| {}),
            117 => self.reply(id, 7, |w| {
                w.zero(24).bytes(&[1, 2, 3, 4, 5, 6, 7]);
            }),
            118 => {
                let n = data as usize;
                let b = r.bytes(n * 8)?;
                self.keys.mods = [0; 256];
                for (i, k) in b.iter().enumerate().filter(|k| *k.1 != 0) {
                    self.keys.mods[*k as usize] |= 1 << (i / n)
                }
                self.reply(id, 0, |_| {});
                self.mapping_changed(0)
            }
            _ => {
                let list: Vec<Vec<u8>> = (0..8)
                    .map(|m| {
                        (8..=255u8)
                            .filter(|k| self.keys.mods[*k as usize] & (1 << m) != 0)
                            .collect()
                    })
                    .collect();
                let n = list.iter().map(Vec::len).max().unwrap_or(0).min(255);
                self.reply(id, n as u8, |w| {
                    w.zero(24);
                    for m in list {
                        w.bytes(&m[..m.len().min(n)]);
                        w.zero(n - m.len().min(n));
                    }
                })
            }
        }
        Ok(())
    }
}
fn two_colors(
    (source, shape): &(Vec<bool>, Vec<bool>),
    [fg, bg]: [u32; 2],
    w: i32,
    h: i32,
    hx: i32,
    hy: i32,
) -> Look {
    if !shape.contains(&true) {
        return Look::Hidden;
    }
    let argb = source
        .iter()
        .zip(shape)
        .map(|(s, m)| match (m, s) {
            (false, _) => 0,
            (_, true) => fg,
            _ => bg,
        })
        .collect::<Vec<u32>>();
    Look::Image {
        w,
        h,
        hx: hx.clamp(0, w - 1),
        hy: hy.clamp(0, h - 1),
        argb: argb.into(),
    }
}
