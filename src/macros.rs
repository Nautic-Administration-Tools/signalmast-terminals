//! Recorded terminal input. Saved only on this device, in macros.json beside the program.
use super::*;
use anyhow::Context;
use zeroize::Zeroizing;

const MAX: usize = 64 * 1024;
#[derive(Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Macro {
    pub name: String,
    pub text: String,
}
pub struct Recording {
    pub tab: u64,
    text: Zeroizing<String>,
}
impl Recording {
    /// Returns false when the macro is full.
    pub fn add(&mut self, typed: &str) -> bool {
        if self.text.len() + typed.len() > MAX {
            return false;
        }
        self.text.push_str(typed);
        true
    }
}
#[derive(Default)]
pub struct Review {
    /// Position in the list when an existing macro is edited.
    index: Option<usize>,
    name: String,
    text: Zeroizing<String>,
    problem: String,
}
/// Show input as editable text. A line end is the Enter key, other control keys become \xNN.
pub fn encode(input: &str) -> String {
    let mut s = String::new();
    for c in input.chars() {
        match c {
            '\r' => s.push('\n'),
            '\\' => s.push_str("\\\\"),
            c if (c as u32) < 32 || c as u32 == 127 => s += &format!("\\x{:02X}", c as u32),
            c => s.push(c),
        }
    }
    s
}
pub fn decode(text: &str) -> Result<String, String> {
    let mut s = String::new();
    let mut it = text.chars();
    while let Some(c) = it.next() {
        match c {
            '\n' => s.push('\r'),
            '\r' => {}
            '\\' => match it.next() {
                Some('\\') => s.push('\\'),
                Some('x') => {
                    let hex: String = it.by_ref().take(2).collect();
                    let n = u8::from_str_radix(&hex, 16)
                        .ok()
                        .filter(|n| *n < 128 && hex.len() == 2)
                        .ok_or(
                            "Write a control key as \\x and two digits, like \\x03 for Ctrl+C.",
                        )?;
                    s.push(n as char)
                }
                _ => return Err("Write \\\\ for a backslash.".into()),
            },
            c => s.push(c),
        }
    }
    Ok(s)
}
pub fn read() -> Vec<Macro> {
    std::fs::read(store::file("macros.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}
impl App {
    pub fn save_macros(&mut self, items: Vec<Macro>) -> anyhow::Result<()> {
        let file = store::file("macros.json");
        let _guard = store::guard(&file)?;
        // Another window may have saved macros since this one read them.
        match std::fs::read(&file) {
            Ok(b) => {
                let now: Vec<Macro> = serde_json::from_slice(&b)
                    .with_context(|| format!("Restore or delete the damaged {}", file.display()))?;
                if now != self.macros {
                    self.macros = now;
                    anyhow::bail!(
                        "Another Signalmast window changed the macros. Check the list and try again"
                    )
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        store::atomic(&file, &serde_json::to_vec_pretty(&items)?)?;
        self.macros = items;
        Ok(())
    }
    pub fn toggle_recording(&mut self) {
        if let Some(r) = self.recording.take() {
            if r.text.is_empty() {
                self.notice = "Nothing was typed, so there is no macro to save.".into();
                return;
            }
            self.review = Some(Review {
                index: None,
                name: format!("Macro {}", self.macros.len() + 1),
                text: Zeroizing::new(encode(&r.text)),
                problem: String::new(),
            })
        } else if let Some(tab) = self.front().filter(|t| t.shell()).map(|t| t.id) {
            self.recording = Some(Recording {
                tab,
                text: Default::default(),
            })
        }
    }
    /// Send a macro to the terminal in front, or to all included terminals in MultiExec.
    pub fn play(&mut self, text: &str) {
        let Some(id) = self.front().filter(|t| t.shell()).map(|t| t.id) else {
            self.notice = "Open a terminal to play a macro.".into();
            return;
        };
        let apart = self.here.is_some();
        let all = self
            .multi
            .as_ref()
            .filter(|m| !apart && !m.skip.contains(&id));
        let skip = all.map(|m| m.skip.clone());
        for t in &mut self.tabs {
            let chosen = t.id == id
                || t.window.is_none() && skip.as_ref().is_some_and(|s| !s.contains(&t.id));
            if let (true, View::Shell(term)) = (chosen, &mut t.term) {
                if !term.exited() {
                    term.send(text)
                }
            }
        }
    }
    pub fn macro_menu(&mut self, ui: &mut egui::Ui) {
        let record = if self.recording.is_some() {
            "Stop recording"
        } else {
            "Record input of this terminal"
        };
        if ui
            .add_enabled(self.available(Cmd::Record), egui::Button::new(record))
            .clicked()
        {
            self.toggle_recording();
            ui.close_menu()
        }
        if ui.button("Manage macros…").clicked() {
            self.manage_macros = true;
            ui.close_menu()
        }
        ui.separator();
        self.macro_list(ui)
    }
    pub fn macro_list(&mut self, ui: &mut egui::Ui) {
        if self.macros.is_empty() {
            ui.weak("No macros yet");
        }
        let shell = self.front().is_some_and(Tab::shell);
        let mut play = None;
        for m in &self.macros {
            let hint: String = encode(&m.text).chars().take(300).collect();
            if ui
                .add_enabled(shell, egui::Button::new(&m.name))
                .on_hover_text(format!("Play in the current terminal:\n{hint}"))
                .on_disabled_hover_text("Open a terminal to play this macro")
                .clicked()
            {
                play = Some(m.text.clone());
                ui.close_menu()
            }
        }
        if let Some(text) = play {
            self.play(&text)
        }
    }
    pub fn macro_dialogs(&mut self, ctx: &egui::Context) {
        if self.manage_macros && self.review.is_none() {
            let mut open = !dialogs::escape(ctx);
            let mut remove = None;
            let mut edit = None;
            dialogs::window("Macros", 430.)
                .open(&mut open)
                .show(ctx, |ui| {
                    ui.weak("Macros type recorded input again. They stay on this device.");
                    ui.add_space(4.);
                    if self.macros.is_empty() {
                        ui.label("No macros yet. Open a terminal, then choose Macros, Record.");
                    }
                    dialogs::scroll(ui, 60., |ui| {
                        for (i, m) in self.macros.iter().enumerate() {
                            ui.horizontal(|ui| {
                                if ui.button("Edit").clicked() {
                                    edit = Some(i)
                                }
                                if ui.button("Delete").clicked() {
                                    remove = Some(i)
                                }
                                ui.add(egui::Label::new(&m.name).truncate());
                            });
                        }
                    });
                });
            if let Some(i) = remove {
                let mut items = self.macros.clone();
                items.remove(i);
                if let Err(e) = self.save_macros(items) {
                    self.error = format!("Could not save macros: {e}")
                }
            }
            if let Some(i) = edit {
                self.review = Some(Review {
                    index: Some(i),
                    name: self.macros[i].name.clone(),
                    text: Zeroizing::new(encode(&self.macros[i].text)),
                    problem: String::new(),
                })
            }
            self.manage_macros = open;
        }
        let Some(mut r) = self.review.take() else {
            return;
        };
        let mut done = false;
        let mut open = !dialogs::escape(ctx);
        dialogs::window("Review macro", 480.)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "Passwords you typed are part of this text. The file is not encrypted. \
                     Remove them before you save.",
                );
                ui.add_space(4.);
                ui.label("Name");
                ui.text_edit_singleline(&mut r.name);
                ui.label("Input. Each line end presses Enter.");
                egui::ScrollArea::vertical()
                    .max_height(220.)
                    .show(ui, |ui| {
                        let mut field = egui::TextEdit::multiline(&mut *r.text)
                            .code_editor()
                            .desired_rows(7)
                            .desired_width(f32::INFINITY)
                            .show(ui);
                        field.state.clear_undoer();
                    });
                if !r.problem.is_empty() {
                    ui.colored_label(ui.visuals().error_fg_color, &r.problem);
                }
                ui.add_space(4.);
                ui.horizontal(|ui| {
                    if appearance::primary(ui, "Save macro").clicked() {
                        let result = decode(&r.text).and_then(|text| {
                            let name = r.name.trim().to_owned();
                            if name.is_empty() {
                                return Err("Enter a name.".into());
                            }
                            let mut items = self.macros.clone();
                            let item = Macro { name, text };
                            match r.index.and_then(|i| items.get_mut(i)) {
                                Some(m) => *m = item,
                                None => items.push(item),
                            }
                            self.save_macros(items)
                                .map_err(|e| format!("Could not save macros: {e}"))
                        });
                        match result {
                            Ok(()) => {
                                self.notice = format!("Macro \"{}\" saved", r.name.trim());
                                done = true
                            }
                            Err(e) => r.problem = e,
                        }
                    }
                    if ui.button("Discard").clicked() {
                        done = true
                    }
                });
            });
        if open && !done {
            self.review = Some(r)
        }
    }
}
#[test]
fn a_second_window_or_a_damaged_file_loses_no_macros() {
    let one = |name: &str| Macro {
        name: name.into(),
        text: "x".into(),
    };
    let (mut a, mut b) = (App::default(), App::default());
    a.save_macros(vec![one("a")]).unwrap();
    // The other window still has the old list.
    assert!(b.save_macros(vec![one("b")]).is_err());
    let mut items = b.macros.clone();
    items.push(one("b"));
    b.save_macros(items).unwrap();
    assert_eq!(read().len(), 2);
    let file = store::file("macros.json");
    std::fs::write(&file, "[{").unwrap();
    assert!(App::default().save_macros(vec![one("c")]).is_err());
    assert_eq!(std::fs::read(&file).unwrap(), b"[{");
}
#[test]
fn review_text_keeps_every_key() {
    let typed = "ls C:\\tmp\r\x03\x1b[A\tend\x7f";
    let shown = encode(typed);
    assert_eq!(shown, "ls C:\\\\tmp\n\\x03\\x1B[A\\x09end\\x7F");
    assert_eq!(decode(&shown).unwrap(), typed);
    assert!(decode("\\q").is_err());
    assert!(decode("\\xZZ").is_err());
    assert!(decode("\\x1").is_err());
}
