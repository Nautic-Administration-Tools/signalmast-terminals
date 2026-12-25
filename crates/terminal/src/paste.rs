//! Clipboard text is untrusted. It must not end bracketed paste or hide what it runs.
pub struct Pending {
    /// Who offers the text, when that is not the user.
    pub from: Option<String>,
    pub text: String,
    pub lines: usize,
    pub controls: usize,
    pub hidden: usize,
    pub preview: Vec<String>,
}
/// Characters that take no space or change the reading order.
pub fn hidden(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
        | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{feff}' | '\u{ffa0}'
        | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}')
}
/// Text that is safe to send, with line ends as Enter, and the number of removed controls.
pub fn clean(raw: &str) -> (String, usize) {
    let mut text = String::with_capacity(raw.len());
    let mut controls = 0;
    for c in raw.chars() {
        text.push(c);
        // Removing one marker can join the halves of another. The next characters show that.
        if c == '~' && (text.ends_with("\x1b[200~") || text.ends_with("\x1b[201~")) {
            text.truncate(text.len() - 6);
            controls += 1
        }
    }
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    let count = text.chars().count();
    let text: String = text
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\r' | '\t'))
        .collect();
    controls += count - text.chars().count();
    (text, controls)
}
impl Pending {
    pub fn new(raw: &str) -> Self {
        const LINES: usize = 8;
        const WIDTH: usize = 160;
        let (text, controls) = clean(raw);
        let body = text.strip_suffix('\r').unwrap_or(&text);
        let mut preview: Vec<String> = body
            .split('\r')
            .take(LINES)
            .map(|line| {
                let mut shown = String::new();
                for c in line.chars().take(WIDTH) {
                    if hidden(c) {
                        shown.push_str(&format!("<U+{:04X}>", c as u32));
                    } else {
                        shown.push(if c == '\t' { ' ' } else { c });
                    }
                }
                if line.chars().nth(WIDTH).is_some() {
                    shown.push_str("...");
                }
                shown
            })
            .collect();
        let lines = body.split('\r').count();
        if lines > LINES {
            preview.push(format!("... and {} more", lines - LINES));
        }
        Self {
            from: None,
            lines,
            controls,
            hidden: text.chars().filter(|c| hidden(*c)).count(),
            preview,
            text,
        }
    }
    pub fn risky(&self) -> bool {
        self.text.contains('\r') || self.controls > 0 || self.hidden > 0
    }
}
