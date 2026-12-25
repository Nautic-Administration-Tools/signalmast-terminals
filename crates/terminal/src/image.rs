//! Pictures in terminal output, as sixel or iTerm2 inline images. vt100 does not know them, so a
//! picture is written to the screen as marked cells that each refer to one part of it. They
//! scroll, clear and disappear under new text like any other cell.
use eframe::egui::{Color32, ColorImage};
use std::{
    collections::VecDeque,
    io::Cursor,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::Arc,
};

/// Private character of a cell that shows part of a picture. Its colors hold the picture number
/// and the row and column of the part.
pub const TILE: char = '\u{10f1a6}';
pub const MAX_SIDE: usize = 4096;
const MAX_PIXELS: usize = 8 << 20;
/// Pixels one sixel picture may paint, including those painted over.
const MAX_WORK: usize = 64 << 20;
pub const COLORS: usize = 1024;
/// Encoded size of an inline image.
const MAX_DATA: usize = 8 << 20;
/// Memory for the pictures of one terminal. The oldest go first.
const BUDGET: usize = 64 << 20;
const MAX_PICTURES: usize = 1024;

pub struct Picture {
    pub id: u32,
    pub pixels: Arc<ColorImage>,
    /// Size of a cell in pixels when the picture arrived.
    pub cell: (u16, u16),
}
impl Picture {
    fn bytes(&self) -> usize {
        self.pixels.pixels.len() * 4
    }
    /// Columns and rows.
    pub fn size(&self) -> (u16, u16) {
        let [w, h] = self.pixels.size;
        (
            w.div_ceil(usize::from(self.cell.0)) as u16,
            h.div_ceil(usize::from(self.cell.1)) as u16,
        )
    }
    /// The pixels, made smaller for graphics hardware that cannot take them.
    pub fn fit(&self, side: usize) -> Arc<ColorImage> {
        let [w, h] = self.pixels.size;
        let step = w.max(h).div_ceil(side.max(1));
        if step <= 1 {
            return self.pixels.clone();
        }
        let size = [w.div_ceil(step), h.div_ceil(step)];
        let rows = self.pixels.pixels.chunks(w).step_by(step);
        let pixels = rows.flat_map(|r| r.iter().step_by(step).copied()).collect();
        Arc::new(ColorImage { size, pixels })
    }
    fn empty(&self, row: u16, col: u16) -> bool {
        let [w, h] = self.pixels.size;
        let (cw, ch) = (usize::from(self.cell.0), usize::from(self.cell.1));
        let (x, y) = (usize::from(col) * cw, usize::from(row) * ch);
        (y..(y + ch).min(h)).all(|y| {
            self.pixels.pixels[y * w + x..y * w + (x + cw).min(w)]
                .iter()
                .all(|p| p.a() == 0)
        })
    }
    /// Terminal output for one row of cells, at most `room` wide.
    pub fn row(&self, row: u16, room: u16, out: &mut Vec<u8>) {
        let [_, r, g, b] = self.id.to_be_bytes();
        out.extend(format!("\x1b[0;38;2;{r};{g};{b}m").into_bytes());
        for col in 0..self.size().0.min(room) {
            if self.empty(row, col) {
                out.extend(b"\x1b[C");
                continue;
            }
            let [_, r, g, b] = (u32::from(row) << 12 | u32::from(col)).to_be_bytes();
            out.extend(format!("\x1b[48;2;{r};{g};{b}m{TILE}").into_bytes());
        }
    }
}
/// Picture number, row and column shown by a cell.
pub fn tile(cell: &vt100::Cell) -> Option<(u32, u16, u16)> {
    if !cell.contents().starts_with(TILE) {
        return None;
    }
    match (cell.fgcolor(), cell.bgcolor()) {
        (vt100::Color::Rgb(r, g, b), vt100::Color::Rgb(x, y, z)) => {
            let at = u32::from_be_bytes([0, x, y, z]);
            let id = u32::from_be_bytes([0, r, g, b]);
            Some((id, (at >> 12) as u16, (at & 0xfff) as u16))
        }
        _ => None,
    }
}
/// What a cell means as text. Pictures have none.
pub fn text(cell: &vt100::Cell) -> &str {
    let text = cell.contents();
    if text.starts_with(TILE) {
        ""
    } else {
        text
    }
}

#[derive(Default)]
pub struct Store {
    next: u32,
    list: VecDeque<Arc<Picture>>,
    bytes: usize,
}
impl Store {
    pub fn add(&mut self, pixels: ColorImage, cell: (u16, u16)) -> Arc<Picture> {
        self.next = self.next % 0xff_ffff + 1;
        let picture = Arc::new(Picture {
            id: self.next,
            pixels: Arc::new(pixels),
            cell,
        });
        self.bytes += picture.bytes();
        self.list.push_back(picture.clone());
        while self.bytes > BUDGET || self.list.len() > MAX_PICTURES {
            let Some(old) = self.list.pop_front() else {
                break;
            };
            self.bytes -= old.bytes();
        }
        picture
    }
    pub fn get(&self, id: u32) -> Option<Arc<Picture>> {
        self.list.iter().find(|p| p.id == id).cloned()
    }
    #[cfg(test)]
    pub fn usage(&self) -> (usize, usize) {
        (self.list.len(), self.bytes)
    }
}

/// A sixel picture while its data arrives.
pub struct Sixel {
    rows: Vec<Vec<Color32>>,
    pixels: usize,
    work: usize,
    palette: Vec<Color32>,
    color: usize,
    transparent: bool,
    x: usize,
    y: usize,
    width: usize,
    /// Size announced by the picture.
    raster: (usize, usize),
    /// Height of a pixel in units of its width.
    tall: usize,
    command: u8,
    numbers: [u32; 5],
    index: usize,
}
impl Sixel {
    pub fn new(parameters: &[u8]) -> Self {
        const VT340: [[u8; 3]; 16] = [
            [0, 0, 0],
            [20, 20, 80],
            [80, 13, 13],
            [20, 80, 20],
            [80, 20, 80],
            [20, 80, 80],
            [80, 80, 20],
            [53, 53, 53],
            [26, 26, 26],
            [33, 33, 60],
            [60, 26, 26],
            [33, 60, 33],
            [60, 33, 60],
            [33, 60, 60],
            [60, 60, 33],
            [80, 80, 80],
        ];
        let mut palette: Vec<_> = VT340.iter().map(|c| percent(c.map(u32::from))).collect();
        palette.resize(COLORS, Color32::WHITE);
        Self {
            rows: vec![],
            pixels: 0,
            work: 0,
            palette,
            color: 3,
            transparent: parameters.split(|b| *b == b';').nth(1) == Some(b"1"),
            x: 0,
            y: 0,
            width: 0,
            raster: (0, 0),
            tall: 1,
            command: 0,
            numbers: [0; 5],
            index: 0,
        }
    }
    /// Returns the number of pixels painted, so that the caller can pause.
    pub fn push(&mut self, byte: u8) -> usize {
        if self.command != 0 {
            match byte {
                b'0'..=b'9' => {
                    if let Some(n) = self.numbers.get_mut(self.index) {
                        *n = n.saturating_mul(10).saturating_add(u32::from(byte - b'0'));
                    }
                    return 0;
                }
                b';' => {
                    self.index += 1;
                    return 0;
                }
                b'\r' | b'\n' => return 0,
                _ => {}
            }
        }
        let [n, a, b, c, d] = self.numbers;
        let command = std::mem::take(&mut self.command);
        match command {
            b'#' => {
                self.color = n as usize % COLORS;
                match a {
                    1 => self.palette[self.color] = hls(b, c, d),
                    2 => self.palette[self.color] = percent([b, c, d]),
                    _ => {}
                }
            }
            b'"' if self.rows.is_empty() => {
                self.tall = (n.max(1) / a.max(1)).clamp(1, 10) as usize;
                let (w, h) = (b as usize, c as usize);
                if w <= MAX_SIDE && h <= MAX_SIDE && w * h * self.tall <= MAX_PIXELS {
                    self.raster = (w, h);
                }
            }
            _ => {}
        }
        match byte {
            b'!' | b'#' | b'"' => {
                self.command = byte;
                self.numbers = [0; 5];
                self.index = 0;
            }
            b'$' => self.x = 0,
            b'-' => {
                self.x = 0;
                self.y = (self.y + 6).min(MAX_SIDE);
            }
            b'?'..=b'~' => {
                let count = if command == b'!' { n.max(1) } else { 1 };
                return self.paint(byte - b'?', count as usize);
            }
            _ => {}
        }
        0
    }
    fn paint(&mut self, bits: u8, count: usize) -> usize {
        let start = self.x;
        let end = start.saturating_add(count).min(MAX_SIDE);
        self.x = end;
        if bits == 0 || end == start || self.work > MAX_WORK {
            return 0;
        }
        let color = self.palette[self.color];
        let mut painted = 0;
        for bit in (0..6).filter(|bit| bits >> bit & 1 != 0) {
            let y = self.y + bit;
            if y >= MAX_SIDE {
                break;
            }
            if self.rows.len() <= y {
                self.rows.resize_with(y + 1, Vec::new);
            }
            let row = &mut self.rows[y];
            let more = end.saturating_sub(row.len());
            if self.pixels + more > MAX_PIXELS {
                self.work = usize::MAX;
                return painted;
            }
            self.pixels += more;
            if more > 0 {
                row.resize(end, Color32::TRANSPARENT);
            }
            row[start..end].fill(color);
            painted += end - start;
        }
        self.width = self.width.max(end);
        self.work += painted;
        painted
    }
    pub fn finish(self, background: Color32) -> Option<ColorImage> {
        let width = self.width.max(self.raster.0);
        let height = self.rows.len().max(self.raster.1);
        if width == 0 || height == 0 {
            return None;
        }
        // Short rows do not count above, but the finished picture has only full ones.
        let height = height.min(MAX_PIXELS / width / self.tall);
        let fill = if self.transparent {
            Color32::TRANSPARENT
        } else {
            background
        };
        let mut pixels = Vec::with_capacity(width * height * self.tall);
        for y in 0..height {
            let start = pixels.len();
            let row = self.rows.get(y).map_or(&[][..], |r| &r[..]);
            pixels.extend(row.iter().map(|p| if p.a() == 0 { fill } else { *p }));
            pixels.resize(start + width, fill);
            for _ in 1..self.tall {
                pixels.extend_from_within(start..start + width);
            }
        }
        Some(ColorImage {
            size: [width, height * self.tall],
            pixels,
        })
    }
}
fn percent(rgb: [u32; 3]) -> Color32 {
    let [r, g, b] = rgb.map(|v| ((v.min(100) * 255 + 50) / 100) as u8);
    Color32::from_rgb(r, g, b)
}
/// Hue in degrees with blue at 0, lightness and saturation in percent.
fn hls(h: u32, l: u32, s: u32) -> Color32 {
    let h = ((h % 360 + 240) % 360) as f32 / 60.;
    let (l, s) = (l.min(100) as f32 / 100., s.min(100) as f32 / 100.);
    let c = (1. - (2. * l - 1.).abs()) * s;
    let x = c * (1. - (h % 2. - 1.).abs());
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.),
        1 => (x, c, 0.),
        2 => (0., c, x),
        3 => (0., x, c),
        4 => (x, 0., c),
        _ => (c, 0., x),
    };
    let [r, g, b] = [r, g, b].map(|v| ((v + l - c / 2.) * 255.).round() as u8);
    Color32::from_rgb(r, g, b)
}

/// An iTerm2 `File=` sequence while its data arrives.
#[derive(Default)]
pub struct Inline {
    options: Vec<u8>,
    data: Vec<u8>,
    bits: u32,
    count: u8,
    started: bool,
    broken: bool,
}
impl Inline {
    pub fn push(&mut self, byte: u8) {
        if !self.started {
            if byte == b':' {
                self.started = true;
            } else if self.options.len() < 4096 {
                self.options.push(byte);
            } else {
                self.broken = true;
            }
            return;
        }
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\r' | b'\n' => return,
            _ => {
                self.broken = true;
                return;
            }
        };
        if self.broken || self.data.len() >= MAX_DATA {
            self.broken = true;
            self.data = vec![];
            return;
        }
        self.bits = self.bits << 6 | u32::from(value);
        self.count += 1;
        if self.count > 1 {
            // The first of four digits completes no byte.
            let left = 6 - 2 * (self.count - 1);
            self.data.push((self.bits >> left) as u8);
            self.count %= 4;
        }
    }
    fn option(&self, name: &str) -> Option<&str> {
        std::str::from_utf8(&self.options)
            .ok()?
            .split(';')
            .find_map(|o| o.split_once('=').filter(|(k, _)| *k == name))
            .map(|(_, v)| v)
    }
    /// Decode the image and fit it to a screen of `cols` columns.
    pub fn decode(&self, cell: (u16, u16), rows: u16, cols: u16) -> Option<ColorImage> {
        if self.broken || self.option("inline") != Some("1") {
            return None;
        }
        // The image decoders are not under our control, and their input is hostile.
        catch_unwind(AssertUnwindSafe(|| self.render(cell, rows, cols))).ok()?
    }
    fn render(&self, cell: (u16, u16), rows: u16, cols: u16) -> Option<ColorImage> {
        let mut reader = image::ImageReader::new(Cursor::new(&self.data))
            .with_guessed_format()
            .ok()?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(8192);
        limits.max_image_height = Some(8192);
        limits.max_alloc = Some(64 << 20);
        reader.limits(limits);
        let picture = reader.decode().ok()?;
        let (w, h) = (picture.width() as f32, picture.height() as f32);
        let room = (
            f32::from(cell.0) * f32::from(cols),
            f32::from(cell.1) * f32::from(rows),
        );
        let wanted = |name: &str, cell: u16, room: f32| -> Option<f32> {
            let value = self.option(name)?;
            let number = |text: &str| text.parse::<u32>().ok().map(|n| n as f32);
            if let Some(n) = value.strip_suffix("px") {
                number(n)
            } else if let Some(n) = value.strip_suffix('%') {
                Some(number(n)? * room / 100.)
            } else {
                Some(number(value)? * f32::from(cell))
            }
        };
        let (width, height) = (
            wanted("width", cell.0, room.0),
            wanted("height", cell.1, room.1),
        );
        let (mut x, mut y) = match (width, height) {
            (None, None) => (1., 1.),
            (Some(a), None) => (a / w, a / w),
            (None, Some(b)) => (b / h, b / h),
            (Some(a), Some(b)) => (a / w, b / h),
        };
        if self.option("preserveAspectRatio") != Some("0") {
            x = x.min(y);
            y = x;
        }
        let limit = (room.0 / (w * x))
            .min(MAX_SIDE as f32 / (h * y))
            .min((MAX_PIXELS as f32 / (w * x * h * y)).sqrt())
            .min(1.);
        let side = |v: f32| (v as u32).clamp(1, MAX_SIDE as u32);
        let size = (side((w * x * limit).round()), side((h * y * limit).round()));
        let mut picture = picture.into_rgba8();
        if size.0 < picture.width() && size.1 < picture.height() {
            picture = image::imageops::thumbnail(&picture, size.0, size.1);
        } else if size != picture.dimensions() {
            let filter = image::imageops::FilterType::Triangle;
            picture = image::imageops::resize(&picture, size.0, size.1, filter);
        }
        Some(ColorImage::from_rgba_unmultiplied(
            [size.0 as usize, size.1 as usize],
            &picture,
        ))
    }
}
/// How programs send a picture through the terminal.
pub fn base64(data: &[u8]) -> String {
    const DIGITS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::new();
    for part in data.chunks(3) {
        let byte = |i: usize| u32::from(*part.get(i).unwrap_or(&0));
        let bits = byte(0) << 16 | byte(1) << 8 | byte(2);
        for i in 0..=part.len() {
            text.push(char::from(DIGITS[(bits >> (18 - 6 * i) & 63) as usize]));
        }
    }
    text
}
