//! XInput 2: newer toolkits read the pointer and keyboard with it. There is one of each.
use super::{atoms, input::What, model::*, server::*, wire::*};

const MAJOR: u8 = 138;
/// Whether a selection for this device number includes the pointer or keyboard.
pub fn fits(device: u16, key: bool) -> bool {
    matches!(device, 0 | 1) || device == if key { 3 } else { 2 }
}
fn fp(v: i32) -> F {
    F::L((v << 16) as u32)
}

impl Server {
    pub fn xi_mask(&self, window: u32, client: u32, device: u16) -> u32 {
        self.windows.get(&window).map_or(0, |w| {
            w.xi.iter()
                .filter(|(c, d, _)| *c == client && fits(*d, device == 3))
                .fold(0, |a, m| a | m.2)
        })
    }
    fn xi_state(&self) -> Vec<F> {
        let i = &self.input;
        let mut f = [i.base, i.latched, i.locked, i.mods() as u8]
            .map(|m| F::L(m as u32))
            .to_vec();
        f.push(F::L(0));
        f
    }
    pub fn xi_device(
        &self,
        what: What,
        window: u32,
        child: u32,
        (x, y): (i32, i32),
        repeat: bool,
    ) -> Ev {
        let key = what.code < 4;
        let p = &self.input.pointer;
        let (device, source) = if key { (3, 5) } else { (2, 4) };
        let mut f = vec![
            F::L(0),
            F::S(what.code as u16),
            F::S(device),
            F::L(what.time),
            F::L(what.detail as u32),
            F::L(ROOT),
            F::L(window),
            F::L(child),
            fp(p.x),
            fp(p.y),
            fp(x),
            fp(y),
            F::S(1),
            F::S(if what.code == 6 { 1 } else { 0 }),
            F::S(source),
            F::S(0),
            F::L(if repeat && what.code == 2 { 0x10000 } else { 0 }),
        ];
        f.extend(self.xi_state());
        f.push(F::L(self.pressed_before(what)));
        if what.code == 6 {
            f.push(F::L(3));
            for v in [p.x, p.y] {
                f.extend([F::L(v as u32), F::L(0)])
            }
        }
        Ev::new(35, MAJOR, &f)
    }
    /// Events carry the buttons from before the event.
    fn pressed_before(&self, what: What) -> u32 {
        let bit = 1u32 << (what.detail & 31);
        match what.code {
            4 => self.input.pressed & !bit,
            5 => self.input.pressed | bit,
            _ => self.input.pressed,
        }
    }
    #[allow(clippy::too_many_arguments)]
    pub fn xi_crossing(
        &self,
        code: u16,
        window: u32,
        child: u32,
        detail: u8,
        mode: u8,
        (x, y): (i32, i32),
        focus: bool,
    ) -> Ev {
        let p = &self.input.pointer;
        let (device, source) = if code > 8 { (3, 5) } else { (2, 4) };
        let mut f = vec![
            F::L(0),
            F::S(code),
            F::S(device),
            F::L(self.now()),
            F::S(source),
            F::B(mode),
            F::B(detail),
            F::L(ROOT),
            F::L(window),
            F::L(child),
            fp(p.x),
            fp(p.y),
            fp(x),
            fp(y),
            F::B(1),
            F::B(focus as u8),
            F::S(1),
        ];
        f.extend(self.xi_state());
        f.push(F::L(self.input.pressed));
        Ev::new(35, MAJOR, &f)
    }
    /// Raw events go to programs that asked for them on the root window.
    pub fn raw(&mut self, code: u8, detail: u32, moved: Option<(i32, i32)>) {
        let key = code < 15;
        let to: Vec<u32> = self.windows[&ROOT]
            .xi
            .iter()
            .filter(|(_, d, m)| m & (1 << code) != 0 && fits(*d, key))
            .map(|m| m.0)
            .collect();
        if to.is_empty() {
            return;
        }
        let mut f = vec![
            F::L(0),
            F::S(code as u16),
            F::S(if key { 3 } else { 2 }),
            F::L(self.now()),
            F::L(detail),
            F::S(if key { 5 } else { 4 }),
            F::S(moved.is_some() as u16),
            F::L(0),
            F::L(0),
        ];
        if let Some((x, y)) = moved {
            f.push(F::L(3));
            for v in [x, y, x, y] {
                f.extend([F::L(v as u32), F::L(0)])
            }
        }
        let e = Ev::new(35, MAJOR, &f);
        for c in to {
            self.send(c, &e)
        }
    }

    pub fn xinput(&mut self, id: u32, minor: u8, r: &mut R) -> Done {
        let now = self.now();
        let when = |t: u32| if t == 0 { now } else { t };
        match minor {
            1 => self.reply(id, 1, |w| {
                w.u16(2).u16(2).u8(1);
            }),
            2 => self.reply(id, 2, |w| {
                w.u8(0);
            }),
            40 => {
                let window = r.u32()?;
                self.window(window)?;
                let (x, y, child) = self.where_in(window);
                let (rx, ry) = self.live_pointer();
                let i = &self.input;
                let mods = [i.base, i.latched, i.locked, i.mods() as u8];
                let pressed = i.pressed;
                self.reply(id, 0, |w| {
                    w.u32(ROOT).u32(child);
                    for v in [rx, ry, x, y] {
                        w.u32((v << 16) as u32);
                    }
                    w.u8(1).u8(0).u16(1);
                    for m in mods {
                        w.u32(m as u32);
                    }
                    w.u32(0).u32(pressed);
                })
            }
            41 => {
                let (from, to) = (r.u32()?, r.u32()?);
                let mut v = [0; 4];
                for v in &mut v[..2] {
                    *v = r.i32()? >> 16
                }
                let size = (r.u16()?, r.u16()?);
                for v in &mut v[2..] {
                    *v = r.i32()? >> 16
                }
                let mut b = W {
                    b: vec![],
                    big: r.big,
                };
                b.u32(from)
                    .u32(to)
                    .i16(v[0])
                    .i16(v[1])
                    .u16(size.0)
                    .u16(size.1);
                b.i16(v[2]).i16(v[3]);
                let mut r = R::new(&b.b, r.big);
                return self.pointer_request(id, 41, 0, &mut r);
            }
            42 => {
                let (window, cursor) = (r.u32()?, r.u32()?);
                let cursor = if cursor == 0 {
                    None
                } else {
                    Some(self.cursor(cursor)?)
                };
                self.window_mut(window)?.cursor = cursor;
                self.show_cursor()
            }
            // One pointer and one keyboard stay as they are.
            43 | 44 | 57 | 58 | 61 => {}
            45 => self.reply(id, 0, |w| {
                w.u8(1).u8(0).u16(2);
            }),
            46 => {
                let window = r.u32()?;
                self.window(window)?;
                let n = r.u16()?;
                r.skip(2)?;
                for _ in 0..n {
                    let (device, len) = (r.u16()?, r.u16()? as usize);
                    let b = r.bytes(len * 4)?;
                    let mut m = 0;
                    for (i, b) in b.iter().take(4).enumerate() {
                        m |= (*b as u32) << (8 * i)
                    }
                    if device > 5 {
                        return Err(Fail(EXTENSIONS[10].2, device as u32));
                    }
                    let w = self.window_mut(window)?;
                    w.xi.retain(|x| (x.0, x.1) != (id, device));
                    if m != 0 {
                        w.xi.push((id, device, m))
                    }
                }
            }
            47 => {
                let (major, minor) = (r.u16()?, r.u16()?);
                let v = (major, minor).min((2, 2));
                if v.0 < 2 {
                    return Err(Fail(BAD_VALUE, major as u32));
                }
                self.reply(id, 0, |w| {
                    w.u16(v.0).u16(v.1);
                })
            }
            48 => {
                let device = r.u16()?;
                if device > 5 {
                    return Err(Fail(EXTENSIONS[10].2, device as u32));
                }
                self.devices(id, device)
            }
            49 => {
                let (w, t) = (r.u32()?, r.u32()?);
                let mut b = W {
                    b: vec![],
                    big: r.big,
                };
                b.u32(w).u32(t);
                let mut r = R::new(&b.b, r.big);
                return self.pointer_request(id, 42, 2, &mut r);
            }
            50 => {
                let f = self.input.focus;
                self.reply(id, 0, |w| {
                    w.u32(f);
                })
            }
            51 => {
                let window = r.u32()?;
                let time = when(r.u32()?);
                let cursor = r.u32()?;
                let device = r.u16()?;
                let (mode, paired, owner) = (r.u8()?, r.u8()?, r.u8()?);
                r.skip(1)?;
                let mask = grab_mask(r)?;
                let cursor = if cursor == 0 {
                    None
                } else {
                    Some(self.cursor(cursor)?)
                };
                let g = Grab {
                    client: id,
                    window,
                    owner_events: owner != 0,
                    mask: 0,
                    cursor,
                    time,
                    passive: false,
                    implicit: false,
                    key: 0,
                    xi: Some(mask),
                };
                let status = if matches!(device, 3 | 5) {
                    self.grab_keys(g, paired == 0, mode == 0)?
                } else {
                    self.grab_pointer(g, mode == 0, paired == 0)?
                };
                self.reply(id, 0, |w| {
                    w.u8(status);
                })
            }
            52 => {
                let _time = r.u32()?;
                let device = r.u16()?;
                let mine = |g: &Option<Grab>| g.as_ref().is_some_and(|g| g.client == id);
                if matches!(device, 3 | 5) {
                    if mine(&self.input.key_grab) {
                        self.end_key_grab()
                    }
                } else if mine(&self.input.pointer_grab) {
                    self.end_pointer_grab()
                }
            }
            53 => {
                let _time = r.u32()?;
                let device = r.u16()?;
                let mode = r.u8()?;
                let key = matches!(device, 3 | 5);
                let core = match (mode, key) {
                    (0, false) => 0,
                    (0, true) => 3,
                    (1, false) => 1,
                    (1, true) => 4,
                    (2, false) => 2,
                    (2, true) => 5,
                    (3, false) => 3,
                    (3, true) => 0,
                    (4, _) => 6,
                    (5, _) => 7,
                    _ => return Ok(()),
                };
                self.allow(id, core)
            }
            54 | 55 => {
                let (mut window, mut cursor, mut detail) = (0, 0, 0);
                if minor == 54 {
                    let _time = r.u32()?;
                    window = r.u32()?;
                    cursor = r.u32()?;
                    detail = r.u32()?
                } else {
                    window += r.u32()?;
                    detail += r.u32()?
                }
                let device = r.u16()?;
                let n = r.u16()?;
                let (mut mask_len, mut kind, mut mode, mut paired, mut owner) = (0, 0, 1, 1, 0);
                if minor == 54 {
                    mask_len = r.u16()? as usize;
                    kind = r.u8()?;
                    mode = r.u8()?;
                    paired = r.u8()?;
                    owner = r.u8()?;
                    r.skip(2)?
                } else {
                    kind += r.u8()?;
                    r.skip(3)?
                }
                self.window(window)?;
                let b = r.bytes(mask_len * 4)?;
                let mask = b
                    .iter()
                    .take(4)
                    .enumerate()
                    .fold(0, |a, (i, b)| a | (*b as u32) << (8 * i));
                let cursor = if cursor == 0 {
                    None
                } else {
                    Some(self.cursor(cursor)?)
                };
                let key = kind == 1;
                let mut failed = vec![];
                for _ in 0..n {
                    let mods = r.u32()?;
                    let m = if mods >> 31 != 0 {
                        ANY_MOD
                    } else {
                        mods as u16
                    };
                    if kind > 1 || detail > 255 {
                        failed.push((mods, 1));
                    } else if minor == 55 {
                        self.drop_passive(id, window, detail as u8, m, key)
                    } else {
                        let p = Passive {
                            client: id,
                            window,
                            detail: detail as u8,
                            mods: m,
                            key: key || matches!(device, 3 | 5),
                            owner_events: owner != 0,
                            mask: 0,
                            sync_pointer: if key { paired == 0 } else { mode == 0 },
                            sync_keys: if key { mode == 0 } else { paired == 0 },
                            cursor: cursor.clone(),
                            xi: Some(mask),
                        };
                        if self.add_passive(p).is_err() {
                            failed.push((mods, 1))
                        }
                    }
                }
                if minor == 54 {
                    self.reply(id, 0, |w| {
                        w.u16(failed.len() as u16).zero(22);
                        for (m, s) in failed {
                            w.u32(m).u8(s).zero(3);
                        }
                    })
                }
            }
            56 => self.reply(id, 0, |w| {
                w.u16(0);
            }),
            59 => self.reply(id, 0, |w| {
                w.u32(0).u32(0).u32(0).u8(0);
            }),
            60 => {
                let window = r.u32()?;
                let list: Vec<_> = self
                    .window(window)?
                    .xi
                    .iter()
                    .filter(|m| m.0 == id)
                    .copied()
                    .collect();
                self.reply(id, 0, |w| {
                    w.u16(list.len() as u16).zero(22);
                    for (_, d, m) in list {
                        w.u16(d).u16(1).bytes(&m.to_le_bytes());
                    }
                })
            }
            _ => return Err(Fail(BAD_REQUEST, 0)),
        }
        Ok(())
    }
    fn devices(&mut self, id: u32, which: u16) {
        let all: [(u16, u16, u16, &str); 4] = [
            (2, 1, 3, "Virtual core pointer"),
            (3, 2, 2, "Virtual core keyboard"),
            (4, 3, 2, "Signalmast pointer"),
            (5, 4, 3, "Signalmast keyboard"),
        ];
        let list: Vec<_> = all
            .into_iter()
            .filter(|d| match which {
                0 => true,
                1 => d.0 < 4,
                n => d.0 == n,
            })
            .collect();
        let p = &self.input.pointer;
        let (x, y) = (p.x, p.y);
        self.reply(id, 0, |w| {
            w.u16(list.len() as u16).zero(22);
            for (device, kind, with, name) in list {
                let key = device % 2 == 1;
                let source = if key { 5 } else { 4 };
                w.u16(device)
                    .u16(kind)
                    .u16(with)
                    .u16(if key { 1 } else { 3 });
                w.u16(name.len() as u16).u8(1).u8(0).padded(name.as_bytes());
                if key {
                    w.u16(0).u16(2 + 248).u16(source).u16(248);
                    for k in 8..=255 {
                        w.u32(k);
                    }
                    continue;
                }
                w.u16(1).u16(2 + 1 + 7).u16(source).u16(7).u32(0);
                w.zero(28);
                for (i, label, v) in [(0, atoms::REL_X, x), (1, atoms::REL_Y, y)] {
                    w.u16(2).u16(11).u16(source).u16(i).u32(label);
                    w.u32(!0).u32(0).u32(!0).u32(0).u32(v as u32).u32(0);
                    w.u32(1).u8(0).zero(3);
                }
            }
        })
    }
}
fn grab_mask(r: &mut R) -> Done<u32> {
    let len = r.u16()? as usize;
    let b = r.bytes(len * 4)?;
    Ok(b.iter()
        .take(4)
        .enumerate()
        .fold(0, |a, (i, b)| a | (*b as u32) << (8 * i)))
}
