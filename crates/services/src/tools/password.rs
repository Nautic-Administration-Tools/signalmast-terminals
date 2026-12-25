//! Random passwords from the system random source. Nothing is saved.
use super::job;
use anyhow::{ensure, Result};
use eframe::egui;
use zeroize::Zeroizing;

pub const SETS: [(&str, &str); 4] = [
    ("a-z", "abcdefghijklmnopqrstuvwxyz"),
    ("A-Z", "ABCDEFGHIJKLMNOPQRSTUVWXYZ"),
    ("0-9", "0123456789"),
    ("Symbols", "!#$%&()*+,-./:;<=>?@[]^_{|}~"),
];
const LOOKALIKES: &str = "Il1O0o|";

/// Uniform index below n (at most 256). Bytes past the last full multiple are redrawn.
fn index(n: usize) -> Result<usize> {
    let limit = 256 - 256 % n;
    loop {
        let mut byte = [0];
        getrandom::fill(&mut byte)
            .map_err(|e| anyhow::anyhow!("Random source unavailable: {e}"))?;
        if usize::from(byte[0]) < limit {
            return Ok(usize::from(byte[0]) % n);
        }
    }
}

pub fn generate(length: usize, sets: [bool; 4], plain: bool) -> Result<Zeroizing<String>> {
    let classes: Vec<Vec<char>> = SETS
        .iter()
        .zip(sets)
        .filter(|(_, on)| *on)
        .map(|((_, set), _)| {
            set.chars()
                .filter(|&c| !plain || !LOOKALIKES.contains(c))
                .collect()
        })
        .collect();
    ensure!(!classes.is_empty(), "Select at least one kind of character");
    ensure!((8..=128).contains(&length), "Choose 8 to 128 characters");
    let alphabet: Vec<char> = classes.concat();
    // Redrawing the whole password keeps it uniform while every chosen kind appears.
    loop {
        let mut password = Zeroizing::new(String::with_capacity(length));
        for _ in 0..length {
            password.push(alphabet[index(alphabet.len())?]);
        }
        if classes
            .iter()
            .all(|class| password.chars().any(|c| class.contains(&c)))
        {
            return Ok(password);
        }
    }
}

pub struct Generator {
    length: usize,
    sets: [bool; 4],
    plain: bool,
    value: Zeroizing<String>,
    error: String,
}
impl Default for Generator {
    fn default() -> Self {
        Self {
            length: 20,
            sets: [true; 4],
            plain: true,
            value: Default::default(),
            error: String::new(),
        }
    }
}
impl Generator {
    pub fn clear(&mut self) {
        self.value = Default::default();
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        ui.weak("Passwords are not saved. Store one in the vault if you need it again.");
        ui.horizontal(|ui| {
            let label = ui.label("Length");
            ui.add(egui::Slider::new(&mut self.length, 8..=128))
                .labelled_by(label.id);
        });
        ui.horizontal(|ui| {
            for ((name, _), on) in SETS.iter().zip(&mut self.sets) {
                ui.checkbox(on, *name);
            }
        });
        ui.checkbox(&mut self.plain, "Skip look-alikes such as l, 1, O and 0");
        ui.horizontal(|ui| {
            if crate::ui::primary(ui, "Generate").clicked() {
                self.error.clear();
                match generate(self.length, self.sets, self.plain) {
                    Ok(p) => self.value = p,
                    Err(e) => {
                        self.clear();
                        self.error = e.to_string()
                    }
                }
            }
            if !self.value.is_empty()
                && ui
                    .button("Copy password")
                    .on_hover_text("Other programs can read the clipboard")
                    .clicked()
            {
                ui.ctx().copy_text(self.value.to_string());
            }
        });
        job::error(ui, &self.error);
        if !self.value.is_empty() {
            ui.add(egui::Label::new(egui::RichText::new(self.value.as_str()).monospace()).wrap());
        }
    }
}
