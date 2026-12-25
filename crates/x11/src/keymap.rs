//! Key codes and their symbols. Codes are those of Linux keyboards (evdev), because programs
//! expect them. The symbols come from the keyboard layout of this computer.

#[derive(Clone)]
pub struct Keymap {
    /// Plain, with Shift, with AltGr, with both.
    pub syms: Vec<[u32; 4]>,
    pub mods: [u8; 256],
    /// Spare key for symbols that the layout does not have.
    lent: u8,
}
const SPARE: std::ops::RangeInclusive<u8> = 240..=247;

/// Lower case and upper case for the keys that differ per layout: US English.
const TEXT: [(u8, &str, &str); 4] = [
    (10, "1234567890-=", "!@#$%^&*()_+"),
    (24, "qwertyuiop[]", "QWERTYUIOP{}"),
    (38, "asdfghjkl;'`", "ASDFGHJKL:\"~"),
    (51, "\\zxcvbnm,./", "|ZXCVBNM<>?"),
];
/// Keys with the same meaning in every layout. The last number is the modifier.
const FIXED: &[(u8, u32, u32, u8)] = &[
    (9, 0xff1b, 0, 0),
    (22, 0xff08, 0, 0),
    (23, 0xff09, 0xfe20, 0),
    (36, 0xff0d, 0, 0),
    (37, 0xffe3, 0, 4),
    (50, 0xffe1, 0, 1),
    (62, 0xffe2, 0, 1),
    (64, 0xffe9, 0xffe7, 8),
    (65, 0x20, 0, 0),
    (66, 0xffe5, 0, 2),
    (67, 0xffbe, 0, 0),
    (68, 0xffbf, 0, 0),
    (69, 0xffc0, 0, 0),
    (70, 0xffc1, 0, 0),
    (71, 0xffc2, 0, 0),
    (72, 0xffc3, 0, 0),
    (73, 0xffc4, 0, 0),
    (74, 0xffc5, 0, 0),
    (75, 0xffc6, 0, 0),
    (76, 0xffc7, 0, 0),
    (95, 0xffc8, 0, 0),
    (96, 0xffc9, 0, 0),
    (77, 0xff7f, 0, 16),
    (78, 0xff14, 0, 0),
    (63, 0xffaa, 0, 0),
    (82, 0xffad, 0, 0),
    (86, 0xffab, 0, 0),
    (79, 0xff95, 0xffb7, 0),
    (80, 0xff97, 0xffb8, 0),
    (81, 0xff9a, 0xffb9, 0),
    (83, 0xff96, 0xffb4, 0),
    (84, 0xff9d, 0xffb5, 0),
    (85, 0xff98, 0xffb6, 0),
    (87, 0xff9c, 0xffb1, 0),
    (88, 0xff99, 0xffb2, 0),
    (89, 0xff9b, 0xffb3, 0),
    (90, 0xff9e, 0xffb0, 0),
    (91, 0xff9f, 0xffae, 0),
    (104, 0xff8d, 0, 0),
    (105, 0xffe4, 0, 4),
    (106, 0xffaf, 0, 0),
    (107, 0xff61, 0xff15, 0),
    (108, 0xffea, 0xffe8, 8),
    (110, 0xff50, 0, 0),
    (111, 0xff52, 0, 0),
    (112, 0xff55, 0, 0),
    (113, 0xff51, 0, 0),
    (114, 0xff53, 0, 0),
    (115, 0xff57, 0, 0),
    (116, 0xff54, 0, 0),
    (117, 0xff56, 0, 0),
    (118, 0xff63, 0, 0),
    (119, 0xffff, 0, 0),
    (127, 0xff13, 0xff6b, 0),
    (133, 0xffeb, 0, 64),
    (134, 0xffec, 0, 64),
    (135, 0xff67, 0, 0),
];

impl Default for Keymap {
    fn default() -> Self {
        let mut k = Self::bare();
        for (first, low, high) in TEXT {
            for (i, (a, b)) in low.chars().zip(high.chars()).enumerate() {
                k.syms[first as usize + i] = [a as u32, b as u32, 0, 0]
            }
        }
        k
    }
}
impl Keymap {
    /// Only the keys that every layout has.
    pub fn bare() -> Self {
        let mut k = Self {
            syms: vec![[0; 4]; 256],
            mods: [0; 256],
            lent: 0,
        };
        for &(code, a, b, m) in FIXED {
            k.syms[code as usize] = [a, if b == 0 { a } else { b }, 0, 0];
            k.mods[code as usize] = m
        }
        k
    }
    /// Use the right Alt key for the third level.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn alt_gr(&mut self) {
        self.syms[108] = [0xfe03, 0xfe03, 0, 0];
        self.mods[108] = 128
    }
    pub fn sym(&self, k: u8, level: usize) -> u32 {
        self.syms[k as usize][level]
    }
    /// Keys that belong to the keypad change with Num Lock.
    pub fn keypad(&self, k: u8) -> bool {
        matches!(self.sym(k, 1), 0xffae | 0xffac | 0xffb0..=0xffb9)
    }
    pub fn repeats(&self, k: u8) -> bool {
        self.mods[k as usize] == 0
    }
    pub fn code_of(&self, sym: u32) -> Option<u8> {
        (8..=255u8).find(|k| self.syms[*k as usize].contains(&sym))
    }
    /// The key and level for a symbol. Prefers a level that needs no change of Shift.
    pub fn find(&self, sym: u32, shift: bool) -> Option<(u8, u8)> {
        let first = u8::from(shift);
        [first, 1 - first, 2, 3].into_iter().find_map(|level| {
            (8..=255u8)
                .find(|k| self.syms[*k as usize][level as usize] == sym)
                .map(|k| (k, level))
        })
    }
    /// Give a spare key this symbol.
    pub fn lend(&mut self, sym: u32, down: &[u8; 32]) -> Option<u8> {
        for _ in SPARE {
            self.lent = (self.lent + 1) % 8;
            let k = SPARE.start() + self.lent;
            if down[k as usize / 8] & (1 << (k % 8)) == 0 {
                self.syms[k as usize] = [sym; 4];
                return Some(k);
            }
        }
        None
    }
}

/// The symbol of a character.
pub fn keysym(c: char) -> u32 {
    match c as u32 {
        c @ (0x20..=0x7e | 0xa0..=0xff) => c,
        0x20ac => 0x20ac,
        c => 0x0100_0000 + c,
    }
}
/// The symbol of a dead key, from the character that Windows gives for it.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn dead(c: char) -> u32 {
    match c {
        '`' => 0xfe50,
        '\'' | '\u{b4}' => 0xfe51,
        '^' => 0xfe52,
        '~' => 0xfe53,
        '\u{af}' => 0xfe54,
        '\u{2d8}' => 0xfe55,
        '\u{2d9}' => 0xfe56,
        '"' | '\u{a8}' => 0xfe57,
        '\u{b0}' | '\u{2da}' => 0xfe58,
        '\u{2dd}' => 0xfe59,
        '\u{2c7}' => 0xfe5a,
        '\u{b8}' | ',' => 0xfe5b,
        '\u{2db}' => 0xfe5c,
        c => keysym(c),
    }
}
/// The key code for a Windows scan code. `more` marks the keys with an extended code.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn from_scan(scan: u32, more: bool) -> Option<u8> {
    let linux = match (scan, more) {
        (1..=0x53 | 0x56..=0x58, false) => scan,
        (0x73, false) => 89,
        (0x7d, false) => 124,
        (0x1c, true) => 96,
        (0x1d, true) => 97,
        (0x35, true) => 98,
        (0x37, true) => 99,
        (0x38, true) => 100,
        (0x47, true) => 102,
        (0x48, true) => 103,
        (0x49, true) => 104,
        (0x4b, true) => 105,
        (0x4d, true) => 106,
        (0x4f, true) => 107,
        (0x50, true) => 108,
        (0x51, true) => 109,
        (0x52, true) => 110,
        (0x53, true) => 111,
        (0x5b, true) => 125,
        (0x5c, true) => 126,
        (0x5d, true) => 127,
        // Windows gives Num Lock and Pause each other's code.
        (0x45, true) => 69,
        _ => return None,
    };
    Some(linux as u8 + 8)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn x11_scan_codes_reach_the_keys_with_their_meaning() {
        let k = Keymap::default();
        for (scan, more, sym) in [
            (0x01, false, 0xff1b),
            (0x10, false, 'q' as u32),
            (0x1e, false, 'a' as u32),
            (0x2c, false, 'z' as u32),
            (0x1c, true, 0xff8d),
            (0x48, true, 0xff52),
            (0x48, false, 0xff97),
            (0x2b, false, '\\' as u32),
            (0x29, false, '`' as u32),
            (0x39, false, ' ' as u32),
            (0x57, false, 0xffc8),
        ] {
            assert_eq!(k.sym(from_scan(scan, more).unwrap(), 0), sym, "{scan:x}");
        }
        assert_eq!(k.find('A' as u32, false), Some((38, 1)));
        assert_eq!(k.find('a' as u32, true), Some((38, 0)));
    }
}
