//! Core fonts. Programs ask for bitmap fonts by their X names, and get outline fonts of this
//! computer with the same cell size.
use ab_glyph::{Font as _, FontVec, GlyphId, PxScale};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::Arc,
    sync::OnceLock,
};

pub struct Glyph {
    pub w: i32,
    pub h: i32,
    /// Distance from the origin to the left column and up to the first row.
    pub left: i32,
    pub top: i32,
    pub advance: i32,
    pub alpha: Vec<u8>,
}
pub struct Face {
    font: FontVec,
}
impl Face {
    fn height(&self) -> f32 {
        self.font.height_unscaled()
    }
}

pub struct XFont {
    /// The full name, for the FONT property.
    pub name: String,
    pub px: i32,
    pub points: i32,
    pub ascent: i32,
    pub descent: i32,
    /// Width of every character in a font with fixed cells.
    pub cell: Option<i32>,
    pub unicode: bool,
    pub bold: bool,
    pub family: &'static str,
    /// The font of standard pointer shapes, or an empty font.
    pub special: Special,
    face: Option<Arc<Face>>,
    scale: PxScale,
    cache: RefCell<HashMap<u16, Rc<Glyph>>>,
}
/// Memory for the drawn characters of all fonts of a display.
const MOST_DRAWN: usize = 64 << 20;
thread_local! {
    static DRAWN: Cell<usize> = const { Cell::new(0) };
}
impl Drop for XFont {
    fn drop(&mut self) {
        self.forget()
    }
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Special {
    None,
    Cursor,
    Nil,
}

struct Family {
    foundry: &'static str,
    name: &'static str,
    fixed: bool,
    /// Files for regular, bold, italic and bold italic.
    files: [&'static str; 4],
    or: &'static str,
}
const CONSOLAS: [&str; 4] = [
    "consola.ttf",
    "consolab.ttf",
    "consolai.ttf",
    "consolaz.ttf",
];
const COURIER: [&str; 4] = ["cour.ttf", "courbd.ttf", "couri.ttf", "courbi.ttf"];
const ARIAL: [&str; 4] = ["arial.ttf", "arialbd.ttf", "ariali.ttf", "arialbi.ttf"];
const TIMES: [&str; 4] = ["times.ttf", "timesbd.ttf", "timesi.ttf", "timesbi.ttf"];
const fn family(
    foundry: &'static str,
    name: &'static str,
    fixed: bool,
    files: [&'static str; 4],
) -> Family {
    Family {
        foundry,
        name,
        fixed,
        files,
        or: if fixed { "Hack" } else { "Ubuntu-Light" },
    }
}
const FAMILIES: &[Family] = &[
    family("misc", "fixed", true, CONSOLAS),
    family("sony", "fixed", true, CONSOLAS),
    family("adobe", "helvetica", false, ARIAL),
    family("adobe", "courier", true, COURIER),
    family("adobe", "times", false, TIMES),
    family("adobe", "new century schoolbook", false, TIMES),
    family("adobe", "utopia", false, TIMES),
    family("b&h", "lucida", false, ARIAL),
    family("b&h", "lucidabright", false, TIMES),
    family("b&h", "lucidatypewriter", true, CONSOLAS),
    family("bitstream", "charter", false, TIMES),
    family("bitstream", "courier", true, COURIER),
    family("dec", "terminal", true, CONSOLAS),
    family("schumacher", "clean", true, CONSOLAS),
    family("adobe", "symbol", false, TIMES),
];
/// Characters 0x20 to 0x7e and 0xa0 to 0xfe of the Adobe symbol encoding. A space has none.
const SYMBOLS: [&str; 2] = [
    " !\u{2200}#\u{2203}%&\u{220b}()\u{2217}+,\u{2212}./0123456789:;<=>?\u{2245}\u{391}\u{392}\u{3a7}\u{394}\u{395}\u{3a6}\u{393}\u{397}\u{399}\u{3d1}\u{39a}\u{39b}\u{39c}\u{39d}\u{39f}\u{3a0}\u{398}\u{3a1}\u{3a3}\u{3a4}\u{3a5}\u{3c2}\u{3a9}\u{39e}\u{3a8}\u{396}[\u{2234}]\u{22a5}_\u{203e}\u{3b1}\u{3b2}\u{3c7}\u{3b4}\u{3b5}\u{3c6}\u{3b3}\u{3b7}\u{3b9}\u{3d5}\u{3ba}\u{3bb}\u{3bc}\u{3bd}\u{3bf}\u{3c0}\u{3b8}\u{3c1}\u{3c3}\u{3c4}\u{3c5}\u{3d6}\u{3c9}\u{3be}\u{3c8}\u{3b6}{|}\u{223c}",
    "\u{20ac}\u{3d2}\u{2032}\u{2264}\u{2044}\u{221e}\u{192}\u{2663}\u{2666}\u{2665}\u{2660}\u{2194}\u{2190}\u{2191}\u{2192}\u{2193}\u{b0}\u{b1}\u{2033}\u{2265}\u{d7}\u{221d}\u{2202}\u{2022}\u{f7}\u{2260}\u{2261}\u{2248}\u{2026}|\u{2014}\u{21b5}\u{2135}\u{2111}\u{211c}\u{2118}\u{2297}\u{2295}\u{2205}\u{2229}\u{222a}\u{2283}\u{2287}\u{2284}\u{2282}\u{2286}\u{2208}\u{2209}\u{2220}\u{2207}\u{ae}\u{a9}\u{2122}\u{220f}\u{221a}\u{22c5}\u{ac}\u{2227}\u{2228}\u{21d4}\u{21d0}\u{21d1}\u{21d2}\u{21d3}\u{25ca}\u{2329}\u{ae}\u{a9}\u{2122}\u{2211}      \u{23a7}\u{23a8}\u{23a9}  \u{232a}\u{222b}\u{2320}",
];
/// Pixel height, pixel width and set width of the classic cell fonts.
const CELLS: &[(i32, i32, &str)] = &[
    (13, 6, "semicondensed"),
    (7, 5, "normal"),
    (8, 5, "normal"),
    (9, 6, "normal"),
    (10, 6, "normal"),
    (12, 6, "semicondensed"),
    (13, 7, "normal"),
    (13, 8, "normal"),
    (14, 7, "normal"),
    (15, 9, "normal"),
    (16, 8, "normal"),
    (18, 9, "normal"),
    (20, 10, "normal"),
    (24, 12, "normal"),
];
const SIZES: [i32; 10] = [12, 14, 10, 8, 18, 24, 11, 17, 20, 34];
const SPECIFIC: &str = "adobe-fontspecific";
const SETS: [&str; 2] = ["iso8859-1", "iso10646-1"];

fn face(f: &Family, style: usize) -> Option<Arc<Face>> {
    static FACES: OnceLock<std::sync::Mutex<HashMap<String, Option<Arc<Face>>>>> = OnceLock::new();
    let faces = FACES.get_or_init(Default::default);
    let mut faces = faces.lock().unwrap_or_else(|e| e.into_inner());
    let mut load = |key: &str, read: &dyn Fn() -> Option<Vec<u8>>| {
        faces
            .entry(key.into())
            .or_insert_with(|| {
                let font = FontVec::try_from_vec(read()?).ok()?;
                Some(Arc::new(Face { font }))
            })
            .clone()
    };
    #[cfg(windows)]
    {
        let dir = std::path::PathBuf::from(
            std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()),
        )
        .join("Fonts");
        for file in [f.files[style], f.files[0]] {
            if let Some(face) = load(file, &|| std::fs::read(dir.join(file)).ok()) {
                return Some(face);
            }
        }
    }
    #[cfg(not(windows))]
    let _ = (f.files, style);
    load(f.or, &|| {
        let all = eframe::egui::FontDefinitions::default();
        Some(all.font_data.get(f.or)?.font.to_vec())
    })
}

/// Match a name with `*` and `?`. Both sides are in lower case.
pub fn glob(pattern: &[u8], name: &[u8]) -> bool {
    let (mut p, mut n, mut star, mut mark) = (0, 0, None, 0);
    while n < name.len() {
        match pattern.get(p) {
            Some(b'*') => {
                star = Some(p);
                mark = n;
                p += 1
            }
            Some(&c) if c == b'?' || c == name[n] => {
                p += 1;
                n += 1
            }
            _ => match star {
                Some(s) => {
                    p = s + 1;
                    mark += 1;
                    n = mark
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|&c| c == b'*')
}
struct Want {
    family: &'static Family,
    bold: bool,
    slant: bool,
    set: &'static str,
    px: i32,
    points: i32,
    cell: Option<i32>,
    unicode: bool,
}
impl Want {
    fn name(&self) -> String {
        let (px, points) = (self.px, self.points);
        let width = match self.cell {
            Some(w) => w * 10,
            None if px == 0 => 0,
            None => px * 5,
        };
        format!(
            "-{}-{}-{}-{}-{}--{px}-{points}-{}-{}-{width}-{}",
            self.family.foundry,
            self.family.name,
            if self.bold { "bold" } else { "medium" },
            match (self.slant, self.family.name) {
                (false, _) => "r",
                (true, "times" | "fixed") => "i",
                _ => "o",
            },
            self.set,
            if px == 0 { "0-0" } else { "75-75" },
            if self.family.fixed { "c" } else { "p" },
            match self.family.name {
                "symbol" => SPECIFIC,
                _ => SETS[usize::from(self.unicode)],
            },
        )
    }
}
/// Every name that programs can list, in order of preference.
fn all() -> &'static [String] {
    static ALL: OnceLock<Vec<String>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut out = vec![];
        for family in FAMILIES {
            for (bold, slant) in [(false, false), (true, false), (false, true), (true, true)] {
                for unicode in [false, true] {
                    if family.name == "symbol" && (unicode || slant) {
                        continue;
                    }
                    let mut add = |px: i32, points, cell, set| {
                        out.push(
                            Want {
                                family,
                                bold,
                                slant,
                                set,
                                px,
                                points,
                                cell,
                                unicode,
                            }
                            .name(),
                        )
                    };
                    if family.name == "fixed" && family.foundry == "misc" {
                        for &(h, w, set) in CELLS {
                            add(
                                h,
                                h * 10 - h * 10 % 10 - 10 * i32::from(h > 10),
                                Some(w),
                                set,
                            )
                        }
                    } else {
                        for px in SIZES {
                            add(px, px * 10, family.fixed.then(|| courier(px)), "normal")
                        }
                    }
                    add(0, 0, family.fixed.then_some(0), "normal")
                }
            }
        }
        out
    })
}
fn courier(px: i32) -> i32 {
    ((px as f32 * 0.6).round() as i32).max(1)
}
const ALIASES: &[&str] = &["fixed", "variable", "cursor", "nil2"];

pub fn list(pattern: &[u8], most: usize) -> Vec<String> {
    let pattern = pattern.to_ascii_lowercase();
    let mut out = vec![];
    let cells = CELLS.iter().map(|(h, w, _)| format!("{w}x{h}"));
    let names = ALIASES.iter().map(|s| s.to_string()).chain(cells);
    for name in all().iter().cloned().chain(names) {
        if out.len() >= most {
            break;
        }
        if glob(&pattern, name.as_bytes()) {
            out.push(name)
        }
    }
    // Scalable fonts exist in every size that is asked for.
    if out.is_empty() && most > 0 {
        if let Some(w) = wanted(&String::from_utf8_lossy(&pattern)) {
            out.push(w.name())
        }
    }
    out
}

fn wanted(name: &str) -> Option<Want> {
    let (base, bold) = match name.strip_suffix("bold") {
        Some(s) => (s, true),
        None => (name, false),
    };
    let fixed = |h: i32, w: i32, bold| {
        let set = CELLS.iter().find(|c| c.0 == h && c.1 == w)?.2;
        Some(Want {
            family: &FAMILIES[0],
            bold,
            slant: false,
            set,
            px: h,
            points: h * 10 - 10 * i32::from(h > 10),
            cell: Some(w),
            unicode: false,
        })
    };
    if name == "fixed" {
        return fixed(13, 6, false);
    }
    if name == "variable" {
        return Some(Want {
            family: &FAMILIES[2],
            bold: false,
            slant: false,
            set: "normal",
            px: 12,
            points: 120,
            cell: None,
            unicode: false,
        });
    }
    if let Some((w, h)) = base.split_once('x') {
        if let (Ok(w), Ok(h)) = (w.parse(), h.parse()) {
            return fixed(h, w, bold);
        }
    }
    let part: Vec<&str> = name.split('-').collect();
    if part.len() == 15 && part[0].is_empty() {
        let fits = |i: usize, values: &[&str]| {
            values
                .iter()
                .any(|v| glob(part[i].as_bytes(), v.as_bytes()))
        };
        let family = FAMILIES
            .iter()
            .find(|f| fits(1, &[f.foundry]) && fits(2, &[f.name]))?;
        let bold = !fits(3, &["medium", "regular", "normal", "book", "light"]);
        if bold && !fits(3, &["bold", "demibold", "demi", "black", "heavy"]) {
            return None;
        }
        let slant = !fits(4, &["r"]);
        if slant && !fits(4, &["i", "o"]) {
            return None;
        }
        let set = format!("{}-{}", part[13], part[14]);
        let symbol = family.name == "symbol";
        let unicode = !symbol && !glob(set.as_bytes(), SETS[0].as_bytes());
        if symbol && !glob(set.as_bytes(), SPECIFIC.as_bytes()) {
            return None;
        }
        if unicode && !glob(set.as_bytes(), SETS[1].as_bytes()) {
            return None;
        }
        let number = |i: usize| match part[i] {
            "*" | "?" | "" => Some(0),
            s => s.parse::<i32>().ok().filter(|n| (0..=5000).contains(n)),
        };
        let (px, points, res, width) = (number(7)?, number(8)?, number(10)?, number(12)?);
        let size = match (px, points) {
            (0, 0) => {
                if family.name == "fixed" {
                    13
                } else {
                    12
                }
            }
            (0, p) => {
                let res = if res == 0 { 75 } else { res };
                (p * res + 360) / 720
            }
            (p, _) => p,
        }
        .clamp(2, 500);
        let mut set = "normal";
        let cell = family.fixed.then(|| {
            if width >= 10 {
                return (width + 5) / 10;
            }
            if family.name == "fixed" {
                let found = CELLS.iter().find(|c| c.0 == size && fits(5, &[c.2]));
                if let Some(c) = found {
                    set = c.2;
                    return c.1;
                }
                return (size + 1) / 2;
            }
            courier(size)
        });
        return Some(Want {
            family,
            bold,
            slant,
            set,
            px: size,
            points: if points > 0 { points } else { size * 10 },
            cell,
            unicode,
        });
    }
    // Short patterns such as -*-helvetica-*-12-*.
    let full = all()
        .iter()
        .find(|n| !n.contains("--0-") && glob(name.as_bytes(), n.as_bytes()))?;
    wanted(full)
}

pub fn open(name: &[u8]) -> Option<XFont> {
    let name = String::from_utf8_lossy(name).to_ascii_lowercase();
    let special = match name.as_str() {
        "cursor" => Special::Cursor,
        "nil2" | "nil" => Special::Nil,
        _ => Special::None,
    };
    if special != Special::None {
        return Some(XFont {
            name,
            px: 2,
            points: 20,
            ascent: 1,
            descent: 0,
            cell: Some(1),
            unicode: false,
            bold: false,
            family: "cursor",
            special,
            face: None,
            scale: PxScale::from(1.),
            cache: Default::default(),
        });
    }
    let w = wanted(&name)?;
    let face = face(w.family, usize::from(w.bold) + 2 * usize::from(w.slant))?;
    let height = face.height();
    let em = face.font.units_per_em().unwrap_or(1000.);
    let scale = match w.cell {
        Some(cell) => {
            let id = face.font.glyph_id('0');
            let advance = face.font.h_advance_unscaled(id).max(1.);
            // The whole line fits in the pixel height.
            PxScale {
                x: cell as f32 * height / advance,
                y: w.px as f32,
            }
        }
        None => PxScale::from(w.px as f32 * height / em),
    };
    let up = face.font.ascent_unscaled() / height * scale.y;
    let (ascent, descent) = if w.cell.is_some() {
        let a = (up.round() as i32).clamp(1, w.px);
        (a, w.px - a)
    } else {
        let down = -face.font.descent_unscaled() / height * scale.y;
        (up.round() as i32, down.round() as i32)
    };
    Some(XFont {
        name: w.name(),
        px: w.px,
        points: w.points,
        ascent,
        descent,
        cell: w.cell,
        unicode: w.unicode,
        bold: w.bold,
        family: w.family.name,
        special,
        face: Some(face),
        scale,
        cache: Default::default(),
    })
}
impl XFont {
    /// The last first byte of characters that programs may ask for.
    pub fn rows(&self) -> u8 {
        if self.unicode {
            0x26
        } else {
            0
        }
    }
    fn id(&self, c: u16) -> Option<(&Face, GlyphId)> {
        let face = self.face.as_deref()?;
        let c = match self.family {
            "symbol" => {
                let (table, first) = if c < 0xa0 { (0, 0x20) } else { (1, 0xa0) };
                let n = c.checked_sub(first)? as usize;
                SYMBOLS[table].chars().nth(n)? as u32
            }
            _ => c as u32,
        };
        let c = char::from_u32(c).filter(|c| !c.is_control())?;
        let id = face.font.glyph_id(c);
        (id.0 != 0).then_some((face, id))
    }
    pub fn has(&self, c: u16) -> bool {
        self.id(c).is_some()
    }
    pub fn glyph(&self, c: u16) -> Rc<Glyph> {
        if let Some(g) = self.cache.borrow().get(&c) {
            return g.clone();
        }
        let g = Rc::new(self.draw(c));
        let size = g.alpha.len() + 64;
        if self.cache.borrow().len() > 4096 || DRAWN.get() + size > MOST_DRAWN {
            self.forget()
        }
        if DRAWN.get() + size <= MOST_DRAWN {
            DRAWN.set(DRAWN.get() + size);
            self.cache.borrow_mut().insert(c, g.clone());
        }
        g
    }
    fn forget(&self) {
        let old: usize = self
            .cache
            .borrow_mut()
            .drain()
            .map(|g| g.1.alpha.len() + 64)
            .sum();
        // The thread can be at its end.
        let _ = DRAWN.try_with(|d| d.set(d.get().saturating_sub(old)));
    }
    fn draw(&self, c: u16) -> Glyph {
        let mut out = Glyph {
            w: 0,
            h: 0,
            left: 0,
            top: 0,
            advance: self.cell.unwrap_or(0),
            alpha: vec![],
        };
        let Some((face, id)) = self.id(c) else {
            return out;
        };
        if self.cell.is_none() {
            let a = face.font.h_advance_unscaled(id) * self.scale.x / face.height();
            out.advance = a.round() as i32
        }
        let Some(o) = face.font.outline_glyph(id.with_scale(self.scale)) else {
            return out;
        };
        let b = o.px_bounds();
        out.left = b.min.x as i32;
        out.top = -b.min.y as i32;
        out.w = (b.max.x - b.min.x).ceil() as i32;
        out.h = (b.max.y - b.min.y).ceil() as i32;
        let w = out.w;
        out.alpha = vec![0; (w * out.h) as usize];
        let small = self.px < 24;
        o.draw(|x, y, v| {
            // Small dark text is easier to read when it is a bit stronger.
            let v = if small { v.powf(0.8) } else { v };
            if let Some(p) = out.alpha.get_mut((y as i32 * w + x as i32) as usize) {
                *p = (v.clamp(0., 1.) * 255.).round() as u8
            }
        });
        out
    }
    /// Left bearing, right bearing, width, ascent and descent.
    pub fn metrics(&self, c: u16) -> [i32; 5] {
        if let Some(w) = self.cell {
            return [0, w, w, self.ascent, self.descent];
        }
        let g = self.glyph(c);
        [g.left, g.left + g.w, g.advance, g.top, g.h - g.top]
    }
    pub fn width(&self, text: impl Iterator<Item = u16>) -> i32 {
        text.map(|c| self.metrics(c)[2]).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn x11_symbols_have_their_characters() {
        let f = open(b"-adobe-symbol-*-*-*-*-*-120-*-*-*-*-*-*").unwrap();
        let at = |c: u32| SYMBOLS[1].chars().nth(c as usize - 0xa0).unwrap();
        assert_eq!(
            (at(0xd6), at(0xe5), at(0xf2)),
            ('\u{221a}', '\u{2211}', '\u{222b}')
        );
        assert_eq!(SYMBOLS[0].chars().nth(0x70 - 0x20), Some('\u{3c0}'));
        assert!(f.name.ends_with("adobe-fontspecific") && f.has(b'p' as u16));
    }
    #[test]
    fn x11_drawn_characters_have_a_limit() {
        let name = b"-adobe-helvetica-bold-r-normal--500-*-*-*-*-*-iso10646-1";
        let fonts: Vec<_> = (0..3).map(|_| open(name).unwrap()).collect();
        for f in &fonts {
            (0x20..0x250).for_each(|c| assert_eq!(f.glyph(c).advance, f.metrics(c)[2]));
            assert!((1..=MOST_DRAWN).contains(&DRAWN.get()))
        }
        drop(fonts);
        assert_eq!(DRAWN.get(), 0)
    }
    #[test]
    fn x11_fonts_resolve_names_that_programs_use() {
        for name in [
            "fixed",
            "6x13",
            "9x15bold",
            "10x20",
            "variable",
            "cursor",
            "-misc-fixed-medium-r-semicondensed--13-120-75-75-c-60-iso8859-1",
            "-misc-fixed-bold-r-semicondensed--13-120-75-75-c-60-iso10646-1",
            "-adobe-helvetica-bold-r-normal--*-120-*-*-*-*-*-*",
            "-*-helvetica-bold-r-normal--*-120-*",
            "-*-courier-medium-r-*-*-14-*-*-*-*-*-iso10646-1",
            "-*-*-*-R-*-*-*-120-*-*-*-*-ISO8859-1",
        ] {
            let f = open(name.as_bytes()).unwrap_or_else(|| panic!("{name}"));
            assert!(f.ascent > 0, "{name}");
            if let Some(w) = f.cell.filter(|_| f.special == Special::None) {
                assert_eq!(f.glyph(b'M' as u16).advance, w);
                assert_eq!(f.ascent + f.descent, f.px, "{name}");
            }
        }
        assert_eq!(open(b"fixed").unwrap().cell, Some(6));
        for name in [
            "nonsense",
            "-foo-bar-medium-r-normal--12-120-75-75-p-0-iso8859-1",
            "",
        ] {
            assert!(open(name.as_bytes()).is_none(), "{name}");
        }
        assert!(!list(b"*", 5000).is_empty());
        assert!(list(b"*fixed*iso8859-1", 5000)
            .iter()
            .all(|n| open(n.as_bytes()).is_some()));
        assert_eq!(
            list(
                b"-adobe-helvetica-medium-r-normal--13-*-*-*-*-*-iso8859-1",
                9
            )
            .len(),
            1
        );
    }
}
