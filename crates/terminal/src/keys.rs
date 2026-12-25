//! xterm byte sequences for keys and mouse events.
use eframe::egui::{Key, Modifiers};
use vt100::{MouseProtocolEncoding, MouseProtocolMode};

pub fn sequence(key: Key, m: Modifiers, application: bool) -> Option<String> {
    use Key::*;
    let escape = if m.alt { "\x1b" } else { "" };
    if m.ctrl {
        let code = match key {
            _ if (A..=Z).contains(&key) => Some(key as u8 - A as u8 + 1),
            Space | Num2 => Some(0),
            OpenBracket | Num3 => Some(0x1b),
            Backslash | Num4 => Some(0x1c),
            CloseBracket | Num5 => Some(0x1d),
            Num6 => Some(0x1e),
            Slash | Num7 => Some(0x1f),
            Minus if m.shift => Some(0x1f),
            Num8 => Some(0x7f),
            Backspace => Some(8),
            _ => None,
        };
        if let Some(code) = code {
            return Some(format!("{escape}{}", char::from(code)));
        }
    }
    let modifier = 1 + u8::from(m.shift) + 2 * u8::from(m.alt) + 4 * u8::from(m.ctrl);
    let letter = |c: char, application: bool| {
        Some(if modifier > 1 {
            format!("\x1b[1;{modifier}{c}")
        } else if application {
            format!("\x1bO{c}")
        } else {
            format!("\x1b[{c}")
        })
    };
    let tilde = |n: u8| {
        Some(if modifier > 1 {
            format!("\x1b[{n};{modifier}~")
        } else {
            format!("\x1b[{n}~")
        })
    };
    match key {
        ArrowUp => letter('A', application),
        ArrowDown => letter('B', application),
        ArrowRight => letter('C', application),
        ArrowLeft => letter('D', application),
        Home => letter('H', application),
        End => letter('F', application),
        F1 => letter('P', true),
        F2 => letter('Q', true),
        F3 => letter('R', true),
        F4 => letter('S', true),
        Insert => tilde(2),
        Delete => tilde(3),
        PageUp => tilde(5),
        PageDown => tilde(6),
        F5 => tilde(15),
        F6 => tilde(17),
        F7 => tilde(18),
        F8 => tilde(19),
        F9 => tilde(20),
        F10 => tilde(21),
        F11 => tilde(23),
        F12 => tilde(24),
        F13 => tilde(25),
        F14 => tilde(26),
        F15 => tilde(28),
        F16 => tilde(29),
        F17 => tilde(31),
        F18 => tilde(32),
        F19 => tilde(33),
        F20 => tilde(34),
        Enter => Some(format!("{escape}\r")),
        Backspace => Some(format!("{escape}\x7f")),
        Escape => Some(format!("{escape}\x1b")),
        Tab if m.shift => Some("\x1b[Z".into()),
        Tab => Some(format!("{escape}\t")),
        _ => None,
    }
}

/// The character for a number typed with Alt on the keypad. A leading zero selects the Windows
/// code page, and other numbers the one of the console.
#[cfg(windows)]
pub fn character(code: &str) -> Option<String> {
    #[link(name = "kernel32")]
    extern "system" {
        fn MultiByteToWideChar(
            page: u32,
            flags: u32,
            text: *const u8,
            length: i32,
            wide: *mut u16,
            room: i32,
        ) -> i32;
    }
    const ANSI: u32 = 0;
    const OEM: u32 = 1;
    const PICTURES_FOR_CONTROLS: u32 = 4;
    let byte = [(code.parse::<u64>().ok()? % 256) as u8];
    let (page, flags) = if code.starts_with('0') {
        (ANSI, 0)
    } else {
        (OEM, PICTURES_FOR_CONTROLS)
    };
    let mut wide = [0_u16; 4];
    // SAFETY: the lengths describe the two buffers, which outlive the call.
    let count = unsafe { MultiByteToWideChar(page, flags, byte.as_ptr(), 1, wide.as_mut_ptr(), 4) };
    let text = String::from_utf16(wide.get(..usize::try_from(count).ok()?)?).ok()?;
    (!text.is_empty()).then_some(text)
}
#[cfg(not(windows))]
pub fn character(_: &str) -> Option<String> {
    None
}

#[derive(Clone, Copy, PartialEq)]
pub enum Mouse {
    Press,
    Release,
    Move,
}
/// `button` is 0 left, 1 middle, 2 right, 3 none, 64 wheel up, 65 wheel down.
pub fn mouse(
    kind: Mouse,
    button: u8,
    (row, col): (u16, u16),
    m: Modifiers,
    mode: MouseProtocolMode,
    encoding: MouseProtocolEncoding,
) -> Option<Vec<u8>> {
    let wanted = match mode {
        MouseProtocolMode::None => false,
        MouseProtocolMode::Press => kind == Mouse::Press,
        MouseProtocolMode::PressRelease => kind != Mouse::Move,
        MouseProtocolMode::ButtonMotion => kind != Mouse::Move || button != 3,
        MouseProtocolMode::AnyMotion => true,
    };
    if !wanted {
        return None;
    }
    let mut code = button;
    if mode != MouseProtocolMode::Press {
        code += 4 * u8::from(m.shift) + 8 * u8::from(m.alt) + 16 * u8::from(m.ctrl);
    }
    if kind == Mouse::Move {
        code += 32;
    }
    let (x, y) = (u32::from(col) + 1, u32::from(row) + 1);
    if encoding == MouseProtocolEncoding::Sgr {
        let end = if kind == Mouse::Release { 'm' } else { 'M' };
        return Some(format!("\x1b[<{code};{x};{y}{end}").into_bytes());
    }
    if kind == Mouse::Release {
        code |= 3;
    }
    let mut bytes = b"\x1b[M".to_vec();
    for value in [u32::from(code), x, y] {
        let value = value + 32;
        if encoding == MouseProtocolEncoding::Utf8 {
            let c = char::from_u32(value).filter(|_| value <= 2047)?;
            bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
        } else {
            // This encoding cannot express positions past column 223.
            bytes.push(u8::try_from(value).ok()?);
        }
    }
    Some(bytes)
}
