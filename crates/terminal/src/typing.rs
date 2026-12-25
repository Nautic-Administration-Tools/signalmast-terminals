//! Keys, typed text and pasted text.
use super::*;
use eframe::egui::{Event, ImeEvent, Key};

impl Terminal {
    fn record(&mut self, text: &str) {
        // Nobody may be collecting. Never keep part of an entry.
        const KEEP: usize = 4096;
        if self.typed.len() >= KEEP
            || self.typed.iter().map(String::len).sum::<usize>() > 2 * MAX_INPUT
        {
            self.typed.clear();
        }
        self.typed.push(text.to_owned());
    }
    pub(super) fn type_text(&mut self, text: &str) {
        self.send(text);
        self.record(text);
    }
    /// `typed` input also goes to MultiExec and to a macro that is being recorded.
    fn paste_text(&mut self, text: &str, typed: bool) {
        let bracketed = self.shared.view().screen().bracketed_paste();
        let sent = if bracketed {
            format!("\x1b[200~{text}\x1b[201~")
        } else {
            text.to_owned()
        };
        self.shared.view().parser.screen_mut().set_scrollback(0);
        self.selection = None;
        if self.push(sent.into_bytes()) && typed {
            self.record(text);
        }
    }
    pub(super) fn offer_paste(&mut self, raw: &str) {
        let pending = paste::Pending::new(raw);
        if self.prefs.confirm_multiline_paste && pending.risky() {
            self.paste = Some(pending);
        } else if !pending.text.is_empty() {
            self.paste_text(&pending.text, true);
        }
    }
    /// Show text that `from` wants to type. Only the user can send it, and only to
    /// this terminal. False when this
    /// terminal cannot take it now.
    pub fn offer(&mut self, raw: &str, from: &str) -> bool {
        let pending = paste::Pending {
            from: Some(from.into()),
            ..paste::Pending::new(raw)
        };
        let free = self.paste.is_none() && !self.exited() && !pending.text.is_empty();
        if free {
            self.paste = Some(pending);
            self.shared.repaint();
        }
        free
    }

    pub(super) fn ask_paste(&mut self, ctx: &egui::Context) {
        self.asked = Some(ctx.cumulative_pass_nr());
        ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
    }
    /// The clipboard comes one frame later. The menu that asked still counts as open then, and
    /// the text belongs to this terminal, whatever has the focus.
    pub(super) fn take_paste(&mut self, ui: &egui::Ui) {
        let Some(asked) = self.asked.take() else {
            return;
        };
        let text = ui.input_mut(|i| {
            let at = i.events.iter().position(|e| matches!(e, Event::Paste(_)))?;
            match i.events.remove(at) {
                Event::Paste(text) => Some(text),
                _ => None,
            }
        });
        match text {
            Some(text) => self.offer_paste(&text),
            None if ui.ctx().cumulative_pass_nr() < asked + 2 => self.asked = Some(asked),
            None => {}
        }
    }

    pub fn keyboard(&mut self, ui: &egui::Ui) {
        if !ui.is_enabled() || ui.memory(|m| m.any_popup_open()) {
            return;
        }
        let (events, held) = ui.input(|i| (i.events.clone(), i.modifiers));
        // A quick press and release arrive together. Then only the release still tells whether
        // Shift was held.
        let shift = held.shift
            || events.iter().any(|e| {
                matches!(e, Event::Key { key: Key::C, pressed: false, modifiers, .. } if modifiers.shift)
            });
        if let Some(pending) = &self.paste {
            // Text of someone else arrives at any moment, also just before the user presses Enter.
            let enter = pending.from.is_none();
            for e in events {
                match e {
                    Event::Key {
                        key: Key::Enter,
                        pressed: true,
                        ..
                    } if enter => return self.finish_paste(true),
                    Event::Key {
                        key: Key::Escape,
                        pressed: true,
                        ..
                    } => return self.finish_paste(false),
                    _ => {}
                }
            }
            return;
        }
        let ended = self.exited();
        let (application, alternate) = {
            let core = self.shared.view();
            let screen = core.screen();
            (screen.application_cursor(), screen.alternate_screen())
        };
        let mac = cfg!(target_os = "macos");
        let page = i64::from(self.size.0.saturating_sub(1).max(1));
        let mut events = events.into_iter().peekable();
        while let Some(e) = events.next() {
            match &e {
                // An input method handles these keys itself, and still they arrive here.
                Event::Key { .. } if !self.composing.is_empty() => continue,
                Event::Key { modifiers, .. } if !modifiers.alt => self.finish_code(),
                _ => {}
            }
            match e {
                Event::Copy if self.selection.is_some() => {
                    self.copy(ui.ctx());
                    // The next Ctrl+C interrupts again.
                    self.selection = None;
                }
                Event::Copy if shift || mac || insert_held() || ended => {}
                Event::Copy => self.type_text("\x03"),
                Event::Key {
                    key: Key::Insert,
                    pressed: true,
                    modifiers: m,
                    ..
                } if m.ctrl && !m.shift && !m.alt => self.copy(ui.ctx()),
                Event::Key {
                    key,
                    pressed: true,
                    modifiers: m,
                    ..
                } if m.shift
                    && !m.ctrl
                    && !m.alt
                    && !alternate
                    && matches!(key, Key::PageUp | Key::PageDown | Key::Home | Key::End) =>
                {
                    self.scroll(match key {
                        Key::PageUp => page,
                        Key::PageDown => -page,
                        Key::Home => i64::MAX / 2,
                        _ => i64::MIN / 2,
                    });
                }
                _ if ended => {}
                Event::Cut if held.shift && !held.ctrl => self.type_text("\x1b[3;2~"),
                Event::Cut if !mac => self.type_text("\x18"),
                Event::Paste(s) => {
                    self.offer_paste(&s);
                    if self.paste.is_some() {
                        // Later keys were meant for the text that is now waiting.
                        return;
                    }
                }
                Event::Text(s) | Event::Ime(ImeEvent::Commit(s)) => {
                    self.composing.clear();
                    let s: String = s.chars().filter(|c| !c.is_control()).collect();
                    if !s.is_empty() {
                        self.type_text(&s)
                    }
                }
                Event::Ime(ImeEvent::Preedit(s)) => self.composing = s,
                Event::Ime(ImeEvent::Disabled) => self.composing.clear(),
                Event::Key {
                    key,
                    pressed: true,
                    modifiers: m,
                    ..
                } => {
                    if key == Key::Insert && m.shift {
                        self.ask_paste(ui.ctx());
                        continue;
                    }
                    if m.mac_cmd {
                        continue;
                    }
                    if m.alt {
                        if let Some(Event::Text(text)) = events.peek() {
                            // AltGr arrives as Ctrl+Alt on Windows, and Option composes on macOS.
                            // The text event that follows is what the user typed.
                            if !m.ctrl && !mac {
                                let text = format!("\x1b{text}");
                                events.next();
                                self.type_text(&text);
                            }
                            continue;
                        }
                    }
                    if let Some(s) = keys::sequence(key, m, application) {
                        self.type_text(&s);
                    } else if m.alt && !m.ctrl && !mac && key.name().chars().count() == 1 {
                        let name = key.name();
                        // Windows makes no text of keypad digits, because they form a character
                        // code. The row above the letters does have text.
                        if cfg!(windows) && !m.shift && name.as_bytes()[0].is_ascii_digit() {
                            if self.code.len() < 10 {
                                self.code.push_str(name);
                            }
                            continue;
                        }
                        let name = if m.shift {
                            name.to_owned()
                        } else {
                            name.to_lowercase()
                        };
                        self.type_text(&format!("\x1b{name}"));
                    }
                }
                _ => {}
            }
        }
        if !held.alt {
            self.finish_code();
        }
    }
    /// Type the character of an Alt code. The window library drops it.
    fn finish_code(&mut self) {
        let code = std::mem::take(&mut self.code);
        if let Some(text) = keys::character(&code).filter(|_| !self.exited()) {
            self.type_text(&text);
        }
    }
    pub(super) fn finish_paste(&mut self, accept: bool) {
        if let Some(pending) = self.paste.take() {
            if accept {
                self.paste_text(&pending.text, pending.from.is_none());
            }
        }
    }
}

/// egui reports Ctrl+Insert and Ctrl+C as the same copy event. Without a selection only
/// Ctrl+C may interrupt the program.
#[cfg(windows)]
fn insert_held() -> bool {
    #[link(name = "user32")]
    extern "system" {
        fn GetAsyncKeyState(key: i32) -> i16;
    }
    const VK_INSERT: i32 = 0x2d;
    // SAFETY: this call only reads the keyboard state.
    unsafe { GetAsyncKeyState(VK_INSERT) < 0 }
}
#[cfg(not(windows))]
fn insert_held() -> bool {
    false
}
