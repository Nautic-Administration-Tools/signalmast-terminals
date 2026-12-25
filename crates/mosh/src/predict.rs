//! Local echo for slow links. Typed text is shown before the server confirms it, but only
//! after the server has echoed earlier text on the same line, so a password never appears.
//! Only text at the end of a line and erasing it are predicted. Anything else waits.
use super::sync::Time;
use std::collections::VecDeque;
use vt100::Screen;

/// Show predictions above this delay in milliseconds, and stop below the lower one.
const SLOW: (f64, f64) = (30., 20.);
/// Mark predicted text above this delay.
const MARK: (f64, f64) = (80., 50.);
/// Unconfirmed input this old means that the link hangs.
const LATE: Time = 250;
/// More text at once is a paste.
const BURST: usize = 64;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Key {
    Char(char),
    Erase,
    /// The effect is unknown.
    Other,
}
struct Typed {
    key: Key,
    /// Position in the session input.
    end: u64,
    at: Time,
}
/// Where the first unconfirmed key acts.
#[derive(Clone, Copy)]
struct Anchor {
    row: u16,
    col: u16,
    /// Confirmed characters before it that the user typed on this line.
    own: u16,
    /// Text before this column was there already and proves nothing about echo.
    fresh: u16,
}
pub struct Guess {
    pub row: u16,
    pub cells: Vec<(u16, char)>,
    pub cursor: u16,
    pub underline: bool,
}

#[derive(Default)]
pub struct Predict {
    typed: VecDeque<Typed>,
    anchor: Option<Anchor>,
    /// The server echoes what is typed on this line.
    confirmed: bool,
    slow: bool,
    mark: bool,
    late: bool,
}

fn text(screen: &Screen, row: u16, col: u16) -> char {
    let cell = screen.cell(row, col);
    cell.and_then(|c| c.contents().chars().next())
        .unwrap_or(' ')
}
/// The effect of keys on a line: changed cells, the column after them and the number of the
/// user's characters before it. Stops at a key with an unknown effect.
fn play<'a>(
    keys: impl Iterator<Item = &'a Typed>,
    start: Anchor,
    cols: u16,
) -> (Vec<(u16, char)>, Anchor, bool) {
    let mut cells: Vec<(u16, char)> = vec![];
    let mut at = start;
    let mut set = |col, c| match cells.iter_mut().find(|(x, _)| *x == col) {
        Some(cell) => cell.1 = c,
        None => cells.push((col, c)),
    };
    let mut known = true;
    for typed in keys {
        match typed.key {
            // The last column depends on how the program wraps.
            Key::Char(c) if at.col + 2 < cols => {
                set(at.col, c);
                at.col += 1;
                at.own += 1;
            }
            Key::Erase if at.own > 0 && at.col > 0 => {
                at.col -= 1;
                at.own -= 1;
                set(at.col, ' ');
            }
            _ => {
                known = false;
                break;
            }
        }
    }
    (cells, at, known)
}

impl Predict {
    pub fn key(&mut self, bytes: &[u8], end: u64, screen: &Screen, now: Time) {
        if self.typed.is_empty() {
            self.place(screen);
        }
        let plain = std::str::from_utf8(bytes)
            .ok()
            .filter(|t| t.len() <= BURST && !t.contains('\x1b'));
        let mut add = |key| self.typed.push_back(Typed { key, end, at: now });
        match plain {
            Some(text) => text.chars().for_each(|c| {
                add(match c {
                    ' '..='~' | '\u{a1}'..='\u{2ff}' if c != '\u{ad}' => Key::Char(c),
                    '\x7f' | '\x08' => Key::Erase,
                    _ => Key::Other,
                })
            }),
            None => add(Key::Other),
        }
        // Nothing after an unknown key can be shown, so a long queue has no use.
        while self.typed.len() > 1024 {
            self.typed.pop_front();
            self.forget();
        }
    }
    fn forget(&mut self) {
        self.anchor = None;
        self.confirmed = false;
    }
    /// Find where the waiting keys act from the cursor of the server.
    fn place(&mut self, screen: &Screen) {
        let (row, col) = screen.cursor_position();
        let cols = screen.size().1.get();
        let same = self.anchor.filter(|a| (a.row, a.col) == (row, col));
        self.anchor = None;
        if (col..cols).any(|c| text(screen, row, c) != ' ') {
            self.confirmed = false;
            return;
        }
        // The server can show text a moment before it confirms the key.
        let mut early = 0;
        let mut run = 0;
        for typed in &self.typed {
            let Key::Char(c) = typed.key else { break };
            run += 1;
            let matches = run <= col
                && self
                    .typed
                    .iter()
                    .take(usize::from(run))
                    .enumerate()
                    .all(|(i, t)| t.key == Key::Char(text(screen, row, col - run + i as u16)));
            if c != ' ' && matches {
                early = run;
            }
            if run >= 64 {
                break;
            }
        }
        self.anchor = Some(Anchor {
            row,
            col: col - early,
            own: same.map_or(0, |a| a.own),
            fresh: col,
        });
    }
    /// Compare with a new screen that includes all keys up to `echoed`.
    pub fn update(&mut self, screen: &Screen, echoed: u64) {
        let done = self.typed.iter().take_while(|t| t.end <= echoed).count();
        let cols = screen.size().1.get();
        if let Some(start) = self.anchor {
            let (cells, at, known) = play(self.typed.iter().take(done), start, cols);
            let right = cells
                .iter()
                .all(|(col, c)| text(screen, start.row, *col) == *c);
            if known && right {
                self.confirmed |= cells.iter().any(|(x, c)| *c != ' ' && *x >= start.fresh);
                self.anchor = Some(at);
            } else {
                self.forget();
            }
        }
        if self.typed.iter().take(done).any(|t| t.key == Key::Other) {
            self.forget();
        }
        self.typed.drain(..done);
        let (row, col) = screen.cursor_position();
        let near = |a: Anchor| {
            let ahead = self.typed.len() as u16;
            a.row == row && col <= a.col.saturating_add(ahead) && col + ahead.min(a.own) >= a.col
        };
        if self.anchor.is_some_and(|a| !near(a)) {
            self.forget();
        }
        if self.typed.is_empty() || self.anchor.is_none() {
            let before = self.anchor.map(|a| (a.row, a.col));
            self.place(screen);
            if before.is_some() && before != self.anchor.map(|a| (a.row, a.col)) {
                self.confirmed = false;
            }
        }
    }
    pub fn pace(&mut self, delay: Option<f64>, now: Time) {
        self.late = self
            .typed
            .front()
            .is_some_and(|t| now.saturating_sub(t.at) >= LATE);
        let step = |on: bool, (high, low): (f64, f64)| {
            delay.is_some_and(|d| d > if on { low } else { high })
        };
        self.slow = step(self.slow, SLOW);
        self.mark = step(self.mark, MARK);
    }
    /// When waiting input becomes late.
    pub fn deadline(&self) -> Option<Time> {
        let first = self.typed.front().filter(|_| !self.late)?;
        Some(first.at + LATE)
    }
    pub fn shown(&self, screen: &Screen) -> Option<Guess> {
        if self.typed.is_empty() || !self.confirmed || !(self.slow || self.late) {
            return None;
        }
        let start = self.anchor?;
        let (mut cells, at, _) = play(self.typed.iter(), start, screen.size().1.get());
        cells.retain(|(col, c)| text(screen, start.row, *col) != *c);
        Some(Guess {
            row: start.row,
            cells,
            cursor: at.col,
            underline: self.mark || self.late,
        })
    }
}
