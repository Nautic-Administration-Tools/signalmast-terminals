//! The screen model shared by the reader thread and the window. All output, from a PTY or a
//! built-in client, enters through [`Shared::feed`].
use super::{
    image::{self, Inline, Sixel, Store},
    log::Log,
};
use eframe::egui::{self, Color32, ColorImage};
use std::{
    collections::{hash_map::DefaultHasher, BTreeMap},
    hash::{Hash, Hasher},
    num::NonZeroU16,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Mutex, MutexGuard, OnceLock,
    },
    thread,
    time::{Duration, Instant},
};

/// Position in the whole output: line number since the session started, and column.
pub type Point = (u64, u16);
/// Line number of the first row of the alternate screen, far away from normal output.
pub const ALTERNATE: u64 = 1 << 48;
/// Output handled per lock, so the window never waits long for the screen.
const CHUNK: usize = 8192;
/// Clearing and scrolling cost far more than their few bytes suggest.
const HEAVY: usize = 64;
const MAX_REPEAT: u32 = 2000;
const MAX_OSC: usize = 8192;
const MAX_REPLIES: usize = 4096;
/// Picture pixels that count as one heavy sequence.
const PAINTED: usize = 65536;
/// How long the Windows console host may take to redraw after a resize.
const REDRAW: Duration = Duration::from_millis(500);

/// Bounds hostile sequences before they reach vt100 and adds the DEC line drawing set.
#[derive(Default)]
pub struct Filter {
    state: State,
    number: u32,
    length: usize,
    graphics: [bool; 2],
    shift: usize,
    /// Bytes of `EMOJI` seen so far.
    held: usize,
    picture: Option<Item>,
    /// Parameters of the device control string.
    parameters: Vec<u8>,
    painted: usize,
    /// A complete picture. Feeding stops there, so that it gets its place in the text.
    done: Option<Item>,
}
enum Item {
    Sixel(Box<Sixel>),
    Inline(Box<Inline>),
}
/// The emoji variation selector. Most programs count such characters as one column, and
/// vt100 0.18 panics after it widens one in the last column.
const EMOJI: [u8; 3] = [0xef, 0xb8, 0x8f];
/// Start of an iTerm2 inline image, after the escape.
const FILE: &[u8] = b"1337;File=";
#[derive(Default, Clone, Copy, PartialEq)]
enum State {
    #[default]
    Ground,
    Escape,
    Charset(Option<usize>),
    Csi,
    Osc,
    SkipOsc,
    /// The parameters of a device control string.
    Dcs,
    /// Picture data, and the escape that may end it.
    Picture,
    PictureEnd,
    Text,
}
impl Filter {
    /// True when vt100 is not inside a sequence.
    pub fn ground(&self) -> bool {
        matches!(
            self.state,
            State::Ground | State::Picture | State::PictureEnd
        )
    }
    /// Handle one byte while a picture arrives. Returns false when the picture ended early and
    /// the byte still has to be handled.
    fn picture(&mut self, byte: u8, out: &mut Vec<u8>) -> bool {
        let sixel = matches!(self.picture, Some(Item::Sixel(_)));
        if self.state == State::PictureEnd {
            if byte == b'\\' {
                self.done = self.picture.take();
                self.state = State::Ground;
                return true;
            }
            // Another sequence cuts the picture off.
            self.picture = None;
            out.push(0x1b);
            self.state = State::Escape;
            return false;
        }
        match byte {
            0x1b => self.state = State::PictureEnd,
            0x18 | 0x1a => {
                self.picture = None;
                self.state = State::Ground;
            }
            7 if !sixel => {
                self.done = self.picture.take();
                self.state = State::Ground;
            }
            _ => match &mut self.picture {
                Some(Item::Sixel(picture)) => self.painted += picture.push(byte),
                Some(Item::Inline(picture)) => picture.push(byte),
                None => self.state = State::Ground,
            },
        }
        true
    }
    /// Copy filtered input to `out` and return how much input was used.
    pub fn feed(&mut self, input: &[u8], out: &mut Vec<u8>) -> usize {
        let mut heavy = 0;
        let mut i = 0;
        while i < input.len() && heavy < HEAVY && self.done.is_none() {
            if self.state == State::Ground && !self.graphics[self.shift] && self.held == 0 {
                let plain = input[i..]
                    .iter()
                    .position(|b| matches!(b, 0x0e | 0x0f | 0x1b | 0xef))
                    .unwrap_or(input.len() - i);
                out.extend_from_slice(&input[i..i + plain]);
                i += plain;
                if i == input.len() {
                    break;
                }
            }
            let byte = input[i];
            i += 1;
            if matches!(self.state, State::Picture | State::PictureEnd) {
                let used = self.picture(byte, out);
                heavy += self.painted / PAINTED;
                self.painted %= PAINTED;
                if used {
                    continue;
                }
            }
            if self.state == State::Ground {
                if byte == EMOJI[self.held] {
                    self.held = (self.held + 1) % EMOJI.len();
                    continue;
                }
                out.extend_from_slice(&EMOJI[..std::mem::take(&mut self.held)]);
                if byte == EMOJI[0] {
                    self.held = 1;
                    continue;
                }
            }
            if matches!(byte, 0x18 | 0x1a) {
                self.state = State::Ground;
                out.push(byte);
                continue;
            }
            if byte == 0x1b {
                self.state = State::Escape;
                out.push(byte);
                continue;
            }
            match self.state {
                State::Ground => match byte {
                    0x0e | 0x0f => self.shift = usize::from(byte == 0x0e),
                    0x60..=0x7e if self.graphics[self.shift] => {
                        const LINES: &str = "◆▒␉␌␍␊°±␤␋┘┐┌└┼⎺⎻─⎼⎽├┤┴┬│≤≥π≠£·";
                        let c = LINES.chars().nth(usize::from(byte - 0x60)).unwrap_or(' ');
                        out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
                    }
                    _ => out.push(byte),
                },
                State::Escape => {
                    out.push(byte);
                    self.number = 0;
                    self.length = 0;
                    self.state = match byte {
                        b'[' => State::Csi,
                        b']' => State::Osc,
                        b'P' => {
                            self.parameters.clear();
                            State::Dcs
                        }
                        b'X' | b'^' | b'_' => State::Text,
                        b'(' => State::Charset(Some(0)),
                        b')' => State::Charset(Some(1)),
                        0x20..=0x2f => State::Charset(None),
                        // Controls run without ending the sequence.
                        0..=0x1f => State::Escape,
                        b'c' => {
                            heavy += 1;
                            self.graphics = [false; 2];
                            self.shift = 0;
                            State::Ground
                        }
                        _ => State::Ground,
                    }
                }
                State::Charset(slot) => {
                    out.push(byte);
                    if byte >= 0x30 {
                        if let Some(slot) = slot {
                            self.graphics[slot] = byte == b'0';
                        }
                        self.state = State::Ground;
                    }
                }
                State::Csi => match byte {
                    b'0'..=b'9' => {
                        self.number = self
                            .number
                            .saturating_mul(10)
                            .saturating_add(u32::from(byte - b'0'));
                        out.push(byte);
                    }
                    b'b' if self.number > MAX_REPEAT => {
                        out.push(0x18);
                        self.state = State::Ground;
                    }
                    0x40..=0x7e => {
                        heavy += usize::from(matches!(
                            byte,
                            b'J' | b'L' | b'M' | b'S' | b'T' | b'b' | b'h' | b'l'
                        ));
                        out.push(byte);
                        self.state = State::Ground;
                    }
                    _ => {
                        self.number = 0;
                        out.push(byte);
                    }
                },
                State::Osc => {
                    self.length += 1;
                    if self.length > MAX_OSC {
                        // vt100 would buffer an endless title without limit.
                        out.push(0x18);
                        self.state = State::SkipOsc;
                    } else {
                        out.push(byte);
                        if byte == 7 {
                            self.state = State::Ground;
                        } else if self.number as usize + 1 == self.length
                            && FILE.get(self.length - 1) == Some(&byte)
                        {
                            // All bytes so far match.
                            self.number += 1;
                            if self.length == FILE.len() {
                                out.push(0x18);
                                self.picture = Some(Item::Inline(Default::default()));
                                self.state = State::Picture;
                            }
                        }
                    }
                }
                State::SkipOsc if byte == 7 => self.state = State::Ground,
                State::SkipOsc => {}
                State::Dcs => match byte {
                    b'0'..=b'9' | b';' if self.parameters.len() < 32 => {
                        self.parameters.push(byte);
                        out.push(byte);
                    }
                    b'q' => {
                        out.push(0x18);
                        let picture = Sixel::new(&self.parameters);
                        self.picture = Some(Item::Sixel(Box::new(picture)));
                        self.state = State::Picture;
                    }
                    _ => {
                        out.push(byte);
                        self.state = State::Text;
                    }
                },
                State::Picture | State::PictureEnd => {}
                State::Text => out.push(byte),
            }
        }
        i
    }
}

/// Everything the remote program can report besides screen content.
#[derive(Default)]
pub struct Events {
    pub replies: Vec<u8>,
    pub title: Option<String>,
    pub folder: Option<String>,
    pub bell: bool,
    pub focus_reports: bool,
    pub dropped: u64,
    /// Foreground, background and cursor color for color queries.
    pub colors: [[u8; 3]; 3],
    /// Size of a cell in pixels, once the window knows it.
    pub cell: Option<(u16, u16)>,
    /// DEC mode 80: sixel pictures start at the top left and move nothing.
    fixed: bool,
    /// Mode 8452: the cursor ends right of a sixel picture.
    beside: bool,
}
impl Events {
    fn cell(&self) -> (u16, u16) {
        let (width, height) = self.cell.unwrap_or((8, 16));
        (width.max(2), height.max(4))
    }
    fn reply(&mut self, text: &str) {
        if self.replies.len() + text.len() <= MAX_REPLIES {
            self.replies.extend_from_slice(text.as_bytes());
        }
    }
    fn set_title(&mut self, title: &[u8]) {
        if title.len() < MAX_OSC / 2 {
            let clean: String = String::from_utf8_lossy(title)
                .chars()
                .filter(|c| !c.is_control() && !super::paste::hidden(*c))
                .take(256)
                .collect();
            let clean = clean.trim();
            self.title = (!clean.is_empty()).then(|| clean.to_owned());
        }
    }
}
impl vt100::Callbacks for Events {
    fn audible_bell(&mut self, _: &mut vt100::Screen) {
        self.bell = true;
    }
    fn visual_bell(&mut self, _: &mut vt100::Screen) {
        self.bell = true;
    }
    fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
        self.set_title(title);
    }
    fn on_scroll(&mut self, _: vt100::capture::RowContents<'_>, alternate: bool) {
        self.dropped += u64::from(!alternate);
    }
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        first: Option<u8>,
        second: Option<u8>,
        params: &[&[u16]],
        last: char,
    ) {
        let param = params.first().and_then(|p| p.first()).copied().unwrap_or(0);
        let (rows, cols) = screen.size();
        match (first, second, last) {
            (None, None, 'c') if param == 0 => self.reply("\x1b[?62;4;22c"),
            (Some(b'>'), None, 'c') if param == 0 => self.reply("\x1b[>0;10;1c"),
            (None, None, 'n') if param == 5 => self.reply("\x1b[0n"),
            (None | Some(b'?'), None, 'n') if param == 6 => {
                let (row, col) = screen.cursor_position();
                let mark = if first.is_some() { "?" } else { "" };
                self.reply(&format!(
                    "\x1b[{mark}{};{}R",
                    row + 1,
                    (col + 1).min(cols.get())
                ));
            }
            (None, None, 't') if param == 18 => self.reply(&format!("\x1b[8;{rows};{cols}t")),
            (None, None, 't') if param == 14 => {
                let (w, h) = self.cell();
                self.reply(&format!(
                    "\x1b[4;{};{}t",
                    u32::from(h) * u32::from(rows.get()),
                    u32::from(w) * u32::from(cols.get())
                ));
            }
            (None, None, 't') if param == 16 => {
                let (w, h) = self.cell();
                self.reply(&format!("\x1b[6;{h};{w}t"));
            }
            // Number of sixel colors and largest sixel picture.
            (Some(b'?'), None, 'S') => {
                let action = params.get(1).and_then(|p| p.first()).copied().unwrap_or(0);
                let (w, h) = self.cell();
                let answer = match (param, action) {
                    (1, 1 | 4) => format!("1;0;{}", image::COLORS),
                    (2, 1) => format!(
                        "2;0;{};{}",
                        (usize::from(w) * usize::from(cols.get())).min(image::MAX_SIDE),
                        (usize::from(h) * usize::from(rows.get())).min(image::MAX_SIDE)
                    ),
                    (2, 4) => format!("2;0;{0};{0}", image::MAX_SIDE),
                    (1 | 2, 2 | 3) => format!("{param};3;0"),
                    (1 | 2, _) => format!("{param};2;0"),
                    _ => format!("{param};1;0"),
                };
                self.reply(&format!("\x1b[?{answer}S"));
            }
            (Some(b'?'), None, 'h' | 'l') => {
                for mode in params {
                    match mode {
                        [1004] => self.focus_reports = last == 'h',
                        [80] => self.fixed = last == 'h',
                        [8452] => self.beside = last == 'h',
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    fn unhandled_osc(&mut self, _: &mut vt100::Screen, params: &[&[u8]]) {
        let Some((&code, rest)) = params.split_first() else {
            return;
        };
        match code {
            b"0" | b"2" => self.set_title(&rest.join(&b';')),
            b"7" => {
                if let Some(folder) = folder(&rest.join(&b';')) {
                    self.folder = Some(folder);
                }
            }
            b"10" | b"11" | b"12" if rest == [b"?"] => {
                let [r, g, b] = self.colors[usize::from(code[1] - b'0')];
                self.reply(&format!(
                    "\x1b]{};rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}\x1b\\",
                    String::from_utf8_lossy(code)
                ));
            }
            _ => {}
        }
    }
}

/// Path from an OSC 7 `file://host/path` report.
pub fn folder(url: &[u8]) -> Option<String> {
    if url.len() > 4096 {
        return None;
    }
    let path = url.strip_prefix(b"file://")?;
    let path = &path[path.iter().position(|b| *b == b'/')?..];
    let mut bytes = Vec::with_capacity(path.len());
    let mut rest = path.iter();
    while let Some(&b) = rest.next() {
        bytes.push(if b == b'%' {
            let mut digit = || (*rest.next()? as char).to_digit(16);
            (digit()? * 16 + digit()?) as u8
        } else {
            b
        });
    }
    let path = String::from_utf8(bytes).ok()?;
    if path.chars().any(char::is_control) {
        return None;
    }
    // Windows shells report /C:/Users.
    match path.as_bytes() {
        [b'/', drive, b':', ..] if drive.is_ascii_alphabetic() => Some(path[1..].to_owned()),
        _ => Some(path),
    }
}

/// One line of text as the program wrote it, with wrapped rows joined.
pub struct Logical {
    pub chars: Vec<char>,
    pub at: Vec<Point>,
    pub end: u64,
}

pub struct Core {
    pub parser: vt100::Parser<Events>,
    filter: Filter,
    buffer: Vec<u8>,
    top: u64,
    capacity: usize,
    pub pictures: Store,
    inline: Option<Box<Inline>>,
    /// Wrapped lines from before a resize. vt100 forgets that they continue.
    joins: BTreeMap<u64, Join>,
    /// Lines before this one are in `joins` when they continue.
    scanned: u64,
    /// Time of a resize that the Windows console host has not redrawn yet.
    pub resized: Option<Instant>,
}
struct Join {
    width: u16,
    /// Content of the row and start of the next one. A changed row no longer continues.
    content: u64,
}
/// Cells that hold a line, and whether it continues on the next one.
struct Shape {
    width: u16,
    wrapped: bool,
}
/// How the cursor moves around a picture.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    Below,
    Beside,
    Fixed,
}
fn size(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n).unwrap_or(NonZeroU16::MIN)
}
impl Core {
    pub fn new(rows: u16, cols: u16, capacity: usize) -> Self {
        Self {
            parser: vt100::Parser::new_with_callbacks(
                size(rows),
                size(cols),
                capacity,
                Events::default(),
            ),
            filter: Filter::default(),
            buffer: Vec::new(),
            top: 0,
            capacity,
            pictures: Store::default(),
            inline: None,
            joins: BTreeMap::new(),
            scanned: 0,
            resized: None,
        }
    }
    pub fn screen(&self) -> &vt100::Screen {
        self.parser.screen()
    }
    pub fn events(&mut self) -> &mut Events {
        self.parser.callbacks_mut()
    }
    pub fn rows(&self) -> u16 {
        self.screen().size().0.get()
    }
    pub fn cols(&self) -> u16 {
        self.screen().size().1.get()
    }
    /// Oldest line still available.
    pub fn first(&self) -> u64 {
        if self.screen().alternate_screen() {
            ALTERNATE
        } else {
            self.parser.callbacks().dropped
        }
    }
    /// Line number of the top row when not scrolled back.
    pub fn top(&self) -> u64 {
        self.first() + self.screen().scrollback_len() as u64
    }
    pub fn end(&self) -> u64 {
        self.top() + u64::from(self.rows())
    }
    pub fn scroll(&mut self, lines: i64) {
        let now = self.screen().scrollback() as i64;
        self.parser
            .screen_mut()
            .set_scrollback(now.saturating_add(lines).max(0) as usize);
    }
    /// Scroll until `line` is visible, near the middle when it was not.
    pub fn reveal(&mut self, line: u64) {
        let (top, rows) = (self.top(), u64::from(self.rows()));
        let view = top - self.screen().scrollback() as u64;
        if !(view..view + rows).contains(&line) {
            let offset = (top + rows / 2).saturating_sub(line);
            self.parser.screen_mut().set_scrollback(offset as usize);
        }
    }
    /// Read a line without moving the view.
    fn with_line<T>(&mut self, line: u64, read: impl FnOnce(&vt100::Screen, u16) -> T) -> T {
        let view = self.screen().scrollback();
        let top = self.top();
        self.parser
            .screen_mut()
            .set_scrollback(top.saturating_sub(line) as usize);
        let result = read(self.parser.screen(), line.saturating_sub(top) as u16);
        self.parser.screen_mut().set_scrollback(view);
        result
    }
    pub fn wrapped(&mut self, line: u64) -> bool {
        line >= self.first() && line < self.end() && self.shape(line).wrapped
    }
    fn shape(&mut self, line: u64) -> Shape {
        let cols = self.cols();
        let (width, wrapped, short) = self.with_line(line, |screen, row| {
            // A narrower window hides the end of older rows, but they still have it.
            let mut width = cols;
            while screen.cell(row, width).is_some() {
                width += 1;
            }
            let full = |col: u16| {
                screen
                    .cell(row, col)
                    .is_some_and(|c| c.has_contents() || c.is_wide_continuation())
            };
            let short = width > 1 && !full(width - 1) && full(width - 2);
            (width, screen.row_wrapped(row), short)
        });
        if wrapped {
            return Shape { width, wrapped };
        }
        if let Some(join) = self.joins.get(&line) {
            let (width, content) = (join.width, join.content);
            if self.content(line, width) == content {
                return Shape {
                    width,
                    wrapped: true,
                };
            }
        }
        // vt100 forgets a wrapped row in the scrollback when a wide character did not fit in
        // its last column.
        let wrapped = short
            && line + 1 < self.end()
            && self.with_line(line + 1, |screen, row| {
                screen.cell(row, 0).is_some_and(|c| c.is_wide())
            });
        Shape { width, wrapped }
    }
    fn content(&mut self, line: u64, width: u16) -> u64 {
        let mut hash = DefaultHasher::new();
        self.with_line(line, |screen, row| {
            let mut blank = 0_u32;
            let mut col = 0;
            while let Some(cell) = screen.cell(row, col) {
                if cell.has_contents() {
                    (std::mem::take(&mut blank), col < width, cell.contents()).hash(&mut hash);
                } else {
                    blank += 1;
                }
                col += 1;
            }
        });
        self.with_line(line + 1, |screen, row| {
            screen.cell(row, 0).map(|c| c.contents()).hash(&mut hash)
        });
        hash.finish()
    }
    /// Remember which rows continue, before a resize makes vt100 forget it.
    fn keep_joins(&mut self) {
        if self.screen().alternate_screen() {
            return;
        }
        let (first, top, end) = (self.first(), self.top(), self.end());
        self.joins = self.joins.split_off(&first);
        drop(self.joins.split_off(&end));
        for line in self.scanned.clamp(first, top)..end.saturating_sub(1) {
            let shape = self.shape(line);
            if shape.wrapped {
                let join = Join {
                    width: shape.width,
                    content: self.content(line, shape.width),
                };
                self.joins.insert(line, join);
            }
        }
        self.scanned = top;
    }
    /// Join up to `limit` wrapped rows starting at `line`.
    pub fn logical(&mut self, line: u64, limit: usize) -> Logical {
        let mut result = Logical {
            chars: vec![],
            at: vec![],
            end: line,
        };
        for _ in 0..limit {
            let line = result.end;
            if line < self.first() || line >= self.end() {
                break;
            }
            let shape = self.shape(line);
            self.with_line(line, |screen, row| {
                for col in 0..shape.width {
                    if let Some(cell) = screen.cell(row, col) {
                        let last = shape.wrapped && col + 1 == shape.width && !cell.has_contents();
                        if !cell.is_wide_continuation() && !last {
                            result
                                .chars
                                .push(image::text(cell).chars().next().unwrap_or(' '));
                            result.at.push((line, col));
                        }
                    }
                }
            });
            result.end += 1;
            if !shape.wrapped {
                break;
            }
        }
        result
    }
    /// The joined line around `line`, and the index of the cell at `point`.
    pub fn around(&mut self, point: Point) -> (Logical, usize) {
        let mut start = point.0;
        while start + 50 > point.0 && start > self.first() && self.wrapped(start - 1) {
            start -= 1;
        }
        let text = self.logical(start, 100);
        let index = text.at.partition_point(|p| *p <= point).saturating_sub(1);
        (text, index)
    }
    /// Text between two cells, both included. Wrapped rows are joined.
    pub fn text_between(&mut self, start: Point, end: Point) -> String {
        let mut text = String::new();
        let cols = self.cols();
        let first = start.0.max(self.first());
        let last = end.0.min(self.end().saturating_sub(1));
        for line in first..=last {
            let Shape { width, wrapped } = self.shape(line);
            let from = if line == start.0 { start.1 } else { 0 };
            let to = if line == end.0 && end.1 + 1 != cols {
                (end.1 + 1).min(width)
            } else {
                width
            };
            let begin = text.len();
            self.with_line(line, |screen, row| {
                for col in from..to {
                    match screen.cell(row, col) {
                        Some(cell) if cell.is_wide_continuation() => {
                            // The selection may start on the second half.
                            if col == from && col > 0 {
                                text.push_str(
                                    screen.cell(row, col - 1).map_or("", |c| c.contents()),
                                );
                            }
                        }
                        Some(cell) if !image::text(cell).is_empty() => {
                            text.push_str(cell.contents())
                        }
                        // A wide character that did not fit leaves the last column empty.
                        _ if col + 1 == width && wrapped => {}
                        _ => text.push(' '),
                    }
                }
            });
            if line == last || !wrapped {
                text.truncate(begin + text[begin..].trim_end_matches(' ').len());
            }
            if line != last && !wrapped {
                text.push('\n');
            }
        }
        text
    }
    fn capture(&self) -> String {
        let mut text = String::new();
        let mut state = vt100::capture::BasicFormattedCaptureState::new();
        // Writing to a String cannot fail.
        let _ = self.screen().write_contents_formatted_basic(
            &mut text,
            vt100::capture::BasicFormattedCaptureRange::Full(&mut state),
        );
        text
    }
    /// The screen without the history.
    #[cfg(any(test, feature = "testing"))]
    pub fn visible(&mut self) -> String {
        let end = (self.end() - 1, self.cols() - 1);
        self.text_between((self.top(), 0), end)
    }
    pub fn text(&mut self) -> String {
        let end = (self.end() - 1, self.cols() - 1);
        let text = self.text_between((self.first(), 0), end);
        text.trim_end_matches('\n').to_owned()
    }
    /// The width of the widest row that comes back from the scrollback when the screen gets
    /// `rows` rows. A narrower screen would cut it off.
    fn widest(&mut self, rows: u16) -> u16 {
        let (first, top) = (self.first(), self.top());
        let more = u64::from(rows.saturating_sub(self.rows()));
        let cols = self.cols();
        (top.saturating_sub(more).max(first)..top)
            .map(|line| self.shape(line).width)
            .fold(cols, u16::max)
    }
    /// `keep_top` adds rows at the bottom when growing, as the Windows console host expects.
    pub fn resize(&mut self, rows: u16, cols: u16, keep_top: bool) {
        let view = self.top() - self.screen().scrollback() as u64;
        let scrolled = self.screen().scrollback() > 0;
        let row = self.screen().cursor_position().0;
        self.keep_joins();
        let widest = self.widest(rows);
        self.parser.set_size(size(rows), size(widest));
        let pulled = self.screen().cursor_position().0.saturating_sub(row);
        if (keep_top || widest > cols) && pulled > 0 && self.filter.ground() {
            self.parser
                .process(format!("\x1b[{pulled}S\x1b[{pulled}A").as_bytes());
        }
        self.parser.set_size(size(rows), size(cols));
        self.resized = keep_top.then(Instant::now);
        self.top = if self.screen().alternate_screen() {
            0
        } else {
            self.top()
        };
        if scrolled {
            let offset = self.top().saturating_sub(view);
            self.parser.screen_mut().set_scrollback(offset as usize);
        }
    }
    /// Resize and wrap the lines on screen again, like Microsoft's newer console host. It does
    /// not redraw, and goes on writing where its own copy of the screen says.
    pub fn reflow(&mut self, rows: u16, cols: u16) {
        if self.screen().alternate_screen() || !self.filter.ground() {
            return self.resize(rows, cols, false);
        }
        self.keep_joins();
        let back = self.screen().scrollback();
        self.parser.screen_mut().set_scrollback(0);
        let top = self.top();
        let joined: Vec<bool> = (0..self.rows())
            .map(|r| self.shape(top + u64::from(r)).wrapped)
            .collect();
        let screen = self.screen();
        let capture = screen.contents_formatted_basic();
        // vt100 forgets some wrapped rows and then ends their line here.
        let mut ends = (0..self.rows()).filter(|r| !screen.row_wrapped(*r));
        let mut text = String::with_capacity(capture.len() + 64);
        for part in capture.trim_end_matches('\n').split_inclusive('\n') {
            text += part.trim_end_matches('\n');
            let end = ends.next().is_some_and(|r| !joined[usize::from(r)]);
            if end && part.ends_with('\n') {
                text += "\r\n";
            }
        }
        let style = screen.attributes_formatted();
        let cursor = screen.cursor_position();
        // Follow the text up to the cursor through the new width.
        let (mut row, mut col) = (0_u16, 0_u16);
        for r in 0..=cursor.0 {
            let used = (0..self.cols())
                .rev()
                .find(|c| screen.cell(r, *c).is_some_and(|c| c.has_contents()))
                .map_or(0, |c| c + 1);
            let end = if r == cursor.0 { cursor.1 } else { used };
            for c in 0..end {
                let cell = screen.cell(r, c);
                if cell.is_some_and(|c| c.is_wide_continuation()) {
                    continue;
                }
                let width = 1 + u16::from(cell.is_some_and(|c| c.is_wide()));
                if col + width > cols {
                    row += 1;
                    col = 0;
                }
                col += width;
            }
            if r < cursor.0 && !joined[usize::from(r)] {
                row += 1;
                col = 0;
            }
        }
        if col >= cols {
            row += 1;
            col = 0;
        }
        let widest = self.widest(rows);
        self.parser.process(b"\x1b[r\x1b[0m\x1b[H\x1b[2J");
        // A taller screen takes rows back from the scrollback. Return them before the width
        // changes, because that cuts off the rows on screen.
        self.parser.set_size(size(rows), size(widest));
        let pulled = self.screen().cursor_position().0;
        if pulled > 0 {
            self.parser
                .process(format!("\x1b[{pulled}S\x1b[H").as_bytes());
        }
        self.parser.set_size(size(rows), size(cols));
        let top = self.top();
        self.parser.process(text.as_bytes());
        // The cursor may be below the text.
        let shown = (self.top() - top) as u16 + self.screen().cursor_position().0;
        let more = "\r\n".repeat(usize::from(row.saturating_sub(shown)));
        self.parser.process(more.as_bytes());
        let row = row.saturating_sub((self.top() - top) as u16);
        self.parser
            .process(format!("\x1b[{};{}H{style}", row + 1, col + 1).as_bytes());
        self.resized = None;
        self.top = self.top();
        self.parser.screen_mut().set_scrollback(back);
    }
    /// True while the Windows console host still has to redraw after a resize. Another resize
    /// has to wait, because that redraw has the current size.
    pub fn settling(&self) -> bool {
        self.resized.is_some_and(|t| t.elapsed() < REDRAW)
    }
    /// Output that was on its way during a resize scrolled either this screen or the one of the
    /// console host, which then redraws other rows than expected. Scroll to the rows of the
    /// redraw first, or it would overwrite lines that belong in the scrollback.
    fn align(&mut self) {
        const START: &[u8] = b"\x1b[?25l";
        const HOME: &[u8] = b"\x1b[H";
        let find = |data: &[u8], part: &[u8]| data.windows(part.len()).position(|w| w == part);
        if self.resized.is_none() || self.screen().alternate_screen() {
            return;
        }
        let Some(hidden) = find(&self.buffer, START) else {
            return;
        };
        let Some(home) = find(&self.buffer[hidden..], HOME).filter(|n| *n < 32) else {
            return;
        };
        self.resized = None;
        let redraw = &self.buffer[hidden + home..];
        let redraw = &redraw[..find(redraw, b"\x1b[?25h").unwrap_or(redraw.len())];
        let (rows, cols) = self.screen().size();
        let mut other = vt100::Parser::new(rows, cols, 0);
        if catch_unwind(AssertUnwindSafe(|| other.process(redraw))).is_err() {
            return;
        }
        // The last row may be incomplete.
        let count = redraw.windows(2).filter(|w| w == b"\r\n").count();
        let trim = |screen: &vt100::Screen| -> Vec<String> {
            let rows = screen.rows(0, cols.get());
            rows.map(|r| r.trim_end().to_owned()).collect()
        };
        let view = self.screen().scrollback();
        self.parser.screen_mut().set_scrollback(0);
        let cursor = usize::from(self.screen().cursor_position().0);
        let (ours, theirs) = (trim(self.screen()), trim(other.screen()));
        let theirs = &theirs[..count.min(theirs.len())];
        let shift = (0..=cursor).find(|shift| {
            if theirs.len() + shift < cursor {
                return false;
            }
            let mut pairs = ours[*shift..=cursor].iter().zip(theirs).enumerate();
            pairs.all(|(i, (a, b))| a == b || (i + shift == cursor && b.starts_with(a.as_str())))
        });
        if let Some(shift @ 1..) =
            shift.filter(|n| theirs.iter().take(cursor - n).any(|r| !r.is_empty()))
        {
            self.parser
                .process(format!("\x1b[{shift}S\x1b[{shift}A").as_bytes());
        }
        if view > 0 {
            self.scroll(view as i64);
        }
    }
    /// Change the number of kept lines. Returns true when the screen was rebuilt. This waits
    /// while a full screen program runs.
    pub fn set_capacity(&mut self, capacity: usize) -> bool {
        if capacity == self.capacity || self.screen().alternate_screen() || !self.filter.ground() {
            return false;
        }
        let text = self.capture().replace('\n', "\r\n");
        let screen = self.screen();
        let (row, col) = screen.cursor_position();
        let style = match screen.cursor_style() {
            vt100::CursorStyle::Default => 0,
            vt100::CursorStyle::BlinkBlock => 1,
            vt100::CursorStyle::SteadyBlock => 2,
            vt100::CursorStyle::BlinkUnderline => 3,
            vt100::CursorStyle::SteadyUnderline => 4,
            vt100::CursorStyle::BlinkVerticalBar => 5,
            vt100::CursorStyle::SteadyVerticalBar => 6,
        };
        let state = format!(
            "\x1b[{};{}H\x1b[{style} q\x1b[?25{}{}{}",
            row + 1,
            col + 1,
            if screen.hide_cursor() { 'l' } else { 'h' },
            screen.input_mode_formatted(),
            screen.attributes_formatted()
        );
        let (rows, cols) = screen.size();
        let events = std::mem::take(self.events());
        self.parser = vt100::Parser::new_with_callbacks(rows, cols, capacity, events);
        self.parser.process(text.as_bytes());
        self.parser.process(state.as_bytes());
        self.capacity = capacity;
        self.top = self.top();
        true
    }
    /// Process the start of `data`. Returns the bytes used and false after a parser failure.
    fn process(&mut self, data: &[u8]) -> (usize, bool) {
        self.buffer.clear();
        let used = self
            .filter
            .feed(&data[..data.len().min(CHUNK)], &mut self.buffer);
        if self.resized.is_some() {
            self.align();
        }
        let buffer = std::mem::take(&mut self.buffer);
        let mut healthy = self.parse(&buffer);
        self.buffer = buffer;
        match self.filter.done.take() {
            Some(Item::Sixel(picture)) if healthy => {
                let [_, [r, g, b], _] = self.events().colors;
                if let Some(pixels) = picture.finish(Color32::from_rgb(r, g, b)) {
                    let events = self.events();
                    let place = match (events.fixed, events.beside) {
                        (true, _) => Place::Fixed,
                        (_, true) => Place::Beside,
                        _ => Place::Below,
                    };
                    healthy = self.place(pixels, place);
                }
            }
            Some(Item::Inline(picture)) if healthy => self.inline = Some(picture),
            _ => {}
        }
        self.count();
        (used, healthy)
    }
    /// Returns false after a parser failure, with an empty screen.
    fn parse(&mut self, data: &[u8]) -> bool {
        let parser = &mut self.parser;
        let healthy = catch_unwind(AssertUnwindSafe(|| parser.process(data))).is_ok();
        if !healthy {
            let (rows, cols) = self.screen().size();
            let events = std::mem::take(self.events());
            self.parser = vt100::Parser::new_with_callbacks(rows, cols, self.capacity, events);
            self.filter = Filter::default();
        }
        healthy
    }
    /// Write a picture to the screen as cells, with the cursor movement of xterm.
    fn place(&mut self, pixels: ColorImage, place: Place) -> bool {
        let cell = self.events().cell();
        let picture = self.pictures.add(pixels, cell);
        let (screen_rows, cols) = (self.rows(), self.cols());
        let screen = self.screen();
        let (row, col) = screen.cursor_position();
        let style = screen.attributes_formatted();
        let (rows, start) = match place {
            Place::Fixed => (picture.size().1.min(screen_rows), 0),
            _ => (picture.size().1, col.min(cols - 1)),
        };
        let mut data = vec![];
        let step = |data: &mut Vec<u8>, count: u16, way: char| {
            if count > 0 {
                data.extend(format!("\x1b[{count}{way}").into_bytes());
            }
        };
        data.push(b'\r');
        if place == Place::Fixed {
            step(&mut data, row, 'A');
        }
        for i in 0..rows {
            step(&mut data, start, 'C');
            picture.row(i, cols - start, &mut data);
            data.push(b'\r');
            if i + 1 < rows {
                data.push(b'\n');
                self.buffer.extend(b"\r\n");
            }
        }
        match place {
            Place::Fixed => {
                step(&mut data, (rows - 1).saturating_sub(row), 'A');
                step(&mut data, row.saturating_sub(rows - 1), 'B');
                step(&mut data, col, 'C');
            }
            Place::Beside => step(&mut data, start + picture.size().0, 'C'),
            Place::Below => step(&mut data, start, 'C'),
        }
        data.extend(style.into_bytes());
        self.parse(&data)
    }
    /// An inline image that is complete, with the cell size and the room it has.
    fn take_inline(&mut self) -> Option<impl FnOnce() -> Option<ColorImage>> {
        let inline = self.inline.take()?;
        let (cell, rows, cols) = (self.events().cell(), self.rows(), self.cols());
        Some(move || inline.decode(cell, rows, cols))
    }
    fn count(&mut self) {
        if !self.screen().alternate_screen() {
            // A terminal reset empties the scrollback. Line numbers must keep counting.
            let top = self.top();
            if top < self.top {
                self.events().dropped += self.top - top;
            }
            self.top = self.top();
        }
    }
}
pub fn plain(capture: &str) -> String {
    let text: String = vt100::capture::basic_formatted_to_plain(capture).collect();
    let mut lines: Vec<_> = text.split('\n').map(|l| l.trim_end_matches(' ')).collect();
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

pub struct Shared {
    core: Mutex<Core>,
    waiting: AtomicUsize,
    /// Changes whenever the screen content may have changed.
    pub generation: AtomicU64,
    pub dirty: AtomicBool,
    pub activity: AtomicBool,
    pub open: AtomicBool,
    /// Copies for the tab strip. It must not wait for the screen of every busy session.
    pub bell: AtomicBool,
    pub title: Mutex<Option<String>>,
    pub warning: Mutex<Option<String>>,
    pub context: OnceLock<egui::Context>,
    /// The window that shows this terminal.
    pub viewport: Mutex<egui::ViewportId>,
    pub log: Mutex<Option<Log>>,
}
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}
impl Shared {
    pub fn new(rows: u16, cols: u16, scrollback: usize) -> Self {
        Self {
            core: Mutex::new(Core::new(rows, cols, scrollback)),
            waiting: AtomicUsize::new(0),
            generation: AtomicU64::new(1),
            dirty: AtomicBool::new(false),
            activity: AtomicBool::new(false),
            open: AtomicBool::new(true),
            bell: AtomicBool::new(false),
            title: Mutex::new(None),
            warning: Mutex::new(None),
            context: OnceLock::new(),
            viewport: Mutex::new(egui::ViewportId::ROOT),
            log: Mutex::new(None),
        }
    }
    /// Lock the screen from the window. The reader steps aside, because a mutex is not fair.
    pub fn view(&self) -> MutexGuard<'_, Core> {
        self.waiting.fetch_add(1, Ordering::SeqCst);
        let core = lock(&self.core);
        self.waiting.fetch_sub(1, Ordering::SeqCst);
        core
    }
    pub fn changed(&self) {
        self.generation.fetch_add(1, Ordering::Release);
    }
    pub fn warn(&self, text: impl Into<String>) {
        *lock(&self.warning) = Some(text.into());
        self.repaint();
    }
    pub fn repaint(&self) {
        if let Some(ctx) = self.context.get() {
            ctx.request_repaint_of(*lock(&self.viewport));
        }
    }
    pub fn close(&self) {
        self.open.store(false, Ordering::Release);
        self.repaint();
    }
    /// Show output from the session. `reply` receives answers to terminal queries.
    pub fn feed(&self, mut data: &[u8], reply: impl Fn(Vec<u8>)) {
        let mut log = lock(&self.log).clone();
        while !data.is_empty() {
            let start = Instant::now();
            while self.waiting.load(Ordering::SeqCst) > 0
                && start.elapsed() < Duration::from_millis(5)
            {
                thread::yield_now();
            }
            let mut core = lock(&self.core);
            let (used, healthy) = core.process(data);
            let events = core.events();
            let replies = std::mem::take(&mut events.replies);
            if std::mem::take(&mut events.bell) {
                self.bell.store(true, Ordering::Release);
            }
            let mut title = lock(&self.title);
            if *title != events.title {
                title.clone_from(&events.title);
            }
            drop(title);
            let copy = log.as_ref().map(|_| core.buffer.clone());
            let inline = core.take_inline();
            self.changed();
            drop(core);
            // Decoding takes time, so the window may draw meanwhile.
            if let Some(pixels) = inline.and_then(|decode| decode()) {
                let mut core = lock(&self.core);
                core.place(pixels, Place::Beside);
                core.count();
                self.changed();
            }
            data = &data[used..];
            if !healthy {
                self.warn("The session sent invalid output. The screen was cleared.");
            }
            if !replies.is_empty() {
                reply(replies);
            }
            let mut failed = false;
            if let (Some(log), Some(copy)) = (&log, copy) {
                if let Err(problem) = log.write(copy) {
                    *lock(&self.log) = None;
                    self.warn(problem);
                    failed = true;
                }
            }
            if failed {
                log = None;
            }
            if !self.dirty.swap(true, Ordering::AcqRel) {
                self.activity.store(true, Ordering::Release);
                self.repaint();
            } else if !self.activity.swap(true, Ordering::AcqRel) {
                // A hidden tab only needs its activity mark.
                if let Some(ctx) = self.context.get() {
                    let wait = Duration::from_millis(100);
                    ctx.request_repaint_after_for(wait, *lock(&self.viewport));
                }
            }
        }
    }
}
