//! Small extensions: SHAPE, XFIXES, RANDR, SYNC, DAMAGE and XINERAMA.
use super::{
    atoms,
    model::*,
    paint::{bitmap_region, rects},
    region::{Rect, Region},
    server::*,
    wire::*,
};
use std::{rc::Rc, time::Duration};

const CRTC: u32 = 0x200;
const OUTPUT: u32 = 0x300;
const MODE: u32 = 0x400;
/// Counters of the display itself: its time and the time without input.
const SERVERTIME: u32 = 0x500;
const IDLETIME: u32 = 0x501;

fn no(minor: u8) -> Done {
    let _ = minor;
    Err(Fail(BAD_REQUEST, 0))
}
fn long(r: &mut R) -> Done<i64> {
    let (h, l) = (r.i32()?, r.u32()?);
    Ok((h as i64) << 32 | l as i64)
}

impl Server {
    // SHAPE
    fn shape_area(&self, id: u32, kind: u8) -> Rect {
        let w = &self.windows[&id];
        let bw = if kind == 0 { w.bw } else { 0 };
        Rect::new(-bw, -bw, w.w + 2 * bw, w.h + 2 * bw)
    }
    fn set_shape(&mut self, id: u32, kind: u8, op: u8, new: Option<Region>) -> Done {
        if kind > 2 || op > 4 {
            return Err(Fail(BAD_VALUE, kind as u32));
        }
        self.window(id)?;
        let old = self.windows[&id].shape[kind as usize].clone();
        let whole = || Region::rect(self.shape_area(id, kind));
        let next = match (op, new) {
            (0, n) => n,
            (_, None) => return Ok(()),
            (op, Some(n)) => {
                let old = old.unwrap_or_else(whole);
                Some(match op {
                    1 => old.or(&n),
                    2 => old.and(&n),
                    3 => old.minus(&n),
                    _ => n.minus(&old),
                })
            }
        };
        self.room(next.as_ref().map_or(0, Region::bytes))?;
        self.window_mut(id)?.shape[kind as usize] = next;
        if kind < 2 && self.windows[&id].viewable {
            if let Some(o) = self.owner(id) {
                self.mark(id);
                self.revalidate(o, None, None)
            }
        }
        if kind == 0 {
            self.wm_shape(id)
        }
        let w = &self.windows[&id];
        let shaped = w.shape[kind as usize].is_some();
        let area = w.shape[kind as usize]
            .as_ref()
            .map_or(self.shape_area(id, kind), Region::bounds);
        let watch = w.shape_watch.clone();
        let time = self.now();
        let e = Ev::new(
            EXTENSIONS[1].1,
            kind,
            &[
                F::L(id),
                fx(area.x1),
                fx(area.y1),
                fx(area.w()),
                fx(area.h()),
                F::L(time),
                F::B(shaped as u8),
            ],
        );
        for c in watch {
            self.send(c, &e)
        }
        self.repoint();
        Ok(())
    }
    pub fn shape(&mut self, id: u32, minor: u8, r: &mut R) -> Done {
        match minor {
            0 => self.reply(id, 0, |w| {
                w.u16(1).u16(1);
            }),
            1 => {
                let (op, kind) = (r.u8()?, r.u8()?);
                r.skip(2)?;
                let w = r.u32()?;
                let (x, y) = (r.i16()?, r.i16()?);
                let region = rects(r)?.shifted(x, y);
                self.set_shape(w, kind, op, Some(region))?
            }
            2 => {
                let (op, kind) = (r.u8()?, r.u8()?);
                r.skip(2)?;
                let w = r.u32()?;
                let (x, y) = (r.i16()?, r.i16()?);
                let p = r.u32()?;
                let region = if p == 0 {
                    None
                } else {
                    let p = self.pixmap(p)?;
                    let p = p.borrow();
                    if p.depth != 1 {
                        return Err(Fail(BAD_MATCH, w));
                    }
                    Some(bitmap_region(&p).shifted(x, y))
                };
                self.set_shape(w, kind, op, region)?
            }
            3 => {
                let (op, kind, from) = (r.u8()?, r.u8()?, r.u8()?);
                r.skip(1)?;
                let w = r.u32()?;
                let (x, y) = (r.i16()?, r.i16()?);
                let src = r.u32()?;
                if from > 2 {
                    return Err(Fail(BAD_VALUE, from as u32));
                }
                let s = self.window(src)?.shape[from as usize].clone();
                let s = s.unwrap_or_else(|| Region::rect(self.shape_area(src, from)));
                self.set_shape(w, kind, op, Some(s.shifted(x, y)))?
            }
            4 => {
                let kind = r.u8()?;
                r.skip(3)?;
                let w = r.u32()?;
                let (x, y) = (r.i16()?, r.i16()?);
                if kind > 2 {
                    return Err(Fail(BAD_VALUE, kind as u32));
                }
                if let Some(s) = self.window(w)?.shape[kind as usize].clone() {
                    self.set_shape(w, kind, 0, Some(s.shifted(x, y)))?
                }
            }
            5 => {
                let id2 = r.u32()?;
                let w = self.window(id2)?;
                let shaped = [w.shape[0].is_some(), w.shape[1].is_some()];
                let area = [0, 1].map(|k: u8| {
                    w.shape[k as usize]
                        .as_ref()
                        .map_or(self.shape_area(id2, k), Region::bounds)
                });
                self.reply(id, 0, |b| {
                    b.u8(shaped[0] as u8).u8(shaped[1] as u8).u16(0);
                    for a in area {
                        b.i16(a.x1).i16(a.y1).u16(a.w() as u16).u16(a.h() as u16);
                    }
                })
            }
            6 => {
                let w = r.u32()?;
                let on = r.u8()? != 0;
                let list = &mut self.window_mut(w)?.shape_watch;
                list.retain(|c| *c != id);
                if on {
                    list.push(id)
                }
            }
            7 => {
                let w = r.u32()?;
                let on = self.window(w)?.shape_watch.contains(&id);
                self.reply(id, on as u8, |_| {})
            }
            8 => {
                let w = r.u32()?;
                let kind = r.u8()?;
                if kind > 2 {
                    return Err(Fail(BAD_VALUE, kind as u32));
                }
                let s = self.window(w)?.shape[kind as usize].clone();
                let s = s.unwrap_or_else(|| Region::rect(self.shape_area(w, kind)));
                self.reply(id, 3, |b| {
                    b.u32(s.rects().len() as u32).zero(20);
                    write_rects(b, &s)
                })
            }
            _ => return no(minor),
        }
        Ok(())
    }

    // XFIXES
    fn region(&self, id: u32) -> Done<Rc<Region>> {
        match self.res.get(&id) {
            Some(Res::Region(r)) => Ok(r.clone()),
            _ => Err(Fail(EXTENSIONS[3].2, id)),
        }
    }
    fn put_region(&mut self, id: u32, r: Region) -> Done {
        self.region(id)?;
        self.room(r.bytes())?;
        self.res.insert(id, Res::Region(Rc::new(r)));
        Ok(())
    }
    pub fn xfixes(&mut self, id: u32, minor: u8, r: &mut R) -> Done {
        match minor {
            0 => self.reply(id, 0, |w| {
                w.u32(5).u32(0);
            }),
            1 => {
                let mode = r.u8()?;
                r.skip(3)?;
                return self.core(id, 6, mode, r);
            }
            2 => {
                let (w, atom, mask) = (r.u32()?, r.u32()?, r.u32()?);
                self.window(w)?;
                self.atom(atom)?;
                if let Some(c) = self.clients.get_mut(&id) {
                    c.selection_watch.retain(|s| (s.0, s.1) != (w, atom));
                    if mask != 0 {
                        c.selection_watch.push((w, atom, mask))
                    }
                }
            }
            3 => {
                let (w, mask) = (r.u32()?, r.u32()?);
                self.window(w)?;
                if let Some(c) = self.clients.get_mut(&id) {
                    c.cursor_watch.retain(|s| *s != w);
                    if mask != 0 {
                        c.cursor_watch.push(w)
                    }
                }
            }
            4 | 25 => {
                let c = self.current_cursor();
                let (x, y) = self.live_pointer();
                let blank = Rc::new(vec![0]);
                let (mut size, mut hot, mut argb) = ((1, 1), (0, 0), None);
                if let Some(Look::Image {
                    w,
                    h,
                    hx,
                    hy,
                    argb: a,
                }) = c.as_ref().map(|c| &c.look)
                {
                    size = (*w, *h);
                    hot = (*hx, *hy);
                    argb = Some(a.clone())
                }
                let pixels: &[u32] = argb.as_deref().unwrap_or(&blank);
                let (serial, name) = c.map_or((0, 0), |c| (c.serial, c.name));
                let text = self.atoms.name(name).unwrap_or_default().to_vec();
                self.reply(id, 0, |w| {
                    w.i16(x).i16(y).u16(size.0 as u16).u16(size.1 as u16);
                    w.u16(hot.0 as u16).u16(hot.1 as u16).u32(serial);
                    if minor == 25 {
                        w.u32(name).u16(text.len() as u16).u16(0);
                    } else {
                        w.zero(8);
                    }
                    for p in pixels {
                        w.u32(*p);
                    }
                    if minor == 25 {
                        w.bytes(&text);
                    }
                })
            }
            5..=9 => {
                let g = r.u32()?;
                self.new_id(id, g)?;
                let region = match minor {
                    5 => rects(r)?,
                    6 => {
                        let p = self.pixmap(r.u32()?)?;
                        let p = p.borrow();
                        if p.depth != 1 {
                            return Err(Fail(BAD_MATCH, g));
                        }
                        bitmap_region(&p)
                    }
                    7 => {
                        let w = r.u32()?;
                        let kind = r.u8()?;
                        if kind > 2 {
                            return Err(Fail(BAD_VALUE, kind as u32));
                        }
                        let s = self.window(w)?.shape[kind as usize].clone();
                        s.unwrap_or_else(|| Region::rect(self.shape_area(w, kind)))
                    }
                    8 => {
                        let c = self.gc(r.u32()?)?.clip.clone();
                        (*c.ok_or(Fail(BAD_MATCH, g))?).clone()
                    }
                    _ => self.picture_region(r.u32()?)?,
                };
                self.room(region.bytes())?;
                self.res.insert(g, Res::Region(Rc::new(region)));
            }
            10 => {
                let g = r.u32()?;
                self.region(g)?;
                self.free(g)
            }
            11 => {
                let g = r.u32()?;
                let region = rects(r)?;
                self.put_region(g, region)?
            }
            12 => {
                let a = self.region(r.u32()?)?;
                self.put_region(r.u32()?, (*a).clone())?
            }
            13..=15 => {
                let (a, b) = (self.region(r.u32()?)?, self.region(r.u32()?)?);
                let v = match minor {
                    13 => a.or(&b),
                    14 => a.and(&b),
                    _ => a.minus(&b),
                };
                self.put_region(r.u32()?, v)?
            }
            16 => {
                let a = self.region(r.u32()?)?;
                let (x, y, w, h) = r.rect()?;
                let v = Region::rect(Rect::new(x, y, w, h)).minus(&a);
                self.put_region(r.u32()?, v)?
            }
            17 => {
                let g = r.u32()?;
                let (x, y) = (r.i16()?, r.i16()?);
                let v = self.region(g)?.shifted(x, y);
                self.put_region(g, v)?
            }
            18 => {
                let a = self.region(r.u32()?)?.bounds();
                self.put_region(r.u32()?, Region::rect(a))?
            }
            19 => {
                let a = self.region(r.u32()?)?;
                let b = a.bounds();
                self.reply(id, 0, |w| {
                    w.i16(b.x1)
                        .i16(b.y1)
                        .u16(b.w() as u16)
                        .u16(b.h() as u16)
                        .zero(16);
                    write_rects(w, &a)
                })
            }
            20 => {
                let (g, region) = (r.u32()?, r.u32()?);
                let mut gc = (*self.gc(g)?).clone();
                gc.clip = if region == 0 {
                    None
                } else {
                    Some(self.region(region)?)
                };
                (gc.cx, gc.cy) = (r.i16()?, r.i16()?);
                self.res.insert(g, Res::Gc(Rc::new(gc)));
            }
            21 => {
                let w = r.u32()?;
                let kind = r.u8()?;
                r.skip(3)?;
                let (x, y) = (r.i16()?, r.i16()?);
                let g = r.u32()?;
                let region = if g == 0 {
                    None
                } else {
                    Some(self.region(g)?.shifted(x, y))
                };
                self.set_shape(w, kind, 0, region)?
            }
            22 => {
                let (p, g) = (r.u32()?, r.u32()?);
                let (x, y) = (r.i16()?, r.i16()?);
                let region = if g == 0 { None } else { Some(self.region(g)?) };
                self.picture_clip(p, region, x, y)?
            }
            23 => {
                let c = r.u32()?;
                let old = self.cursor(c)?;
                let n = r.size()? as usize;
                r.skip(2)?;
                let name = self.atoms.intern(r.bytes(n)?, false).unwrap_or(0);
                // A known name gives the pointer of this computer, sharp at every scale.
                let look = std::str::from_utf8(self.atoms.name(name).unwrap_or_default())
                    .ok()
                    .and_then(named)
                    .map_or(old.look.clone(), Look::Named);
                let new = Rc::new(Cursor {
                    look,
                    bits: old.bits.clone(),
                    name,
                    serial: old.serial,
                });
                self.room(new.bytes())?;
                self.res.insert(c, Res::Cursor(new));
            }
            24 => {
                let name = self.cursor(r.u32()?)?.name;
                let text = self.atoms.name(name).unwrap_or_default().to_vec();
                self.reply(id, 0, |w| {
                    w.u32(name).u16(text.len() as u16).zero(18).bytes(&text);
                })
            }
            26 => {
                let (from, to) = (self.cursor(r.u32()?)?, self.cursor(r.u32()?)?);
                for w in self.windows.values_mut() {
                    if w.cursor.as_ref().is_some_and(|c| Rc::ptr_eq(c, &to)) {
                        w.cursor = Some(from.clone())
                    }
                }
                self.show_cursor()
            }
            27 => {}
            28 => {
                let a = self.region(r.u32()?)?;
                let to = r.u32()?;
                let m = [r.size()?, r.size()?, r.size()?, r.size()?];
                let list: Vec<Rect> = a
                    .rects()
                    .iter()
                    .map(|q| Rect {
                        x1: q.x1 - m[0],
                        x2: q.x2 + m[1],
                        y1: q.y1 - m[2],
                        y2: q.y2 + m[3],
                    })
                    .collect();
                self.put_region(to, Region::from_rects(&list))?
            }
            29 | 30 => {
                self.window(r.u32()?)?;
                if let Some(c) = self.clients.get_mut(&id) {
                    c.hides = if minor == 29 {
                        c.hides + 1
                    } else {
                        c.hides.saturating_sub(1)
                    }
                }
                self.show_cursor()
            }
            31 | 32 => {}
            _ => return no(minor),
        }
        Ok(())
    }

    // RANDR
    pub fn screen_changed(&mut self) {
        let root = &self.windows[&ROOT];
        let (w, h) = (root.w, root.h);
        let list: Vec<(u32, u32)> = self
            .windows
            .iter()
            .flat_map(|(id, w)| w.randr.iter().map(|(c, m)| (*id, *c, *m)))
            .filter(|(_, _, m)| m & 1 != 0)
            .map(|(id, c, _)| (id, c))
            .collect();
        let (now, conf) = (self.now(), self.config_time);
        let (mw, mh) = (self.mm(w), self.mm(h));
        for (window, c) in list {
            let f = [
                F::L(now),
                F::L(conf),
                F::L(ROOT),
                F::L(window),
                F::S(0),
                F::S(0),
                fx(w),
                fx(h),
                F::S(mw),
                F::S(mh),
            ];
            self.send(c, &Ev::new(EXTENSIONS[5].1, 1, &f))
        }
    }
    pub fn randr(&mut self, id: u32, minor: u8, r: &mut R) -> Done {
        let list = self.monitors.clone();
        let n = list.len() as u32;
        let conf = self.config_time;
        let root = &self.windows[&ROOT];
        let (rw, rh) = (root.w as u16, root.h as u16);
        let name = |i: u32| format!("Signalmast-{}", i + 1);
        let mm = |v: i32| (v as f32 * 25.4 / self.dpi as f32).round() as u32;
        let which = |v: u32, base: u32, error: u8| {
            let i = v.wrapping_sub(base);
            if i < n {
                Ok(i)
            } else {
                Err(Fail(EXTENSIONS[5].2 + error, v))
            }
        };
        match minor {
            0 => self.reply(id, 0, |w| {
                w.u32(1).u32(5);
            }),
            // The screen follows this computer. Asking for another size changes nothing.
            2 => self.reply(id, 3, |w| {
                w.u32(conf).u32(conf).u32(ROOT);
            }),
            7 | 12..=14 | 17..=19 | 24 | 26 | 30 | 34 | 35 => {}
            4 => {
                let (w, mask) = (r.u32()?, r.u16()?);
                let list = &mut self.window_mut(w)?.randr;
                list.retain(|c| c.0 != id);
                if mask != 0 {
                    list.push((id, mask))
                }
            }
            5 => {
                let size = [mm(rw as i32) as u16, mm(rh as i32) as u16];
                self.reply(id, 1, |w| {
                    w.u32(ROOT).u32(conf).u32(conf).u16(1).u16(0).u16(1).u16(60);
                    w.u16(2).u16(0).u16(rw).u16(rh).u16(size[0]).u16(size[1]);
                    w.u16(1).u16(60);
                })
            }
            6 => self.reply(id, 0, |w| {
                w.u16(64).u16(64).u16(16384).u16(16384);
            }),
            8 | 25 => self.reply(id, 0, |w| {
                let names: Vec<String> = list
                    .iter()
                    .map(|m| format!("{}x{}", m.w(), m.h()))
                    .collect();
                let len: usize = names.iter().map(String::len).sum();
                w.u32(conf)
                    .u32(conf)
                    .u16(n as u16)
                    .u16(n as u16)
                    .u16(n as u16);
                w.u16(len as u16).zero(8);
                (0..n).for_each(|i| {
                    w.u32(CRTC + i);
                });
                (0..n).for_each(|i| {
                    w.u32(OUTPUT + i);
                });
                for (i, m) in list.iter().enumerate() {
                    let (mw, mh) = (m.w() as u16, m.h() as u16);
                    w.u32(MODE + i as u32).u16(mw).u16(mh);
                    w.u32(mw as u32 * mh as u32 * 60)
                        .u16(mw)
                        .u16(mw)
                        .u16(mw)
                        .u16(0);
                    w.u16(mh).u16(mh).u16(mh).u16(names[i].len() as u16).u32(0);
                }
                w.bytes(names.concat().as_bytes());
            }),
            9 => {
                let i = which(r.u32()?, OUTPUT, 0)?;
                let m = list[i as usize];
                let (mw, mh) = (mm(m.w()), mm(m.h()));
                self.reply(id, 0, |w| {
                    let name = name(i);
                    w.u32(conf).u32(CRTC + i).u32(mw).u32(mh).u8(0).u8(0);
                    w.u16(1).u16(1).u16(1).u16(0).u16(name.len() as u16);
                    w.u32(CRTC + i).u32(MODE + i).bytes(name.as_bytes());
                })
            }
            10 => self.reply(id, 0, |w| {
                w.u16(0);
            }),
            11 => return Err(Fail(BAD_NAME, 0)),
            15 => self.reply(id, 0, |w| {
                w.u32(0).u32(0).u32(0);
            }),
            20 => {
                let i = which(r.u32()?, CRTC, 1)?;
                let m = list[i as usize];
                self.reply(id, 0, |w| {
                    w.u32(conf)
                        .i16(m.x1)
                        .i16(m.y1)
                        .u16(m.w() as u16)
                        .u16(m.h() as u16);
                    w.u32(MODE + i).u16(1).u16(1).u16(1).u16(1);
                    w.u32(OUTPUT + i).u32(OUTPUT + i);
                })
            }
            21 => self.reply(id, 3, |w| {
                w.u32(conf);
            }),
            22 | 23 => self.reply(id, 0, |w| {
                w.u16(0);
            }),
            27 => self.reply(id, 0, |w| {
                for _ in 0..2 {
                    for v in [1, 0, 0, 0, 1, 0, 0, 0, 1] {
                        w.u32(v << 16);
                    }
                    w.u32(0);
                }
                w.zero(8);
            }),
            28 => self.reply(id, 0, |w| {
                w.u32(conf).zero(24);
            }),
            29 => self.reply(id, 0, |w| {
                w.u32(conf);
            }),
            31 => self.reply(id, 0, |w| {
                w.u32(OUTPUT);
            }),
            32 => self.reply(id, 0, |w| {
                w.u32(conf).u16(0);
            }),
            42 => {
                let names: Vec<u32> = (0..n)
                    .map(|i| {
                        self.atoms
                            .intern(name(i).as_bytes(), false)
                            .unwrap_or(atoms::OUTPUT)
                    })
                    .collect();
                let dpi = self.dpi;
                let mm = |v: i32| (v as f32 * 25.4 / dpi as f32).round() as u32;
                self.reply(id, 0, |w| {
                    w.u32(conf).u32(n).u32(n).zero(12);
                    for (i, m) in list.iter().enumerate() {
                        w.u32(names[i]).u8((i == 0) as u8).u8(1).u16(1);
                        w.i16(m.x1).i16(m.y1).u16(m.w() as u16).u16(m.h() as u16);
                        w.u32(mm(m.w())).u32(mm(m.h())).u32(OUTPUT + i as u32);
                    }
                })
            }
            _ => return no(minor),
        }
        Ok(())
    }
    pub fn xinerama(&mut self, id: u32, minor: u8, r: &mut R) -> Done {
        let list = self.monitors.clone();
        match minor {
            0 => self.reply(id, 0, |w| {
                w.u16(1).u16(1);
            }),
            1 | 2 => {
                let win = r.u32()?;
                self.reply(id, 1, |w| {
                    w.u32(win);
                })
            }
            3 => {
                let (win, screen) = (r.u32()?, r.u32()?);
                let m = list.get(screen as usize).copied().unwrap_or_default();
                self.reply(id, 0, |w| {
                    w.u32(m.w() as u32).u32(m.h() as u32).u32(win).u32(screen);
                })
            }
            4 => self.reply(id, 0, |w| {
                w.u32(1);
            }),
            5 => self.reply(id, 0, |w| {
                w.u32(list.len() as u32).zero(20);
                for m in list {
                    w.i16(m.x1).i16(m.y1).u16(m.w() as u16).u16(m.h() as u16);
                }
            }),
            _ => return no(minor),
        }
        Ok(())
    }

    // SYNC
    fn counter(&self, id: u32) -> Done<i64> {
        match (id, self.res.get(&id)) {
            (_, Some(Res::Counter(v))) => Ok(*v),
            (SERVERTIME, _) => Ok(self.now() as i64),
            (IDLETIME, _) => Ok(self.input.last.elapsed().as_millis() as i64),
            _ => Err(Fail(EXTENSIONS[6].2, id)),
        }
    }
    /// How long to sleep while something waits for a clock.
    pub fn next_alarm(&self) -> Option<Duration> {
        let clock = |c: u32| c == SERVERTIME || c == IDLETIME;
        let waits = |c: &Client| c.waits.iter().flatten().any(|w| clock(w.0));
        let busy = self.alarms > 0
            && self
                .res
                .values()
                .any(|r| matches!(r, Res::Alarm(a) if a.state == 0 && clock(a.counter)));
        (busy || self.clients.values().any(waits)).then_some(Duration::from_millis(50))
    }
    pub fn check_time(&mut self) {
        let old = self.clock;
        self.clock = (
            self.now() as i64,
            self.input.last.elapsed().as_millis() as i64,
        );
        self.counted(SERVERTIME, old.0, self.clock.0);
        self.counted(IDLETIME, old.1, self.clock.1)
    }
    pub fn counter_gone(&mut self, id: u32) {
        let mut done = vec![];
        for (n, r) in &mut self.res {
            if let Res::Alarm(a) = r {
                if a.counter == id {
                    a.counter = 0;
                    a.state = 1;
                    done.push(*n)
                }
            }
        }
        let all: Vec<u32> = self.clients.keys().copied().collect();
        for c in all {
            let Some(client) = self.clients.get_mut(&c) else {
                continue;
            };
            if client.waits.iter().flatten().any(|w| w.0 == id) {
                client.waits = None;
                self.resume(c)
            }
        }
    }
    fn set_counter(&mut self, id: u32, v: i64) -> Done {
        match self.res.get_mut(&id) {
            Some(Res::Counter(c)) => {
                let old = std::mem::replace(c, v);
                self.counted(id, old, v);
                Ok(())
            }
            _ if matches!(id, SERVERTIME | IDLETIME) => Err(Fail(BAD_ACCESS, id)),
            _ => Err(Fail(EXTENSIONS[6].2, id)),
        }
    }
    /// A counter went from `old` to `new`.
    fn counted(&mut self, id: u32, old: i64, new: i64) {
        let hit = |test: u32, value: i64| match test {
            0 => old < value && new >= value,
            1 => old > value && new <= value,
            2 => new >= value,
            _ => new <= value,
        };
        let mut events = vec![];
        if self.alarms > 0 {
            for (n, r) in &mut self.res {
                let Res::Alarm(a) = r else { continue };
                if a.counter != id || a.state != 0 || !hit(a.test, a.value) {
                    continue;
                }
                let value = a.value;
                if a.delta == 0 {
                    if a.test >= 2 {
                        a.state = 1
                    }
                } else {
                    // The next value that is not reached yet.
                    let steps = (new.saturating_sub(a.value) / a.delta)
                        .saturating_add(1)
                        .max(1);
                    a.value = a.value.saturating_add(a.delta.saturating_mul(steps))
                }
                if a.events {
                    events.push((*n, value, a.state, a.watch.clone()))
                }
            }
        }
        for (n, value, state, watch) in events {
            self.alarm_event(n, new, value, state, watch)
        }
        let ready: Vec<u32> = self
            .clients
            .iter()
            .filter(|(_, c)| c.waits.iter().flatten().any(|w| w.0 == id && hit(w.2, w.1)))
            .map(|c| *c.0)
            .collect();
        for c in ready {
            if let Some(c) = self.clients.get_mut(&c) {
                c.waits = None
            }
            self.resume(c)
        }
    }
    fn alarm_event(&mut self, id: u32, now: i64, value: i64, state: u8, to: Vec<u32>) {
        let part = |v: i64| [F::L((v >> 32) as u32), F::L(v as u32)];
        let mut f = vec![F::L(id)];
        f.extend(part(now));
        f.extend(part(value));
        f.extend([F::L(self.now()), F::B(state)]);
        let e = Ev::new(EXTENSIONS[6].1 + 1, 1, &f);
        for c in to {
            self.send(c, &e)
        }
    }
    fn alarm_values(&mut self, a: &mut Alarm, r: &mut R) -> Done {
        let values = r.u32()?;
        let mut relative = false;
        for bit in 0..6 {
            if values & (1 << bit) == 0 {
                continue;
            }
            match bit {
                0 => {
                    a.counter = r.u32()?;
                    if a.counter != 0 {
                        self.counter(a.counter)?;
                    }
                }
                1 => relative = r.u32()? == 1,
                2 => a.value = long(r)?,
                3 => a.test = r.u32()?.min(3),
                4 => a.delta = long(r)?,
                _ => a.events = r.u32()? != 0,
            }
        }
        if relative && a.counter != 0 {
            a.value = a.value.saturating_add(self.counter(a.counter)?)
        }
        a.state = if a.counter == 0 { 1 } else { 0 };
        Ok(())
    }
    pub fn sync(&mut self, id: u32, minor: u8, r: &mut R) -> Done {
        match minor {
            0 => self.reply(id, 0, |w| {
                w.u8(3).u8(1);
            }),
            1 => self.reply(id, 0, |w| {
                w.u32(2).zero(20);
                for (c, name) in [(SERVERTIME, "SERVERTIME"), (IDLETIME, "IDLETIME")] {
                    let start = w.b.len();
                    w.u32(c)
                        .u32(0)
                        .u32(4)
                        .u16(name.len() as u16)
                        .bytes(name.as_bytes());
                    let n = pad(w.b.len() - start);
                    w.zero(n);
                }
            }),
            2 => {
                let c = r.u32()?;
                self.new_id(id, c)?;
                let v = long(r)?;
                self.res.insert(c, Res::Counter(v));
            }
            3 => {
                let c = r.u32()?;
                let v = long(r)?;
                self.set_counter(c, v)?
            }
            4 => {
                let c = r.u32()?;
                let v = self.counter(c)?.saturating_add(long(r)?);
                self.set_counter(c, v)?
            }
            5 => {
                let v = self.counter(r.u32()?)?;
                self.reply(id, 0, |w| {
                    w.u64(v);
                })
            }
            6 => {
                let c = r.u32()?;
                match self.res.get(&c) {
                    Some(Res::Counter(_)) => self.free(c),
                    _ => return Err(Fail(EXTENSIONS[6].2, c)),
                }
            }
            7 => {
                let mut waits = vec![];
                let mut ready = false;
                while r.left() >= 28 {
                    let c = r.u32()?;
                    let relative = r.u32()? == 1;
                    let mut v = long(r)?;
                    let test = r.u32()?;
                    long(r)?;
                    let now = self.counter(c)?;
                    if relative {
                        v = v.saturating_add(now)
                    }
                    ready |= match test {
                        2 => now >= v,
                        3 => now <= v,
                        _ => false,
                    };
                    waits.push((c, v, test))
                }
                if waits.is_empty() {
                    return Err(Fail(BAD_VALUE, 0));
                }
                self.clock = (
                    self.now() as i64,
                    self.input.last.elapsed().as_millis() as i64,
                );
                if let (false, Some(c)) = (ready, self.clients.get_mut(&id)) {
                    c.waits = Some(waits)
                }
            }
            8 => {
                let a = r.u32()?;
                self.new_id(id, a)?;
                let mut alarm = Alarm {
                    counter: 0,
                    value: 0,
                    test: 2,
                    delta: 1,
                    events: true,
                    state: 1,
                    watch: vec![id],
                };
                self.alarm_values(&mut alarm, r)?;
                self.alarms += 1;
                self.check_alarm(a, alarm)?
            }
            9 => {
                let a = r.u32()?;
                let mut alarm = self.alarm(a)?;
                self.alarm_values(&mut alarm, r)?;
                self.check_alarm(a, alarm)?
            }
            10 => {
                let a = self.alarm(r.u32()?)?;
                self.reply(id, 0, |w| {
                    w.u32(a.counter)
                        .u32(0)
                        .u64(a.value)
                        .u32(a.test)
                        .u64(a.delta);
                    w.u8(a.events as u8).u8(a.state).u16(0);
                })
            }
            11 => {
                let a = r.u32()?;
                let old = self.alarm(a)?;
                self.free(a);
                self.alarm_event(a, 0, old.value, 2, old.watch)
            }
            12 => {}
            13 => self.reply(id, 0, |w| {
                w.u32(0);
            }),
            14 => {
                let _draw = r.u32()?;
                let f = r.u32()?;
                self.new_id(id, f)?;
                let on = r.u8()? != 0;
                self.res.insert(f, Res::Fence(on));
            }
            15..=18 => {
                let f = r.u32()?;
                let Some(Res::Fence(on)) = self.res.get_mut(&f) else {
                    return Err(Fail(EXTENSIONS[6].2 + 2, f));
                };
                match minor {
                    16 => *on = false,
                    18 => {
                        let on = *on;
                        self.reply(id, 0, |w| {
                            w.u8(on as u8);
                        })
                    }
                    _ => {
                        *on = true;
                        if minor == 17 {
                            self.free(f)
                        }
                        let all: Vec<u32> = self.clients.keys().copied().collect();
                        for c in all {
                            let Some(client) = self.clients.get_mut(&c) else {
                                continue;
                            };
                            if client.fences.contains(&f) {
                                client.fences.clear();
                                self.resume(c)
                            }
                        }
                    }
                }
            }
            19 => {
                let mut list = vec![];
                while r.left() >= 4 {
                    let f = r.u32()?;
                    match self.res.get(&f) {
                        Some(Res::Fence(true)) => return Ok(()),
                        Some(Res::Fence(_)) => list.push(f),
                        _ => return Err(Fail(EXTENSIONS[6].2 + 2, f)),
                    }
                }
                if let Some(c) = self.clients.get_mut(&id) {
                    c.fences = list
                }
            }
            _ => return no(minor),
        }
        Ok(())
    }
    fn alarm(&self, id: u32) -> Done<Alarm> {
        match self.res.get(&id) {
            Some(Res::Alarm(a)) => Ok(a.clone()),
            _ => Err(Fail(EXTENSIONS[6].2 + 1, id)),
        }
    }
    /// Store an alarm. It rings at once when its counter is already there.
    fn check_alarm(&mut self, id: u32, a: Alarm) -> Done {
        let counter = a.counter;
        self.res.insert(id, Res::Alarm(a));
        if counter != 0 {
            let now = self.counter(counter)?;
            self.counted(counter, now, now)
        }
        self.clock = (
            self.now() as i64,
            self.input.last.elapsed().as_millis() as i64,
        );
        Ok(())
    }

    // DAMAGE
    pub fn damage(&mut self, id: u32, minor: u8, r: &mut R) -> Done {
        let bad = EXTENSIONS[7].2;
        match minor {
            0 => self.reply(id, 0, |w| {
                w.u32(1).u32(1);
            }),
            1 => {
                let d = r.u32()?;
                self.new_id(id, d)?;
                let draw = r.u32()?;
                let level = r.u8()?;
                if !self.windows.contains_key(&draw) {
                    self.pixmap(draw).map_err(|_| Fail(BAD_DRAWABLE, draw))?;
                }
                if level > 3 || self.damages.len() >= 2000 {
                    return Err(Fail(BAD_VALUE, level as u32));
                }
                self.res.insert(
                    d,
                    Res::Damage(Damage {
                        draw,
                        level,
                        area: Default::default(),
                    }),
                );
                self.damages.push(d);
                // What is there already counts as new.
                if let Some(w) = self.windows.get(&draw).filter(|w| w.viewable) {
                    let r = Region::rect(Rect::new(0, 0, w.w, w.h));
                    self.damaged(draw, &r)
                }
            }
            2 => {
                let d = r.u32()?;
                match self.res.get(&d) {
                    Some(Res::Damage(_)) => self.free(d),
                    _ => return Err(Fail(bad, d)),
                }
            }
            3 => {
                let (d, repair, parts) = (r.u32()?, r.u32()?, r.u32()?);
                let repair = if repair == 0 {
                    None
                } else {
                    Some(self.region(repair)?)
                };
                let Some(Res::Damage(x)) = self.res.get_mut(&d) else {
                    return Err(Fail(bad, d));
                };
                let old = std::mem::take(&mut x.area);
                let done = match &repair {
                    None => old.clone(),
                    Some(q) => old.and(q),
                };
                x.area = old.minus(&done);
                let (draw, level, left) = (x.draw, x.level, x.area.clone());
                if parts != 0 {
                    self.put_region(parts, done)?
                }
                if !left.empty() {
                    self.damage_event(d, draw, level, &[left.bounds()])
                }
            }
            4 => {
                let (d, g) = (r.u32()?, r.u32()?);
                let g = self.region(g)?;
                self.damaged(d, &g)
            }
            _ => return no(minor),
        }
        Ok(())
    }
    /// Something was drawn in `part` of a window or pixmap.
    pub fn damaged(&mut self, draw: u32, part: &Region) {
        if part.empty() {
            return;
        }
        for d in self.damages.clone() {
            let Some(Res::Damage(x)) = self.res.get(&d) else {
                continue;
            };
            let (to, level) = (x.draw, x.level);
            let moved;
            let part = if to == draw {
                part
            } else if self.windows.contains_key(&draw) && self.inside(draw, to) {
                let (a, b) = (self.root_xy(draw), self.root_xy(to));
                let w = &self.windows[&to];
                moved = part
                    .shifted(a.0 - b.0, a.1 - b.1)
                    .and_rect(&Rect::new(0, 0, w.w, w.h));
                &moved
            } else {
                continue;
            };
            let Some(Res::Damage(x)) = self.res.get_mut(&d) else {
                continue;
            };
            let old = x.area.bounds();
            let was = x.area.empty();
            let new = part.minus(&x.area);
            x.area = x.area.or(part);
            if x.area.rects().len() > 1000 {
                x.area = Region::rect(x.area.bounds())
            }
            let now = x.area.bounds();
            match level {
                0 => self.damage_event(d, to, level, part.rects()),
                1 if !new.empty() => self.damage_event(d, to, level, new.rects()),
                2 if old != now => self.damage_event(d, to, level, &[now]),
                3 if was => self.damage_event(d, to, level, &[now]),
                _ => {}
            }
        }
    }
    fn damage_event(&mut self, id: u32, draw: u32, level: u8, list: &[Rect]) {
        let (x, y, w, h) = match self.windows.get(&draw) {
            Some(w) => (w.x, w.y, w.w, w.h),
            None => match self.res.get(&draw) {
                Some(Res::Pixmap(p)) => (0, 0, p.borrow().w, p.borrow().h),
                _ => return,
            },
        };
        let time = self.now();
        let one = [list.iter().fold(Rect::default(), |a, b| a.around(b))];
        let list = if list.len() > 100 { &one } else { list };
        for (i, a) in list.iter().enumerate() {
            let more = if i + 1 < list.len() { 0x80 } else { 0 };
            let f = [
                F::L(draw),
                F::L(id),
                F::L(time),
                fx(a.x1),
                fx(a.y1),
                fx(a.w()),
                fx(a.h()),
                fx(x),
                fx(y),
                fx(w),
                fx(h),
            ];
            self.send(id >> 21, &Ev::new(EXTENSIONS[7].1, level | more, &f))
        }
    }
    pub fn damage_gone(&mut self, draw: u32) {
        let gone: Vec<u32> = self
            .damages
            .iter()
            .copied()
            .filter(|d| matches!(self.res.get(d), Some(Res::Damage(x)) if x.draw == draw))
            .collect();
        for d in gone {
            self.free(d)
        }
    }
}
fn write_rects(w: &mut W, r: &Region) {
    for q in r.rects() {
        w.i16(q.x1).i16(q.y1).u16(q.w() as u16).u16(q.h() as u16);
    }
}
/// The shape in the X cursor font for a name from a cursor theme.
fn named(name: &str) -> Option<u8> {
    Some(match name {
        "default" | "left_ptr" | "arrow" => 68,
        "text" | "xterm" | "ibeam" => 152,
        "pointer" | "hand" | "hand1" | "hand2" | "pointing_hand" => 60,
        "wait" | "watch" => 150,
        "progress" | "left_ptr_watch" => 150,
        "crosshair" | "cross" | "tcross" => 34,
        "ew-resize" | "col-resize" | "sb_h_double_arrow" | "h_double_arrow" => 108,
        "ns-resize" | "row-resize" | "sb_v_double_arrow" | "v_double_arrow" => 116,
        "e-resize" | "right_side" => 96,
        "w-resize" | "left_side" => 70,
        "n-resize" | "top_side" => 138,
        "s-resize" | "bottom_side" => 16,
        "nw-resize" | "top_left_corner" => 134,
        "ne-resize" | "top_right_corner" => 136,
        "sw-resize" | "bottom_left_corner" => 12,
        "se-resize" | "bottom_right_corner" => 14,
        "nwse-resize" => 14,
        "nesw-resize" => 12,
        "move" | "fleur" | "all-scroll" | "grabbing" | "grab" => 52,
        "help" | "question_arrow" => 92,
        "not-allowed" | "no-drop" | "crossed_circle" => 0,
        _ => return None,
    })
}
