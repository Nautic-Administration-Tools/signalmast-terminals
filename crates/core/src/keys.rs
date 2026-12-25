//! Translate egui keyboard events to X keysyms.
use eframe::egui::{Event, ImeEvent, Key, Modifiers};

pub const SHIFT: u32 = 0xffe1;
pub const CONTROL: u32 = 0xffe3;
pub const ALT: u32 = 0xffe9;
pub const SUPER: u32 = 0xffeb;
pub const TAB: u32 = 0xff09;
pub const ESCAPE: u32 = 0xff1b;
pub const DELETE: u32 = 0xffff;
pub const PRINT: u32 = 0xff61;
pub const F4: u32 = 0xffc1;
const INSERT: u32 = 0xff63;
const RETURN: u32 = 0xff0d;

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Key(bool, u32),
    /// Local clipboard text that the next paste on the server should use.
    Clipboard(String),
}

pub fn keysym(c: char) -> Option<u32> {
    Some(match c {
        '\n' | '\r' => RETURN,
        '\t' => TAB,
        ' '..='~' | '\u{a0}'..='\u{ff}' => c as u32,
        c if c.is_control() => return None,
        c => 0x0100_0000 + c as u32,
    })
}

fn named(key: Key) -> Option<u32> {
    Some(match key {
        Key::ArrowLeft => 0xff51,
        Key::ArrowUp => 0xff52,
        Key::ArrowRight => 0xff53,
        Key::ArrowDown => 0xff54,
        Key::Escape => ESCAPE,
        Key::Tab => TAB,
        Key::Backspace => 0xff08,
        Key::Enter => RETURN,
        Key::Insert => INSERT,
        Key::Delete => DELETE,
        Key::Home => 0xff50,
        Key::End => 0xff57,
        Key::PageUp => 0xff55,
        Key::PageDown => 0xff56,
        key if (Key::F1..=Key::F35).contains(&key) => 0xffbe + (key as u32 - Key::F1 as u32),
        _ => return None,
    })
}

/// The character of a key when no text arrives, as with Ctrl or Alt.
fn printable(key: Key, shift: bool) -> Option<u32> {
    let c = match key {
        Key::Space => ' ',
        Key::Colon => ':',
        Key::Comma => ',',
        Key::Backslash => '\\',
        Key::Slash => '/',
        Key::Pipe => '|',
        Key::Questionmark => '?',
        Key::Exclamationmark => '!',
        Key::OpenBracket => '[',
        Key::CloseBracket => ']',
        Key::OpenCurlyBracket => '{',
        Key::CloseCurlyBracket => '}',
        Key::Backtick => '`',
        Key::Minus => '-',
        Key::Period => '.',
        Key::Plus => '+',
        Key::Equals => '=',
        Key::Semicolon => ';',
        Key::Quote => '\'',
        key if (Key::Num0..=Key::Num9).contains(&key) => {
            (b'0' + (key as u8 - Key::Num0 as u8)) as char
        }
        key if (Key::A..=Key::Z).contains(&key) => {
            let c = (b'a' + (key as u8 - Key::A as u8)) as char;
            if shift {
                c.to_ascii_uppercase()
            } else {
                c
            }
        }
        _ => return None,
    };
    keysym(c)
}

/// Remembers what the server believes is held down.
#[derive(Default)]
pub struct Keyboard {
    // The physical key identifies the release, even when Shift changed in between.
    held: Vec<(Key, u32)>,
    mods: Modifiers,
    pasted: bool,
}
impl Keyboard {
    pub fn handle(&mut self, events: &[Event], now: Modifiers) -> Vec<Action> {
        let mut out = Vec::new();
        let mut events = events.iter().peekable();
        while let Some(event) = events.next() {
            match event {
                Event::Key {
                    key,
                    physical_key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    self.modifiers(*modifiers, &mut out);
                    let id = physical_key.unwrap_or(*key);
                    if let Some(sym) = named(*key) {
                        self.press(id, sym, &mut out);
                    } else if let Some(Event::Text(text)) = events.peek() {
                        events.next();
                        let mut chars = text.chars();
                        match (chars.next(), chars.next()) {
                            (Some(c), None) => {
                                // Option composes characters on a Mac. It is not Alt then.
                                let composed = cfg!(target_os = "macos")
                                    && modifiers.alt
                                    && keysym(c) != printable(*key, modifiers.shift);
                                if composed {
                                    let plain = Modifiers {
                                        alt: false,
                                        ..*modifiers
                                    };
                                    self.modifiers(plain, &mut out);
                                    tap(c, &mut out);
                                } else if let Some(sym) = keysym(c) {
                                    self.press(id, sym, &mut out);
                                }
                            }
                            _ => text.chars().for_each(|c| tap(c, &mut out)),
                        }
                    } else if modifiers.any() && *modifiers != Modifiers::SHIFT {
                        if let Some(sym) = printable(*key, modifiers.shift) {
                            self.press(id, sym, &mut out);
                        }
                    }
                    // Otherwise this is a dead key. Its text follows with the next key.
                }
                Event::Key {
                    key,
                    physical_key,
                    pressed: false,
                    modifiers,
                    ..
                } => {
                    let id = physical_key.unwrap_or(*key);
                    if let Some(at) = self.held.iter().position(|(k, _)| *k == id) {
                        out.push(Action::Key(false, self.held.remove(at).1));
                    } else if *key == Key::V && modifiers.command && !self.pasted {
                        // An empty local clipboard hides the key press from us.
                        self.modifiers(*modifiers, &mut out);
                        tap(if modifiers.shift { 'V' } else { 'v' }, &mut out);
                    }
                    if *key == Key::V {
                        self.pasted = false;
                    }
                }
                Event::Text(text) | Event::Ime(ImeEvent::Commit(text)) => {
                    text.chars().for_each(|c| tap(c, &mut out))
                }
                Event::Copy => self.command('c', now, &mut out),
                Event::Cut if now.shift && !now.command => {
                    self.modifiers(now, &mut out);
                    stroke(DELETE, &mut out);
                }
                Event::Cut => self.command('x', now, &mut out),
                Event::Paste(text) => {
                    out.push(Action::Clipboard(text.clone()));
                    if now.shift && !now.command {
                        self.modifiers(now, &mut out);
                        stroke(INSERT, &mut out);
                    } else {
                        self.pasted = true;
                        self.command('v', now, &mut out);
                    }
                }
                _ => {}
            }
        }
        self.modifiers(now, &mut out);
        out
    }

    pub fn release_all(&mut self) -> Vec<Action> {
        let mut out: Vec<_> = self
            .held
            .drain(..)
            .map(|(_, sym)| Action::Key(false, sym))
            .collect();
        self.modifiers(Modifiers::NONE, &mut out);
        self.pasted = false;
        out
    }

    fn press(&mut self, id: Key, sym: u32, out: &mut Vec<Action>) {
        match self.held.iter_mut().find(|(k, _)| *k == id) {
            Some((_, old)) if *old != sym => {
                out.push(Action::Key(false, *old));
                *old = sym;
            }
            Some(_) => {}
            None => self.held.push((id, sym)),
        }
        out.push(Action::Key(true, sym));
    }

    /// egui reports copy, cut and paste shortcuts instead of the keys.
    fn command(&mut self, c: char, now: Modifiers, out: &mut Vec<Action>) {
        let mods = if cfg!(target_os = "macos") {
            Modifiers {
                mac_cmd: true,
                ..now
            }
        } else {
            Modifiers { ctrl: true, ..now }
        };
        self.modifiers(mods, out);
        tap(if now.shift { c.to_ascii_uppercase() } else { c }, out);
    }

    fn modifiers(&mut self, now: Modifiers, out: &mut Vec<Action>) {
        for (sym, old, new) in [
            (SHIFT, self.mods.shift, now.shift),
            (CONTROL, self.mods.ctrl, now.ctrl),
            (ALT, self.mods.alt, now.alt),
            (SUPER, self.mods.mac_cmd, now.mac_cmd),
        ] {
            if old != new {
                out.push(Action::Key(new, sym));
            }
        }
        self.mods = now;
    }
}

fn stroke(sym: u32, out: &mut Vec<Action>) {
    out.extend([Action::Key(true, sym), Action::Key(false, sym)]);
}
fn tap(c: char, out: &mut Vec<Action>) {
    if let Some(sym) = keysym(c) {
        stroke(sym, out);
    }
}
