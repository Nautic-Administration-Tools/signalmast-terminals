//! The screens a mosh server sends, and the output that shows the newest one in a terminal.
//! Each state is a whole screen, because the server may build on any that was received.
use super::{predict::Predict, sync::Time, wire::Host};
use crate::terminal::Filter;
use std::{
    num::NonZeroU16,
    panic::{catch_unwind, AssertUnwindSafe},
};
use vt100::{Color, Screen};

/// Repeat the whole screen for this long after a resize, because the window may still change
/// its own copy.
const SETTLE: Time = 300;

fn size(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n).unwrap_or(NonZeroU16::MIN)
}

#[derive(Default)]
struct Extra {
    title: Option<String>,
    bells: u64,
    focus: bool,
}
impl vt100::Callbacks for Extra {
    fn audible_bell(&mut self, _: &mut Screen) {
        self.bells += 1;
    }
    fn set_window_title(&mut self, _: &mut Screen, title: &[u8]) {
        let title = String::from_utf8_lossy(title);
        self.title = Some(
            title
                .chars()
                .filter(|c| !c.is_control())
                .take(256)
                .collect(),
        );
    }
    fn unhandled_csi(
        &mut self,
        _: &mut Screen,
        first: Option<u8>,
        _: Option<u8>,
        params: &[&[u16]],
        last: char,
    ) {
        if first == Some(b'?') && matches!(last, 'h' | 'l') && params.iter().any(|p| *p == [1004]) {
            self.focus = last == 'h';
        }
    }
}

#[derive(Clone)]
pub struct View {
    pub screen: Screen,
    title: String,
    bells: u64,
    focus: bool,
    /// Newest user state whose effect is visible.
    pub echo: u64,
}
impl View {
    pub fn new(rows: u16, cols: u16) -> Self {
        Self {
            screen: vt100::Parser::new(size(rows), size(cols), 0)
                .screen()
                .clone(),
            title: String::new(),
            bells: 0,
            focus: false,
            echo: 0,
        }
    }
    /// The state that follows from this one.
    pub fn apply(&self, diff: Vec<Host>) -> Self {
        let mut new = self.clone();
        for host in diff {
            match host {
                Host::Echo(n) => new.echo = n,
                Host::Resize { rows, cols } => new.screen.set_size(size(rows), size(cols)),
                Host::Output(text) => new.write(&text),
            }
        }
        new
    }
    fn write(&mut self, text: &[u8]) {
        let (rows, cols) = self.screen.size();
        let extra = Extra {
            focus: self.focus,
            ..Default::default()
        };
        let screen = self.screen.clone();
        // vt100 can panic on some hostile text. Then this output is not shown.
        let done = catch_unwind(AssertUnwindSafe(|| {
            let mut parser = vt100::Parser::new_with_callbacks(rows, cols, 0, extra);
            *parser.screen_mut() = screen;
            let (mut filter, mut clean, mut at) = (Filter::default(), Vec::new(), 0);
            while at < text.len() {
                clean.clear();
                at += filter.feed(&text[at..], &mut clean);
                parser.process(&clean);
            }
            let extra = std::mem::take(parser.callbacks_mut());
            (parser.screen().clone(), extra)
        }));
        if let Ok((screen, extra)) = done {
            self.screen = screen;
            self.focus = extra.focus;
            self.bells = self.bells.wrapping_add(extra.bells);
            if let Some(title) = extra.title {
                self.title = title;
            }
        }
    }
}

/// Turns states into output for a terminal that has already shown the previous one.
pub struct Painter {
    size: (u16, u16),
    shown: Option<View>,
    settle: Option<Time>,
}
impl Painter {
    pub fn new(rows: u16, cols: u16) -> Self {
        Self {
            size: (rows, cols),
            shown: None,
            settle: None,
        }
    }
    pub fn resize(&mut self, rows: u16, cols: u16, now: Time) {
        self.size = (rows, cols);
        self.settle = Some(now + SETTLE);
        self.shown = None;
    }
    /// When the screen must be painted again although nothing arrived.
    pub fn deadline(&self) -> Option<Time> {
        self.settle
    }
    pub fn paint(
        &mut self,
        view: &View,
        predict: &Predict,
        notice: Option<&str>,
        now: Time,
    ) -> Vec<u8> {
        let mut new = view.clone();
        let (rows, cols) = self.size;
        let overlay = overlay(view, predict, notice, self.size);
        if !overlay.is_empty() || view.screen.size() != (size(rows), size(cols)) {
            let mut brush = vt100::Parser::new(size(rows), size(cols), 0);
            *brush.screen_mut() = new.screen;
            brush.screen_mut().set_size(size(rows), size(cols));
            brush.process(overlay.as_bytes());
            new.screen = brush.screen().clone();
        }
        let whole = self.settle.is_some();
        if self.settle.is_some_and(|t| t <= now) {
            self.settle = None;
        }
        let old = self.shown.take().filter(|_| !whole);
        let mut out = match &old {
            Some(old) => new.screen.state_diff(&old.screen),
            // Reset what an earlier program may have left behind.
            None => format!(
                "\x1b[r\x1b[?6l\x1b[?1000l\x1b[?1002l\x1b[?1003l{}",
                new.screen.state_formatted()
            ),
        };
        if old.as_ref().map(|o| o.focus) != Some(new.focus) {
            out += if new.focus {
                "\x1b[?1004h"
            } else {
                "\x1b[?1004l"
            };
        }
        if old.as_ref().map(|o| &o.title) != Some(&new.title) {
            out += &format!("\x1b]0;{}\x07", new.title);
        }
        if old.is_some_and(|o| o.bells != new.bells) {
            out.push('\x07');
        }
        self.shown = Some(new);
        out.into_bytes()
    }
}

/// Predicted text and the connection notice, as escape sequences on top of the screen.
fn overlay(
    view: &View,
    predict: &Predict,
    notice: Option<&str>,
    (rows, cols): (u16, u16),
) -> String {
    let mut out = String::new();
    let screen = &view.screen;
    if let Some(guess) = predict
        .shown(screen)
        .filter(|g| g.row < rows && g.cursor < cols)
    {
        out += "\x1b[r\x1b[?6l";
        for (col, text) in &guess.cells {
            out += &format!("\x1b[{};{}H\x1b[0", guess.row + 1, col + 1);
            // Text usually continues in the style of its neighbor.
            if let Some(cell) = col.checked_sub(1).and_then(|c| screen.cell(guess.row, c)) {
                for (on, code) in [(cell.bold(), ";1"), (cell.italic(), ";3")] {
                    out += if on { code } else { "" };
                }
                for (color, base) in [(cell.fgcolor(), 38), (cell.bgcolor(), 48)] {
                    match color {
                        Color::Default => {}
                        Color::Idx(n) => out += &format!(";{base};5;{n}"),
                        Color::Rgb(r, g, b) => out += &format!(";{base};2;{r};{g};{b}"),
                    }
                }
            }
            out += if guess.underline && *text != ' ' {
                ";4m"
            } else {
                "m"
            };
            out.push(*text);
        }
        out += &format!("\x1b[0m\x1b[{};{}H", guess.row + 1, guess.cursor + 1);
    }
    if let Some(notice) = notice {
        let width = usize::from(cols.saturating_sub(1));
        let text: String = format!(" {notice} ").chars().take(width).collect();
        out += &format!("\x1b7\x1b[r\x1b[?6l\x1b[1;1H\x1b[0;7m{text:<width$}\x1b[0m\x1b8");
    }
    out
}
