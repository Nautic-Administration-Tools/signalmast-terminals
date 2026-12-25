//! What a MobaXterm import could not take over, shown after the import.
use super::*;

#[derive(Default)]
pub struct Imported {
    macros: bool,
    left: Vec<import::Left>,
}
impl Imported {
    pub fn shown(&self) -> bool {
        !self.left.is_empty()
    }
    /// Fictional entries for screenshots.
    pub fn example(&mut self) {
        let entry = |name: &str, reason: &str, partly| import::Left {
            name: name.into(),
            reason: reason.into(),
            partly,
        };
        self.left = vec![
            entry(
                "Lab/Core switch",
                "Flow control: Signalmast uses none until you set it",
                true,
            ),
            entry(
                "Lab/Terminal",
                "Shell: MobaXterm used its own Bash. Signalmast opens Git Bash, which has other programs",
                true,
            ),
            entry(
                "Office/Files",
                "The format of File bookmarks is not known. Create this session in Signalmast",
                false,
            ),
        ];
    }
    pub fn choice(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(&mut self.macros, "Also import macros")
            .on_hover_text(
                "Macros can contain passwords that you typed. Signalmast stores them unencrypted.",
            );
    }
}
impl App {
    pub fn merge_report(&mut self, report: import::Report) -> anyhow::Result<()> {
        let skipped = report.skipped();
        let found = report.macros.len();
        self.merge_rows(report.profiles, skipped)?;
        let mut left = report.left;
        if self.imported.macros {
            let mut all = self.macros.clone();
            for (name, text) in report.macros {
                if !all.iter().any(|m| m.name == name && m.text == text) {
                    all.push(macros::Macro { name, text })
                }
            }
            let added = all.len() - self.macros.len();
            if added > 0 {
                self.save_macros(all)?;
            }
            self.notice += &format!(" · {added} macros");
        } else {
            left.retain(|l| !l.name.starts_with("Macro ") || l.partly);
            if found > 0 {
                self.notice += &format!(" · {found} macros were not imported");
            }
        }
        self.imported.left = left;
        Ok(())
    }
    pub fn imported_window(&mut self, ctx: &egui::Context) {
        if !self.imported.shown() || self.import_path.is_some() {
            return;
        }
        let mut open = !dialogs::escape(ctx);
        let mut done = false;
        dialogs::window("Not imported", 560.)
            .max_width(dialogs::breadth(ctx))
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label("The rest was imported. Check these entries.");
                ui.add_space(4.);
                let left = &self.imported.left;
                egui::ScrollArea::vertical()
                    .max_height((dialogs::room(ctx) - 90.).clamp(80., 320.))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for l in left {
                            let state = if l.partly { "" } else { "skipped. " };
                            let text = format!("{}: {state}{}", l.name, l.reason);
                            ui.add(egui::Label::new(text).wrap());
                        }
                    });
                ui.add_space(8.);
                ui.horizontal(|ui| {
                    if appearance::primary(ui, "Close").clicked() {
                        done = true
                    }
                    if ui.button("Copy list").clicked() {
                        let lines: Vec<_> = left
                            .iter()
                            .map(|l| format!("{}: {}", l.name, l.reason))
                            .collect();
                        ctx.copy_text(lines.join("\n"))
                    }
                });
            });
        if !open || done {
            self.imported.left.clear()
        }
    }
}
#[test]
fn macros_are_imported_only_when_asked() {
    let report = || import::Report {
        macros: vec![("Login".into(), "secret\r".into())],
        left: vec![import::Left {
            name: "Lab/Old".into(),
            reason: "The port is not valid".into(),
            partly: false,
        }],
        ..Default::default()
    };
    let mut a = App::default();
    a.merge_report(report()).unwrap();
    assert!(a.macros.is_empty() && a.notice.contains("1 macros were not imported"));
    assert!(a.modal() && a.imported.shown());
    a.imported.macros = true;
    a.merge_report(report()).unwrap();
    a.merge_report(report()).unwrap();
    assert_eq!(a.macros.len(), 1);
    assert_eq!(macros::read().len(), 1);
}
