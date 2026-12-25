//! A terminal tab shows a PTY or a built-in protocol client. Reader and writer run
//! independently so a slow remote command can't block the window or deadlock on a large paste.
#[cfg(windows)]
mod console;
mod core;
mod find;
mod image;
mod keys;
mod log;
mod mouse;
mod paint;
mod pane;
mod panels;
mod paste;
mod session;
#[cfg(test)]
mod tests;
mod typing;
pub use image::base64;
#[cfg(test)]
use signalmast_core::{cygwin, protocol};
use signalmast_core::{link, prefs};
#[cfg(test)]
use signalmast_links::telnet;

use self::core::{lock, Point, Shared};
use crate::{
    link::{Input, Link},
    prefs::Prefs,
};
use anyhow::Result;
use eframe::egui;
use portable_pty::{ChildKiller, MasterPty, PtySize};
use session::Sink;
use std::{
    sync::atomic::{AtomicU64, Ordering},
    sync::Arc,
    thread,
};

pub use self::core::Filter;
pub use paint::SCHEMES;

/// Size of a new terminal until the window tells the session another one.
pub const ROWS: u16 = 30;
pub const COLS: u16 = 100;
/// Input waiting for a slow session. More is refused as a whole, never cut.
const MAX_INPUT: usize = 16 * 1024 * 1024;
const FONT_RANGE: std::ops::RangeInclusive<f32> = 8.0..=40.0;

pub struct Terminal {
    widget: egui::Id,
    pub font_size: f32,
    prefs: Prefs,
    name: String,
    master: Option<Box<dyn MasterPty + Send>>,
    killer: Option<Box<dyn ChildKiller + Send + Sync>>,
    sink: Arc<Sink>,
    shared: Arc<Shared>,
    size: (u16, u16),
    /// The session does not redraw after a resize, so the lines on screen wrap again here.
    reflows: bool,
    /// The console host moves its own cursor past pictures, and counts with cells of 10 by 20.
    counted: bool,
    screen: pane::Screen,
    /// Anchor and moving end, both included.
    selection: Option<(Point, Point)>,
    selecting: bool,
    clicked: Option<Point>,
    focus: bool,
    focused: bool,
    alternate: bool,
    typed: Vec<String>,
    find: find::Find,
    paste: Option<paste::Pending>,
    /// Pass in which a menu asked the window for the clipboard.
    asked: Option<u64>,
    composing: String,
    /// Digits typed on the keypad while Alt is held.
    code: String,
    wheel: f32,
    mouse_button: Option<u8>,
    mouse_cell: Option<(u16, u16)>,
    link: Option<(find::Span, String)>,
}

impl Terminal {
    fn build(shared: Arc<Shared>, sink: Arc<Sink>) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let mut terminal = Self {
            widget: egui::Id::new(("terminal", NEXT.fetch_add(1, Ordering::Relaxed))),
            font_size: 14.,
            prefs: Prefs::default(),
            name: String::new(),
            master: None,
            killer: None,
            sink,
            shared,
            size: (ROWS, COLS),
            reflows: false,
            counted: false,
            screen: Default::default(),
            selection: None,
            selecting: false,
            clicked: None,
            focus: true,
            focused: false,
            alternate: false,
            typed: vec![],
            find: Default::default(),
            paste: None,
            asked: None,
            composing: String::new(),
            code: String::new(),
            wheel: 0.,
            mouse_button: None,
            mouse_cell: None,
            link: None,
        };
        terminal.apply_scheme();
        terminal
    }
    /// Tells this terminal from every other one, also from the next one in the same tab.
    pub fn identity(&self) -> egui::Id {
        self.widget
    }
    /// Name used for the log file. Call this before `configure`.
    pub fn set_name(&mut self, name: &str) {
        self.name = name.to_owned();
    }
    /// Apply changed preferences to a running terminal.
    pub fn configure(&mut self, prefs: &Prefs) {
        let old = std::mem::replace(&mut self.prefs, prefs.clone());
        if old.scheme != prefs.scheme {
            self.apply_scheme();
        }
        self.apply_scrollback();
        if old.log_folder != prefs.log_folder {
            let folder = prefs.log_folder.trim();
            *lock(&self.shared.log) = (!folder.is_empty()).then(|| {
                log::Log::start(folder, &self.name, self.size, Arc::downgrade(&self.shared))
            });
        }
        self.shared.repaint();
    }
    fn apply_scheme(&mut self) {
        let colors = paint::find(&self.prefs.scheme).report();
        self.shared.view().events().colors = colors;
    }
    /// Tried again before every frame, because this can have to wait.
    fn apply_scrollback(&mut self) {
        let lines = self.prefs.scrollback.clamp(100, 100_000);
        if self.shared.view().set_capacity(lines) {
            self.shared.changed();
        }
    }
    /// Input the user typed or pasted since the last call, for broadcasting and macros.
    /// Input delivered through `send` is excluded.
    pub fn take_typed(&mut self) -> Vec<String> {
        std::mem::take(&mut self.typed)
    }
    /// Wake this window for output, also before the terminal is first shown.
    pub fn watch(&self, ctx: &egui::Context) {
        *lock(&self.shared.viewport) = ctx.viewport_id();
        self.shared.context.get_or_init(|| ctx.clone());
    }
    /// True once after new output arrived.
    pub fn take_activity(&mut self) -> bool {
        self.shared.activity.swap(false, Ordering::AcqRel)
    }
    /// True once after the session rang the bell.
    pub fn take_bell(&mut self) -> bool {
        self.shared.bell.swap(false, Ordering::AcqRel)
    }
    /// Remote working directory reported by the shell through OSC 7.
    pub fn folder(&self) -> Option<String> {
        self.shared.view().events().folder.clone()
    }
    /// Window title set by the session.
    pub fn title(&self) -> Option<String> {
        lock(&self.shared.title).clone()
    }
    /// Open the search bar over this terminal.
    pub fn open_find(&mut self) {
        self.find.open = true;
        self.find.focus = true;
        self.shared.repaint();
    }
    fn close_find(&mut self) {
        self.find = Default::default();
    }
    /// Full scrollback and screen as text.
    #[cfg(any(test, feature = "testing"))]
    pub fn visible(&self) -> String {
        self.shared.view().visible()
    }
    pub fn text(&self) -> String {
        self.shared.view().text()
    }
    pub fn exited(&mut self) -> bool {
        !self.shared.open.load(Ordering::Acquire)
    }

    /// Show a line of Signalmast Terminals itself.
    pub fn note(&self, text: &str) {
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        self.shared.feed(format!("{text}\r\n").as_bytes(), |_| {})
    }
    pub fn send(&mut self, text: &str) {
        self.selection = None;
        self.shared.view().parser.screen_mut().set_scrollback(0);
        self.push(text.as_bytes().to_vec());
    }

    fn scroll(&mut self, lines: i64) {
        self.shared.view().scroll(lines);
    }

    fn selected(&self) -> Option<find::Span> {
        self.selection.map(|(a, b)| (a.min(b), a.max(b)))
    }
    /// Empty without a selection.
    pub fn selected_text(&self) -> String {
        let Some((start, end)) = self.selected() else {
            return String::new();
        };
        self.shared.view().text_between(start, end)
    }
    fn copy(&self, ctx: &egui::Context) {
        let text = self.selected_text();
        if !text.is_empty() {
            ctx.copy_text(text);
        }
    }
}

impl Terminal {
    /// End the program. The tab stays with its text.
    pub fn end(&mut self) {
        if let Some(killer) = &mut self.killer {
            let _ = killer.kill();
        }
    }
}
impl Drop for Terminal {
    fn drop(&mut self) {
        let open = self.shared.open.load(Ordering::Acquire);
        if let Some(killer) = self.killer.as_mut().filter(|_| open) {
            let _ = killer.kill();
        }
        if let Some(master) = self.master.take() {
            // Closing a Windows console waits for its programs.
            thread::spawn(move || drop(master));
        }
    }
}
