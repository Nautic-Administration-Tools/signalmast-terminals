//! Colors, keyword highlighting and row layout. A row is laid out once and reused until its
//! cells change.
use super::image;
use eframe::{
    egui::{
        emath::GuiRounding,
        epaint::{text::Fonts, QuadraticBezierShape},
        pos2,
        text::LayoutJob,
        vec2, Color32, FontId, Galley, Mesh, Painter, Pos2, Rect, Shape, Stroke, TextFormat,
        TextureId, Vec2,
    },
    epaint,
};
use std::sync::Arc;

pub struct Scheme {
    pub background: u32,
    pub foreground: u32,
    pub cursor: u32,
    pub selection: u32,
    ansi: [u32; 16],
    /// Solarized uses the bright colors for shades of gray.
    bright_bold: bool,
}
/// Names accepted in `Prefs::scheme`. The first is the default.
pub const SCHEMES: &[&str] = &[
    "Signalmast",
    "Campbell",
    "Dracula",
    "Gruvbox Dark",
    "Monokai",
    "Nord",
    "One Dark",
    "Solarized Dark",
    "Solarized Light",
    "Tango",
];
const SOLARIZED: [u32; 16] = [
    0x073642, 0xdc322f, 0x859900, 0xb58900, 0x268bd2, 0xd33682, 0x2aa198, 0xeee8d5, 0x002b36,
    0xcb4b16, 0x586e75, 0x657b83, 0x839496, 0x6c71c4, 0x93a1a1, 0xfdf6e3,
];
const fn scheme(
    [background, foreground, cursor, selection]: [u32; 4],
    ansi: [u32; 16],
    bright_bold: bool,
) -> Scheme {
    Scheme {
        background,
        foreground,
        cursor,
        selection,
        ansi,
        bright_bold,
    }
}
static COLORS: [Scheme; SCHEMES.len()] = [
    scheme(
        [0x0f151f, 0xdee6f0, 0xffffff, 0x2d5284],
        [
            0x151a24, 0xe76570, 0x88cc87, 0xe5bc77, 0x709aef, 0xcb86ed, 0x54c8d1, 0xc7d1dc,
            0x747f93, 0xff8590, 0xaff1a5, 0xffdc90, 0x94bbff, 0xeab1ff, 0x88eff3, 0xffffff,
        ],
        true,
    ),
    scheme(
        [0x0c0c0c, 0xcccccc, 0xffffff, 0x264f78],
        [
            0x0c0c0c, 0xc50f1f, 0x13a10e, 0xc19c00, 0x0037da, 0x881798, 0x3a96dd, 0xcccccc,
            0x767676, 0xe74856, 0x16c60c, 0xf9f1a5, 0x3b78ff, 0xb4009e, 0x61d6d6, 0xf2f2f2,
        ],
        true,
    ),
    scheme(
        [0x282a36, 0xf8f8f2, 0xf8f8f2, 0x44475a],
        [
            0x21222c, 0xff5555, 0x50fa7b, 0xf1fa8c, 0xbd93f9, 0xff79c6, 0x8be9fd, 0xf8f8f2,
            0x6272a4, 0xff6e6e, 0x69ff94, 0xffffa5, 0xd6acff, 0xff92df, 0xa4ffff, 0xffffff,
        ],
        true,
    ),
    scheme(
        [0x282828, 0xebdbb2, 0xebdbb2, 0x504945],
        [
            0x282828, 0xcc241d, 0x98971a, 0xd79921, 0x458588, 0xb16286, 0x689d6a, 0xa89984,
            0x928374, 0xfb4934, 0xb8bb26, 0xfabd2f, 0x83a598, 0xd3869b, 0x8ec07c, 0xebdbb2,
        ],
        true,
    ),
    scheme(
        [0x272822, 0xf8f8f2, 0xf8f8f0, 0x49483e],
        [
            0x272822, 0xf92672, 0xa6e22e, 0xf4bf75, 0x66d9ef, 0xae81ff, 0xa1efe4, 0xf8f8f2,
            0x75715e, 0xf92672, 0xa6e22e, 0xf4bf75, 0x66d9ef, 0xae81ff, 0xa1efe4, 0xf9f8f5,
        ],
        true,
    ),
    scheme(
        [0x2e3440, 0xd8dee9, 0xd8dee9, 0x434c5e],
        [
            0x3b4252, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x88c0d0, 0xe5e9f0,
            0x4c566a, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x8fbcbb, 0xeceff4,
        ],
        true,
    ),
    scheme(
        [0x282c34, 0xabb2bf, 0x528bff, 0x3e4451],
        [
            0x282c34, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xabb2bf,
            0x5c6370, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xffffff,
        ],
        true,
    ),
    scheme([0x002b36, 0x839496, 0x93a1a1, 0x0d4a5a], SOLARIZED, false),
    scheme([0xfdf6e3, 0x657b83, 0x586e75, 0xd5cfb8], SOLARIZED, false),
    scheme(
        [0x000000, 0xd3d7cf, 0xffffff, 0x204a87],
        [
            0x2e3436, 0xcc0000, 0x4e9a06, 0xc4a000, 0x3465a4, 0x75507b, 0x06989a, 0xd3d7cf,
            0x555753, 0xef2929, 0x8ae234, 0xfce94f, 0x729fcf, 0xad7fa8, 0x34e2e2, 0xeeeeec,
        ],
        true,
    ),
];
pub fn rgb(value: u32) -> Color32 {
    let [_, r, g, b] = value.to_be_bytes();
    Color32::from_rgb(r, g, b)
}
pub fn find(name: &str) -> &'static Scheme {
    let i = SCHEMES
        .iter()
        .position(|s| s.eq_ignore_ascii_case(name))
        .unwrap_or(0);
    &COLORS[i]
}
impl Scheme {
    /// Foreground, background and cursor for color queries.
    pub fn report(&self) -> [[u8; 3]; 3] {
        [self.foreground, self.background, self.cursor].map(|c| {
            let [_, r, g, b] = c.to_be_bytes();
            [r, g, b]
        })
    }
    fn color(&self, value: vt100::Color, default: u32, bold: bool) -> Color32 {
        match value {
            vt100::Color::Default => rgb(default),
            vt100::Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
            vt100::Color::Idx(i @ 0..=15) => {
                rgb(self.ansi[usize::from(if bold && self.bright_bold { i | 8 } else { i })])
            }
            vt100::Color::Idx(i @ 16..=231) => {
                let n = i - 16;
                let component = |x| if x == 0 { 0 } else { 55 + 40 * x };
                Color32::from_rgb(component(n / 36), component(n / 6 % 6), component(n % 6))
            }
            vt100::Color::Idx(i) => Color32::from_gray(8 + (i - 232) * 10),
        }
    }
}

/// Web addresses in a line, as character ranges.
pub fn urls(text: &[char]) -> Vec<(usize, usize)> {
    let mut found = vec![];
    let mut i = 0;
    while i < text.len() {
        let rest = &text[i..];
        let prefix = ["https://", "http://"].into_iter().find(|p| {
            rest.len() > p.len()
                && p.chars()
                    .zip(rest)
                    .all(|(a, b)| a == b.to_ascii_lowercase())
        });
        let Some(prefix) = prefix.filter(|_| i == 0 || !text[i - 1].is_alphanumeric()) else {
            i += 1;
            continue;
        };
        let mut end = i + rest
            .iter()
            .position(|c| !c.is_ascii_graphic() || "\"<>\\^`{|}".contains(*c))
            .unwrap_or(rest.len());
        let start = i + prefix.len();
        while end > start {
            let count = |c| text[i..end].iter().filter(|x| **x == c).count();
            let trailing = match text[end - 1] {
                '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' => true,
                ')' => count(')') > count('('),
                ']' => count(']') > count('['),
                _ => false,
            };
            if !trailing {
                break;
            }
            end -= 1;
        }
        if end > start && (text[start].is_ascii_alphanumeric() || text[start] == '[') {
            found.push((i, end));
        }
        i = end.max(i + 1);
    }
    found
}
fn address(word: &str) -> bool {
    let (host, port) = word.split_once(':').unwrap_or((word, "1"));
    let number = |s: &str, max: u32| {
        !s.is_empty()
            && s.len() <= 5
            && s.bytes().all(|b| b.is_ascii_digit())
            && s.parse().is_ok_and(|n: u32| n <= max)
    };
    host.split('.').count() == 4
        && host.split('.').all(|p| p.len() <= 3 && number(p, 255))
        && number(port, 65535)
}
/// Ranges to color, with the ANSI color to use.
pub fn highlights(text: &[char]) -> Vec<(usize, usize, usize)> {
    let mut found: Vec<_> = urls(text).into_iter().map(|(a, b)| (a, b, 4)).collect();
    let links = found.len();
    let open = |c: char| c.is_whitespace() || "[](){}<>:;,\"'=!|*".contains(c);
    let mut i = 0;
    while i < text.len() {
        if !text[i].is_ascii_alphanumeric() {
            i += 1;
            continue;
        }
        let start = i;
        while i < text.len() && (text[i].is_alphanumeric() || "._-/\\@".contains(text[i])) {
            i += 1;
        }
        if start > 0 && !open(text[start - 1]) {
            continue;
        }
        if found[..links]
            .iter()
            .any(|(a, b, _)| (*a..*b).contains(&start))
        {
            continue;
        }
        let mut end = i;
        while text[end - 1] == '.' {
            end -= 1;
        }
        if end - start > 24 {
            continue;
        }
        let mut word: String = text[start..end].iter().collect();
        word.make_ascii_lowercase();
        if word.starts_with(|c: char| c.is_ascii_digit()) {
            // Include a port.
            if text.get(end) == Some(&':') {
                let digits = text[end + 1..]
                    .iter()
                    .take_while(|c| c.is_ascii_digit())
                    .count();
                if digits > 0 {
                    let port: String = text[end..end + 1 + digits].iter().collect();
                    if address(&(word.clone() + &port)) {
                        word += &port;
                        end += 1 + digits;
                        i = end;
                    }
                }
            }
            if address(&word) {
                found.push((start, end, 6));
            }
            continue;
        }
        let color = match word.as_str() {
            "error" | "errors" | "fail" | "failed" | "failure" | "fatal" | "critical" | "panic"
            | "denied" | "refused" => 1,
            "warn" | "warning" | "warnings" | "deprecated" => 3,
            "ok" | "success" | "successful" | "succeeded" | "passed" => 2,
            _ => continue,
        };
        found.push((start, end, color));
    }
    found
}

pub struct Metrics {
    pub font: FontId,
    pub cell: Vec2,
    pub pixel: f32,
}
impl Metrics {
    /// egui advances by whole pixels, so less than one pixel still adds up over a row.
    fn pixels(&self, points: f32) -> i32 {
        (points / self.pixel).round() as i32
    }
}
struct Run {
    col: u16,
    offset: Vec2,
    galley: Arc<Galley>,
    bold: bool,
}
/// A laid out row. Positions are relative to its first cell.
#[derive(Default)]
pub struct Row {
    pub cells: Vec<vt100::Cell>,
    ready: bool,
    fills: Vec<(u16, u16, Color32)>,
    runs: Vec<Run>,
    lines: Vec<(u16, u16, Color32)>,
    /// Lines and blocks. One mesh for all, because a screen can have ten thousand of them.
    boxes: Mesh,
    /// Round corners and prompt separators.
    curves: Vec<Shape>,
    pub tiles: Vec<Tiles>,
}
/// Neighboring cells that show one part of a picture.
#[derive(Clone, Copy)]
pub struct Tiles {
    pub picture: u32,
    /// First cell on screen, and the row and column inside the picture.
    col: u16,
    from: (u16, u16),
    count: u16,
}
#[derive(Clone, Copy, PartialEq)]
struct Style {
    color: Color32,
    italic: bool,
}
struct Builder {
    col: u16,
    bold: bool,
    text: String,
    sections: Vec<(usize, Style)>,
    spaces: usize,
}
impl Row {
    pub fn stale(&mut self) {
        self.ready = false;
    }
    pub fn set(&mut self, cells: Vec<vt100::Cell>) {
        if self.cells != cells {
            self.cells = cells;
            self.ready = false;
        }
    }
    pub fn layout(&mut self, fonts: &Fonts, metrics: &Metrics, scheme: &Scheme, highlight: bool) {
        if std::mem::replace(&mut self.ready, true) {
            return;
        }
        self.fills.clear();
        self.runs.clear();
        self.lines.clear();
        self.boxes.clear();
        self.curves.clear();
        self.tiles.clear();
        let mut marks = vec![];
        if highlight {
            let text: Vec<char> = self
                .cells
                .iter()
                .map(|c| image::text(c).chars().next().unwrap_or(' '))
                .collect();
            marks = highlights(&text);
        }
        let mut open: Option<Builder> = None;
        for (i, cell) in self.cells.iter().enumerate() {
            if cell.is_wide_continuation() {
                continue;
            }
            let col = i as u16;
            if let Some((picture, row, part)) = image::tile(cell) {
                match self.tiles.last_mut() {
                    Some(t)
                        if t.picture == picture
                            && t.col + t.count == col
                            && (t.from.0, t.from.1 + t.count) == (row, part) =>
                    {
                        t.count += 1
                    }
                    _ => self.tiles.push(Tiles {
                        picture,
                        col,
                        from: (row, part),
                        count: 1,
                    }),
                }
                if let Some(run) = &mut open {
                    run.spaces += 1;
                }
                continue;
            }
            let width = 1 + u16::from(cell.is_wide());
            let mut color = scheme.color(cell.fgcolor(), scheme.foreground, cell.bold());
            let mut fill = scheme.color(cell.bgcolor(), scheme.background, false);
            let plain = cell.fgcolor() == vt100::Color::Default
                && cell.bgcolor() == vt100::Color::Default
                && !cell.inverse();
            if plain {
                if let Some((.., ansi)) = marks.iter().find(|(a, b, _)| (*a..*b).contains(&i)) {
                    color = rgb(scheme.ansi[*ansi]);
                }
            }
            if cell.inverse() {
                std::mem::swap(&mut color, &mut fill);
            }
            if cell.dim() {
                color = blend(color, fill, 0.45);
            }
            if fill != rgb(scheme.background) {
                extend(&mut self.fills, col, width, fill);
            }
            if cell.underline() {
                extend(&mut self.lines, col, width, color);
            }
            let text = cell.contents();
            if text.is_empty() || text == " " {
                if let Some(run) = &mut open {
                    run.spaces += 1;
                }
                continue;
            }
            let c = text.chars().next().unwrap_or(' ');
            let single = text.len() == c.len_utf8();
            if single && drawn(c) {
                let place = cells(Pos2::ZERO, col, 1, metrics);
                draw(
                    &mut self.boxes,
                    &mut self.curves,
                    place,
                    c,
                    color,
                    metrics.pixel,
                );
                flush(&mut open, &mut self.runs, fonts, metrics);
                continue;
            }
            let style = Style {
                color,
                italic: cell.italic(),
            };
            let fits = single
                && width == 1
                && (c.is_ascii()
                    || metrics.pixels(fonts.glyph_width(&metrics.font, c))
                        == metrics.pixels(metrics.cell.x));
            if fits {
                if open.as_ref().is_some_and(|run| run.bold != cell.bold()) {
                    flush(&mut open, &mut self.runs, fonts, metrics);
                }
                let run = open.get_or_insert_with(|| Builder {
                    col,
                    bold: cell.bold(),
                    text: String::new(),
                    sections: vec![],
                    spaces: 0,
                });
                for _ in 0..std::mem::take(&mut run.spaces) {
                    run.text.push(' ');
                }
                if run.sections.last().is_none_or(|(_, s)| *s != style) {
                    run.sections.push((run.text.len(), style));
                }
                run.text.push(c);
                continue;
            }
            // Fallback fonts have other widths. Center these glyphs in their own cells.
            flush(&mut open, &mut self.runs, fonts, metrics);
            let (galley, offset) = glyph(
                fonts,
                metrics,
                text,
                f32::from(width),
                style.color,
                style.italic,
            );
            self.runs.push(Run {
                col,
                offset,
                galley,
                bold: cell.bold(),
            });
        }
        flush(&mut open, &mut self.runs, fonts, metrics);
    }
    pub fn paint_fills(&self, painter: &Painter, at: Pos2, metrics: &Metrics) {
        for (col, width, color) in &self.fills {
            painter.rect_filled(cells(at, *col, *width, metrics), 0., *color);
        }
    }
    pub fn paint_text(&self, painter: &Painter, at: Pos2, metrics: &Metrics) {
        for run in &self.runs {
            let pos = at + vec2(f32::from(run.col) * metrics.cell.x, 0.) + run.offset;
            painter.galley(pos, run.galley.clone(), Color32::PLACEHOLDER);
            if run.bold {
                // The bundled font has no bold face.
                let pos = pos + vec2(metrics.pixel, 0.);
                painter.galley(pos, run.galley.clone(), Color32::PLACEHOLDER);
            }
        }
        if !self.boxes.is_empty() {
            let mut boxes = self.boxes.clone();
            boxes.translate(at.to_vec2());
            painter.add(boxes);
        }
        for curve in &self.curves {
            let mut curve = curve.clone();
            curve.translate(at.to_vec2());
            painter.add(curve);
        }
        for (col, width, color) in &self.lines {
            underline(painter, cells(at, *col, *width, metrics), *color, metrics);
        }
    }
}
impl Tiles {
    pub fn paint(
        &self,
        painter: &Painter,
        at: Pos2,
        metrics: &Metrics,
        picture: &image::Picture,
        texture: TextureId,
    ) {
        let part = |cell: u16, count: u16, size: u16, side: usize| {
            let start = usize::from(cell) * usize::from(size);
            let end = (start + usize::from(count) * usize::from(size)).min(side);
            (start < end).then(|| {
                let length = (end - start) as f32 / f32::from(size);
                (start as f32 / side as f32, end as f32 / side as f32, length)
            })
        };
        let [width, height] = picture.pixels.size;
        let (Some((left, right, w)), Some((top, bottom, h))) = (
            part(self.from.1, self.count, picture.cell.0, width),
            part(self.from.0, 1, picture.cell.1, height),
        ) else {
            return;
        };
        let min = cells(at, self.col, 1, metrics).min;
        let place = Rect::from_min_size(min, vec2(w * metrics.cell.x, h * metrics.cell.y));
        let mut mesh = Mesh::with_texture(texture);
        let source = Rect::from_min_max(pos2(left, top), pos2(right, bottom));
        mesh.add_rect_with_uv(place, source, Color32::WHITE);
        painter.add(mesh);
    }
}
pub fn underline(painter: &Painter, rect: Rect, color: Color32, metrics: &Metrics) {
    let y = rect.max.y - metrics.pixel;
    painter.rect_filled(
        Rect::from_min_max(pos2(rect.min.x, y - metrics.pixel), pos2(rect.max.x, y)),
        0.,
        color,
    );
}
pub fn cells(at: Pos2, col: u16, width: u16, metrics: &Metrics) -> Rect {
    Rect::from_min_size(
        at + vec2(f32::from(col) * metrics.cell.x, 0.),
        vec2(f32::from(width) * metrics.cell.x, metrics.cell.y),
    )
}
/// Lay out one cell and center it, shrinking glyphs that are too wide.
pub fn glyph(
    fonts: &Fonts,
    metrics: &Metrics,
    text: &str,
    width: f32,
    color: Color32,
    italics: bool,
) -> (Arc<Galley>, Vec2) {
    let room = width * metrics.cell.x;
    // Accents that no font has would show as extra boxes.
    let text: String = text
        .char_indices()
        .filter(|(i, c)| *i == 0 || fonts.has_glyph(&metrics.font, *c))
        .map(|(_, c)| c)
        .collect();
    let mut font = metrics.font.clone();
    let advance = text
        .chars()
        .map(|c| fonts.glyph_width(&font, c))
        .fold(0., f32::max);
    if advance > room + metrics.pixel {
        font.size *= room / advance;
    }
    let format = TextFormat {
        italics,
        ..TextFormat::simple(font, color)
    };
    let galley = fonts.layout_job(LayoutJob::single_section(text, format));
    let offset = vec2(
        ((room - galley.size().x) / 2.).max(0.),
        ((metrics.cell.y - galley.size().y) / 2.).max(0.),
    );
    (galley, offset)
}
fn extend(list: &mut Vec<(u16, u16, Color32)>, col: u16, width: u16, color: Color32) {
    match list.last_mut() {
        Some(last) if last.0 + last.1 == col && last.2 == color => last.1 += width,
        _ => list.push((col, width, color)),
    }
}
fn flush(open: &mut Option<Builder>, runs: &mut Vec<Run>, fonts: &Fonts, metrics: &Metrics) {
    let Some(run) = open.take() else { return };
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    for (i, (start, style)) in run.sections.iter().enumerate() {
        let end = run.sections.get(i + 1).map_or(run.text.len(), |s| s.0);
        let format = TextFormat {
            italics: style.italic,
            ..TextFormat::simple(metrics.font.clone(), style.color)
        };
        job.append(&run.text[*start..end], 0., format);
    }
    runs.push(Run {
        col: run.col,
        offset: Vec2::ZERO,
        galley: fonts.layout_job(job),
        bold: run.bold,
    });
}
fn blend(a: Color32, b: Color32, t: f32) -> Color32 {
    let mix = |x: u8, y: u8| (f32::from(x) * (1. - t) + f32::from(y) * t) as u8;
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

/// Line and block characters are drawn, so that they join between cells.
fn drawn(c: char) -> bool {
    matches!(c, '\u{2580}'..='\u{259f}' | '╭'..='╰' | '\u{e0b0}'..='\u{e0b3}') || arms(c).is_some()
}
/// Left, right, up and down: 1 light, 2 heavy, 3 double.
fn arms(c: char) -> Option<[u8; 4]> {
    const TABLES: [(&str, u8); 3] = [
        ("─│┌┐└┘├┤┬┴┼╴╶╵╷", 1),
        ("━┃┏┓┗┛┣┫┳┻╋╸╺╹╻", 2),
        ("═║╔╗╚╝╠╣╦╩╬", 3),
    ];
    const SHAPES: [[u8; 4]; 15] = [
        [1, 1, 0, 0],
        [0, 0, 1, 1],
        [0, 1, 0, 1],
        [1, 0, 0, 1],
        [0, 1, 1, 0],
        [1, 0, 1, 0],
        [0, 1, 1, 1],
        [1, 0, 1, 1],
        [1, 1, 0, 1],
        [1, 1, 1, 0],
        [1, 1, 1, 1],
        [1, 0, 0, 0],
        [0, 1, 0, 0],
        [0, 0, 1, 0],
        [0, 0, 0, 1],
    ];
    if !('\u{2500}'..='\u{257f}').contains(&c) {
        return None;
    }
    TABLES.iter().find_map(|(set, weight)| {
        let i = set.chars().position(|x| x == c)?;
        Some(SHAPES[i].map(|arm| arm * weight))
    })
}
/// `r` is relative to the first cell of the row, which is on a whole pixel.
fn draw(boxes: &mut Mesh, curves: &mut Vec<Shape>, r: Rect, c: char, color: Color32, pixel: f32) {
    let mut fill = |x0: f32, y0: f32, x1: f32, y1: f32| {
        // egui rounds single rectangles to whole pixels, but not a mesh.
        let rect = Rect::from_min_max(pos2(x0, y0), pos2(x1, y1)).round_to_pixels(1. / pixel);
        if rect.is_positive() {
            boxes.add_colored_rect(rect, color);
        }
    };
    // Whole pixels can come out a little smaller, which would move the line in some columns.
    let snap = |v: f32| (v / pixel + 0.01).floor() * pixel;
    let center = pos2(
        r.min.x + snap(r.width() / 2.),
        r.min.y + snap(r.height() / 2.),
    );
    let light = (snap(r.width() / 8.)).max(pixel);
    if let Some([left, right, up, down]) = arms(c) {
        let weight = left | right | up | down;
        if weight == 3 {
            let gap = (light * 1.5 / pixel - 0.01).ceil() * pixel;
            // Each stroke stops at the perpendicular arm on its own side.
            for (side, blocked_v, blocked_h) in [(-1., up, left), (1., down, right)] {
                let y = center.y + side * gap;
                let x = center.x + side * gap;
                let inner = |blocked: u8| if blocked > 0 { gap } else { -gap };
                if right > 0 {
                    fill(center.x + inner(blocked_v), y, r.max.x, y + light);
                }
                if left > 0 {
                    fill(r.min.x, y, center.x - inner(blocked_v) + light, y + light);
                }
                if down > 0 {
                    fill(x, center.y + inner(blocked_h), x + light, r.max.y);
                }
                if up > 0 {
                    fill(x, r.min.y, x + light, center.y - inner(blocked_h) + light);
                }
            }
            return;
        }
        let size = if weight == 2 { light * 2. } else { light };
        let (x, y) = (center.x, center.y);
        if left > 0 {
            fill(r.min.x, y, x + size, y + size);
        }
        if right > 0 {
            fill(x, y, r.max.x, y + size);
        }
        if up > 0 {
            fill(x, r.min.y, x + size, y + size);
        }
        if down > 0 {
            fill(x, y, x + size, r.max.y);
        }
        return;
    }
    if let '╭'..='╰' = c {
        let middle = center + vec2(light / 2., light / 2.);
        let (x, y) = match c {
            '╭' => (r.max.x, r.max.y),
            '╮' => (r.min.x, r.max.y),
            '╯' => (r.min.x, r.min.y),
            _ => (r.max.x, r.min.y),
        };
        curves.push(Shape::from(QuadraticBezierShape::from_points_stroke(
            [pos2(middle.x, y), middle, pos2(x, middle.y)],
            false,
            Color32::TRANSPARENT,
            epaint::PathStroke::from(Stroke::new(light, color)),
        )));
        return;
    }
    if let '\u{e0b0}'..='\u{e0b3}' = c {
        // Prompt separators of Powerline: triangles to the right and left, filled or open.
        let (base, tip) = match c {
            '\u{e0b0}' | '\u{e0b1}' => (r.min.x, r.max.x),
            _ => (r.max.x, r.min.x),
        };
        let points = vec![
            pos2(base, r.min.y),
            pos2(tip, r.center().y),
            pos2(base, r.max.y),
        ];
        curves.push(if matches!(c, '\u{e0b0}' | '\u{e0b2}') {
            Shape::convex_polygon(points, color, Stroke::NONE)
        } else {
            Shape::line(points, Stroke::new(light, color))
        });
        return;
    }
    let n = c as u32;
    if let 0x2591..=0x2593 = n {
        let shade = color.gamma_multiply((n - 0x2590) as f32 / 4.);
        boxes.add_colored_rect(r.round_to_pixels(1. / pixel), shade);
        return;
    }
    let mut part = |x0: f32, y0: f32, x1: f32, y1: f32| {
        let at = |x: f32, y: f32| r.min + vec2(x * r.width(), y * r.height());
        let (min, max) = (at(x0, y0), at(x1, y1));
        fill(min.x, min.y, max.x, max.y);
    };
    match n {
        0x2580 => part(0., 0., 1., 0.5),
        0x2581..=0x2588 => part(0., 1. - (n - 0x2580) as f32 / 8., 1., 1.),
        0x2589..=0x258f => part(0., 0., (0x2590 - n) as f32 / 8., 1.),
        0x2590 => part(0.5, 0., 1., 1.),
        0x2594 => part(0., 0., 1., 0.125),
        0x2595 => part(0.875, 0., 1., 1.),
        _ => {
            // Quadrants: upper left, upper right, lower left, lower right.
            const PARTS: [u8; 10] = [
                0b0010, 0b0001, 0b1000, 0b1011, 0b1001, 0b1110, 0b1101, 0b0100, 0b0110, 0b0111,
            ];
            let bits = PARTS[(n - 0x2596) as usize % PARTS.len()];
            for (bit, x, y) in [(8, 0., 0.), (4, 0.5, 0.), (2, 0., 0.5), (1, 0.5, 0.5)] {
                if bits & bit != 0 {
                    part(x, y, x + 0.5, y + 0.5);
                }
            }
        }
    }
}
