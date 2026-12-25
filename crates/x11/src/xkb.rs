//! XKEYBOARD: describes the keyboard to newer programs. The map cannot be changed with it.
use super::{keymap::Keymap, server::*, wire::*};

/// What a program wants to hear about the keyboard.
#[derive(Default, Clone)]
pub struct Watch {
    pub state: u16,
    pub map: bool,
    pub keyboard: bool,
    /// The program recognizes repeated keys itself.
    pub no_release: bool,
}
const TYPES: [(&str, &[&str]); 6] = [
    ("ONE_LEVEL", &["Any"]),
    ("TWO_LEVEL", &["Base", "Shift"]),
    ("ALPHABETIC", &["Base", "Caps"]),
    ("KEYPAD", &["Base", "Number"]),
    ("FOUR_LEVEL", &["Base", "Shift", "AltGr", "Shift AltGr"]),
    (
        "FOUR_LEVEL_SEMIALPHABETIC",
        &["Base", "Shift", "AltGr", "Shift AltGr"],
    ),
];
/// Virtual modifiers and the real ones they use.
const VMODS: [(&str, u8); 5] = [
    ("NumLock", 16),
    ("LevelThree", 128),
    ("Alt", 8),
    ("Super", 64),
    ("Meta", 8),
];
const LEDS: [&str; 3] = ["Caps Lock", "Num Lock", "Scroll Lock"];
/// Names of the first keys, as Linux keyboards use them.
const NAMES: &str = "ESC AE01 AE02 AE03 AE04 AE05 AE06 AE07 AE08 AE09 AE10 AE11 AE12 BKSP TAB \
AD01 AD02 AD03 AD04 AD05 AD06 AD07 AD08 AD09 AD10 AD11 AD12 RTRN LCTL AC01 AC02 AC03 AC04 AC05 \
AC06 AC07 AC08 AC09 AC10 AC11 TLDE LFSH BKSL AB01 AB02 AB03 AB04 AB05 AB06 AB07 AB08 AB09 AB10 \
RTSH KPMU LALT SPCE CAPS FK01 FK02 FK03 FK04 FK05 FK06 FK07 FK08 FK09 FK10 NMLK SCLK KP7 KP8 KP9 \
KPSU KP4 KP5 KP6 KPAD KP1 KP2 KP3 KP0 KPDL LVL3 ZEHA LSGT FK11 FK12 AB11 KATA HIRA HENK HKTG MUHE \
JPCM KPEN RCTL KPDV PRSC RALT LNFD HOME UP PGUP LEFT RGHT END DOWN PGDN INS DELE I120 MUTE VOL- \
VOL+ POWR KPEQ I126 PAUS I128 I129 HNGL HJCV AE13 LWIN RWIN COMP";

fn kind(k: &Keymap, code: u8) -> usize {
    let s = &k.syms[code as usize];
    let upper = |a: u32, b: u32| {
        let (Some(x), Some(y)) = (letter(a), letter(b)) else {
            return false;
        };
        x != y && x.to_uppercase().eq([y])
    };
    if k.keypad(code) {
        3
    } else if s[2] != 0 || s[3] != 0 {
        if upper(s[0], s[1]) {
            5
        } else {
            4
        }
    } else if upper(s[0], s[1]) {
        2
    } else if s[1] != 0 && s[1] != s[0] {
        1
    } else {
        0
    }
}
fn letter(sym: u32) -> Option<char> {
    match sym {
        0x20..=0x7e | 0xa0..=0xff => char::from_u32(sym),
        s if s >> 24 == 1 => char::from_u32(s & 0xff_ffff),
        _ => None,
    }
}
/// Rows of a key type: real modifiers, virtual modifiers and level.
fn rows(t: usize) -> &'static [(u8, u16, u8)] {
    match t {
        0 => &[],
        1 => &[(1, 0, 1)],
        2 => &[(1, 0, 1), (2, 0, 1)],
        3 => &[(1, 0, 1), (0, 1, 1)],
        4 => &[(1, 0, 1), (0, 2, 2), (1, 2, 3)],
        _ => &[
            (1, 0, 1),
            (2, 0, 1),
            (0, 2, 2),
            (1, 2, 3),
            (2, 2, 2),
            (3, 2, 3),
        ],
    }
}
fn real(v: u16) -> u8 {
    (0..5)
        .filter(|i| v & (1 << i) != 0)
        .fold(0, |a, i| a | VMODS[i].1)
}

impl Server {
    fn xkb_atom(&mut self, name: &str) -> u32 {
        self.atoms.intern(name.as_bytes(), false).unwrap_or(0)
    }
    pub fn xkb(&mut self, id: u32, minor: u8, r: &mut R) -> Done {
        match minor {
            0 => self.reply(id, 1, |w| {
                w.u16(1).u16(0);
            }),
            1 => {
                r.skip(2)?;
                let (which, clear, all) = (r.u16()?, r.u16()?, r.u16()?);
                let (map_mask, map) = (r.u16()?, r.u16()?);
                let mut watch = match self.clients.get(&id) {
                    Some(c) => c.xkb.clone(),
                    None => return Ok(()),
                };
                if which & 2 != 0 {
                    if clear & 2 != 0 {
                        watch.map = false
                    } else if all & 2 != 0 || map_mask != 0 {
                        watch.map = all & 2 != 0 || map & map_mask != 0
                    }
                }
                for bit in [0, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11] {
                    if which & (1 << bit) == 0 {
                        continue;
                    }
                    let (on, off) = (all & (1 << bit) != 0, clear & (1 << bit) != 0);
                    let mut value = if on { 0xffff } else { 0 };
                    let mut affect = 0xffff;
                    if !on && !off {
                        (affect, value) = match bit {
                            3..=5 => (r.u32()? as u16, r.u32()? as u16),
                            7..=9 => (r.u8()? as u16, r.u8()? as u16),
                            _ => (r.u16()?, r.u16()?),
                        }
                    }
                    match bit {
                        0 => watch.keyboard = value & affect != 0,
                        2 => watch.state = watch.state & !affect | value & affect,
                        _ => {}
                    }
                }
                if let Some(c) = self.clients.get_mut(&id) {
                    c.xkb = watch
                }
            }
            3 => self.host.run(super::model::Cmd::Bell),
            4 => {
                let i = &self.input;
                let (base, latched, locked) = (i.base, i.latched, i.locked);
                let (all, buttons) = (i.mods() as u8, i.pointer.buttons);
                self.reply(id, 3, |w| {
                    w.u8(all).u8(base).u8(latched).u8(locked).u8(0).u8(0);
                    w.u16(0)
                        .u16(0)
                        .u8(all)
                        .u8(all)
                        .u8(all)
                        .u8(all)
                        .u8(all)
                        .u8(0);
                    w.u16(buttons);
                })
            }
            5 => {
                r.skip(2)?;
                let (affect, locks) = (r.u8()?, r.u8()?);
                r.skip(3)?;
                let latches = r.u8()?;
                let i = &mut self.input;
                let old = (i.locked, i.latched);
                i.locked = i.locked & !affect | locks & affect;
                i.latched = i.latched & !latches;
                if old != (i.locked, i.latched) {
                    self.xkb_state(0, 0)
                }
            }
            6 => self.reply(id, 3, |w| {
                w.u8(1).u8(1).u8(0).u8(0).u8(0).u8(0).u8(0).u8(0);
                w.u16(0).u16(0).u16(500).u16(33).u16(300).u16(300);
                w.zero(20).u32(0).u32(0).u32(1);
                w.bytes(&[0xff; 32]);
            }),
            // The keyboard follows this computer, so changes have no effect.
            7 | 9 | 11 | 14 | 16 | 18 | 20 | 25 => {}
            8 => {
                r.skip(2)?;
                let parts = (r.u16()? | r.u16()?) & 0xff;
                let k = self.keys.clone();
                self.reply(id, 3, |w| map(w, &k, parts))
            }
            10 => self.reply(id, 3, |w| {
                w.zero(8);
            }),
            12 => {
                let leds = self.leds();
                self.reply(id, 3, |w| {
                    w.u32(leds);
                })
            }
            13 => {
                r.skip(4)?;
                let which = r.u32()? & 7;
                self.reply(id, 3, |w| {
                    w.u32(which).u32(7).u8(3).zero(15);
                    for i in (0..3).filter(|i| which & (1 << i) != 0) {
                        led(w, i)
                    }
                })
            }
            15 => {
                r.skip(8)?;
                let name = r.u32()?;
                let text = self.atom_name(name);
                let at = LEDS.iter().position(|l| *l == text);
                let on = at.is_some_and(|i| self.leds() & (1 << i) != 0);
                self.reply(id, 3, |w| {
                    w.u32(name).u8(at.is_some() as u8).u8(on as u8);
                    w.u8(at.is_some() as u8).u8(at.unwrap_or(0xff) as u8);
                    match at {
                        Some(i) => led(w, i),
                        None => {
                            w.zero(12);
                        }
                    }
                    w.u8(1).zero(3);
                })
            }
            17 => {
                r.skip(4)?;
                let which = r.u32()? & 0x3fff & !0x2000;
                self.names(id, which)
            }
            19 => self.reply(id, 3, |w| {
                w.u32(0).u8(0).zero(3);
            }),
            21 => {
                r.skip(4)?;
                let (change, value) = (r.u32()?, r.u32()?);
                let mut now = 0;
                if let Some(c) = self.clients.get_mut(&id) {
                    if change & 1 != 0 {
                        c.xkb.no_release = value & 1 != 0
                    }
                    now = c.xkb.no_release as u32
                }
                self.reply(id, 3, |w| {
                    w.u32(1).u32(now).u32(0).u32(0);
                })
            }
            22 => self.reply(id, 3, |w| {
                w.zero(14);
            }),
            24 => {
                let keyboard = self.xkb_atom("KEYBOARD");
                self.reply(id, 3, |w| {
                    let name = b"Signalmast keyboard";
                    w.u16(0).u16(0x1f).u16(0).u16(0);
                    w.zero(6).u16(0).u16(0).u16(0).u32(keyboard);
                    w.u16(name.len() as u16).bytes(name);
                })
            }
            _ => return Err(Fail(BAD_REQUEST, 0)),
        }
        Ok(())
    }
    fn leds(&self) -> u32 {
        let l = self.input.locked;
        (l >> 1 & 1) as u32 | ((l >> 4 & 1) as u32) << 1
    }
    fn names(&mut self, id: u32, which: u32) {
        let mut atoms = vec![];
        for (i, name) in [
            "evdev+aliases(qwerty)",
            "pc(pc105)",
            "pc+us",
            "pc+us",
            "complete",
            "complete",
        ]
        .iter()
        .enumerate()
        {
            if which & (1 << i) != 0 {
                atoms.push(self.xkb_atom(name))
            }
        }
        let mut types = vec![];
        let mut levels = vec![];
        for (name, l) in TYPES {
            types.push(self.xkb_atom(name));
            for l in l {
                levels.push(self.xkb_atom(l))
            }
        }
        let leds: Vec<u32> = LEDS.iter().map(|l| self.xkb_atom(l)).collect();
        let vmods: Vec<u32> = VMODS.iter().map(|l| self.xkb_atom(l.0)).collect();
        let group = self.xkb_atom("Keyboard layout");
        self.reply(id, 3, |w| {
            let bit = |n: u32| which & (1 << n) != 0;
            w.u32(which).u8(8).u8(255).u8(TYPES.len() as u8);
            w.u8(bit(12) as u8);
            w.u16(if bit(11) { 31 } else { 0 });
            w.u8(8).u8(248);
            w.u32(if bit(8) { 7 } else { 0 });
            w.u8(0).u8(0).u16(levels.len() as u16).u32(0);
            for a in atoms {
                w.u32(a);
            }
            if bit(6) {
                types.iter().for_each(|a| {
                    w.u32(*a);
                })
            }
            if bit(7) {
                let n: Vec<u8> = TYPES.iter().map(|t| t.1.len() as u8).collect();
                w.padded(&n);
                levels.iter().for_each(|a| {
                    w.u32(*a);
                })
            }
            if bit(8) {
                leds.iter().for_each(|a| {
                    w.u32(*a);
                })
            }
            if bit(11) {
                vmods.iter().for_each(|a| {
                    w.u32(*a);
                })
            }
            if bit(12) {
                w.u32(group);
            }
            if bit(9) {
                let known: Vec<&str> = NAMES.split_whitespace().collect();
                for code in 8..=255usize {
                    let name = match code.checked_sub(9).and_then(|i| known.get(i)) {
                        Some(n) => n.to_string(),
                        None => format!("I{code:03}"),
                    };
                    let mut b = [0; 4];
                    for (b, c) in b.iter_mut().zip(name.bytes()) {
                        *b = c
                    }
                    w.bytes(&b);
                }
            }
        })
    }
    /// Tell programs that modifiers changed.
    pub fn xkb_state(&mut self, key: u8, code: u8) {
        let i = &self.input;
        let all = i.mods() as u8;
        let (base, latched, locked, buttons) = (i.base, i.latched, i.locked, i.pointer.buttons);
        let time = self.now();
        let to: Vec<u32> = self
            .clients
            .iter()
            .filter(|(_, c)| c.xkb.state != 0)
            .map(|c| *c.0)
            .collect();
        let e = Ev::new(
            EXTENSIONS[9].1,
            2,
            &[
                F::L(time),
                F::B(3),
                F::B(all),
                F::B(base),
                F::B(latched),
                F::B(locked),
                F::B(0),
                F::S(0),
                F::S(0),
                F::B(0),
                F::B(all),
                F::B(all),
                F::B(all),
                F::B(all),
                F::B(all),
                F::S(buttons),
                F::S(0x3b0f),
                F::B(key),
                F::B(code),
                F::B(0),
                F::B(0),
            ],
        );
        for c in to {
            self.send(c, &e)
        }
    }
    /// Tell programs that one key has another meaning, or all of them for key 0.
    pub fn mapping_changed(&mut self, key: u8) {
        let (first, count) = if key == 0 { (8, 248) } else { (key, 1) };
        let time = self.now();
        let core = |what: u8| Ev::new(34, 0, &[F::B(what), F::B(first), F::B(count)]);
        let mut f = vec![F::L(time), F::B(3), F::B(0), F::S(7), F::B(8), F::B(255)];
        f.extend([0, 6, first, count, 0, 0, 0, 0, 0, 0, 8, 248, 0, 0].map(F::B));
        f.push(F::S(0));
        let xkb = Ev::new(EXTENSIONS[9].1, 1, &f);
        let mut f = vec![F::L(time)];
        f.extend([3, 3, 8, 255, 8, 255, 0, 0].map(F::B));
        f.push(F::S(1));
        let keyboard = Ev::new(EXTENSIONS[9].1, 0, &f);
        let all: Vec<_> = self
            .clients
            .iter()
            .map(|(id, c)| (*id, c.xkb.clone()))
            .collect();
        for (id, watch) in all {
            if watch.keyboard && key == 0 {
                self.send(id, &keyboard)
            } else if watch.map {
                self.send(id, &xkb)
            } else {
                self.send(id, &core(1));
                if key == 0 {
                    self.send(id, &core(0))
                }
            }
        }
    }
    pub fn new_keymap(&mut self, k: Keymap) {
        self.release_keys();
        self.keys = k;
        self.mapping_changed(0)
    }
}
fn led(w: &mut W, i: usize) {
    let (mods, real, v) = [(2, 2, 0), (16, 0, 1), (0, 0, 0)][i];
    w.u8(0).u8(0).u8(0).u8(if mods == 0 { 0 } else { 4 });
    w.u8(mods).u8(real).u16(v).u32(0);
}
fn map(w: &mut W, k: &Keymap, parts: u16) {
    let on = |bit: u16| parts & bit != 0;
    let keys = 8..=255u8;
    let all = |bit: u16| if on(bit) { (8, 248) } else { (0, 0) };
    let width = |c: u8| TYPES[kind(k, c)].1.len();
    let mapped = |c: &u8| k.syms[*c as usize] != [0; 4];
    let syms: usize = keys.clone().filter(mapped).map(width).sum();
    let vmods = |c: u8| match k.sym(c, 0) {
        0xff7f => 1u16,
        0xfe03 => 2,
        0xffe9 | 0xffea => 4 | 16,
        0xffeb | 0xffec => 8,
        _ => 0,
    };
    let modded: Vec<u8> = keys.clone().filter(|c| k.mods[*c as usize] != 0).collect();
    let virtuals: Vec<u8> = keys.clone().filter(|c| vmods(*c) != 0).collect();
    w.u16(0).u8(8).u8(255).u16(parts);
    let types = if on(1) { TYPES.len() as u8 } else { 0 };
    w.u8(0).u8(types).u8(TYPES.len() as u8);
    let (first, n) = all(2);
    w.u8(first).u16(if on(2) { syms as u16 } else { 0 }).u8(n);
    let (first, n) = all(16);
    w.u8(first).u16(0).u8(n);
    let (first, n) = all(32);
    w.u8(first).u8(n).u8(0);
    let (first, n) = all(8);
    w.u8(first).u8(n).u8(0);
    let (first, n) = all(4);
    w.u8(first)
        .u8(n)
        .u8(if on(4) { modded.len() as u8 } else { 0 });
    let (first, n) = all(128);
    w.u8(first)
        .u8(n)
        .u8(if on(128) { virtuals.len() as u8 } else { 0 });
    w.u8(0).u16(if on(64) { 31 } else { 0 });
    if on(1) {
        for (t, (_, levels)) in TYPES.iter().enumerate() {
            let rows = rows(t);
            let (r, v) = rows.iter().fold((0, 0), |a, x| (a.0 | x.0, a.1 | x.1));
            w.u8(r | real(v)).u8(r).u16(v);
            w.u8(levels.len() as u8).u8(rows.len() as u8).u8(0).u8(0);
            for &(m, v, level) in rows {
                w.u8(1).u8(m | real(v)).u8(level).u8(m).u16(v).u16(0);
            }
        }
    }
    if on(2) {
        for c in keys.clone() {
            let t = kind(k, c) as u8;
            let n = if mapped(&c) { width(c) } else { 0 };
            w.u8(t).u8(0).u8(0).u8(0);
            w.u8((n > 0) as u8).u8(n as u8).u16(n as u16);
            for level in 0..n {
                w.u32(k.sym(c, level));
            }
        }
    }
    if on(16) {
        w.zero(248);
    }
    if on(64) {
        w.padded(&VMODS.map(|v| v.1));
    }
    // Behaviors (32) and explicit parts (8) are empty.
    if on(4) {
        let b: Vec<u8> = modded
            .iter()
            .flat_map(|c| [*c, k.mods[*c as usize]])
            .collect();
        w.padded(&b);
    }
    if on(128) {
        for c in virtuals {
            w.u8(c).u8(0).u16(vmods(c));
        }
    }
}
