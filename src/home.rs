//! Start page.
use super::*;
use appearance::{accent, bold, named, primary};
use egui::{pos2, vec2, Id, Rect, Sense, Ui};

impl App {
    pub fn landing(&mut self, ui: &mut Ui) {
        egui::ScrollArea::vertical()
            .id_salt("start")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let full = ui.available_width();
                let w = (full - 40.).clamp(260., 780.);
                let side = ((full - w) / 2.).max(0.);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.;
                    ui.add_space(side);
                    ui.vertical(|ui| {
                        ui.set_width(w);
                        ui.spacing_mut().item_spacing = vec2(8., 6.);
                        self.start_page(ui, w)
                    });
                });
            });
    }
    fn start_page(&mut self, ui: &mut Ui, w: f32) {
        let tall = ui.ctx().screen_rect().height() > 620.;
        ui.add_space(if tall { 34. } else { 12. });
        ui.horizontal(|ui| {
            if let Some(icon) = &self.logo {
                ui.image((icon.id(), vec2(42., 42.)));
                ui.add_space(4.);
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.;
                ui.label(bold("Signalmast Terminals").size(22.));
                ui.weak("Terminals, desktops and files in one window  ·  Alpha");
            });
        });
        ui.add_space(if tall { 14. } else { 6. });
        self.quick_field(ui, true);
        ui.add_space(4.);
        ui.horizontal_wrapped(|ui| {
            if primary(ui, "Start local terminal").clicked() {
                self.new_session(Kind::Local)
            }
            if ui.button("New session").clicked() {
                self.new_session(Kind::Ssh)
            }
            if !self.previous.is_empty() && ui.button("Recover previous sessions").clicked() {
                self.recovery = true
            }
            if ui
                .button("All commands")
                .on_hover_text("Ctrl+Shift+P")
                .clicked()
            {
                self.palette = Some(Default::default())
            }
        });
        ui.add_space(if tall { 16. } else { 8. });
        if self.profiles.is_empty() && self.find.text.trim().is_empty() {
            self.empty_catalog(ui)
        }
        self.hints(ui);
        self.update_index();
        let query = self.find.text.trim();
        if !query.is_empty() {
            let rows: Vec<_> = self
                .index
                .search(query)
                .take(12)
                .map(|i| self.profiles[i].clone())
                .collect();
            if !rows.is_empty() {
                self.cards(ui, w, "Matching saved sessions", rows)
            }
            return;
        }
        let favorites: Vec<_> = self
            .index
            .favorites
            .iter()
            .take(12)
            .map(|&i| self.profiles[i].clone())
            .collect();
        let recent: Vec<_> = self.recent.iter().take(9).cloned().collect();
        let plain = favorites.is_empty() && recent.is_empty();
        if !favorites.is_empty() {
            self.cards(ui, w, "Favorites", favorites)
        }
        if !recent.is_empty() {
            self.cards(ui, w, "Recent", recent)
        }
        if plain && !self.profiles.is_empty() {
            let rows = self.profiles.iter().take(9).cloned().collect();
            self.cards(ui, w, "Saved sessions", rows)
        }
        ui.add_space(16.);
    }
    fn empty_catalog(&mut self, ui: &mut Ui) {
        ui.label(bold("Bring your sessions").size(15.));
        ui.weak(
            "Signalmast copies names, addresses, ports and user names. Passwords stay where they are.",
        );
        ui.horizontal_wrapped(|ui| {
            for cmd in [Cmd::Import, Cmd::Putty, Cmd::SshConfig] {
                if ui.button(cmd.label()).clicked() {
                    self.run(cmd, ui.ctx())
                }
            }
        });
        ui.add_space(14.);
    }
    fn hints(&mut self, ui: &mut Ui) {
        if self.local.hints_seen {
            return;
        }
        let mut done = false;
        egui::Frame::new()
            .fill(ui.visuals().faint_bg_color)
            .corner_radius(7)
            .inner_margin(egui::Margin::symmetric(12, 9))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                for text in [
                    "Double-click a session in the sidebar to connect. Settings, Display can change this to one click.",
                    "Ctrl+Shift+P finds every session and command.",
                    "Choose Files above an SSH terminal to see its files beside it.",
                ] {
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(vec2(8., 16.), Sense::hover());
                        ui.painter().circle_filled(r.center(), 2.5, accent(ui));
                        ui.add(egui::Label::new(text).wrap());
                    });
                }
                done = ui.small_button("Got it").clicked();
            });
        ui.add_space(12.);
        if done {
            self.local.hints_seen = true;
            self.save_local()
        }
    }
    fn cards(&mut self, ui: &mut Ui, w: f32, heading: &str, rows: Vec<Profile>) {
        ui.label(bold(heading).size(14.));
        ui.add_space(2.);
        let n = ((w / 235.).floor() as usize).clamp(1, 3);
        let gap = 8.;
        let size = vec2((w - gap * (n - 1) as f32) / n as f32, 52.);
        let mut go = None;
        for (line, chunk) in rows.chunks(n).enumerate() {
            let (all, _) = ui.allocate_exact_size(vec2(w, size.y), Sense::hover());
            for (i, p) in chunk.iter().enumerate() {
                let at = all.min + vec2(i as f32 * (size.x + gap), 0.);
                let r = Rect::from_min_size(at, size);
                if self.card(ui, r, Id::new(("card", heading, line, i)), p) {
                    go = Some(p.clone())
                }
            }
        }
        ui.add_space(12.);
        if let Some(p) = go {
            self.launch(p)
        }
    }
    fn card(&self, ui: &mut Ui, rect: Rect, id: Id, p: &Profile) -> bool {
        let r = ui.interact(rect, id, Sense::click());
        let v = ui.visuals().clone();
        let fill = if r.hovered() {
            v.widgets.hovered.weak_bg_fill
        } else {
            v.panel_fill
        };
        ui.painter().rect_filled(rect, 7., fill);
        if r.has_focus() {
            ui.painter()
                .rect_stroke(rect, 7., (2., accent(ui)), egui::StrokeKind::Inside);
        }
        if let Ok(c) = Color32::from_hex(&p.color) {
            let bar = Rect::from_min_size(rect.min + vec2(0., 10.), vec2(3., rect.height() - 20.));
            ui.painter().rect_filled(bar, 1.5, c);
        }
        chrome::kind_icon(ui, rect.left_center() + vec2(24., 0.), p.kind, 0.95, false);
        let name = short_label(p);
        let folder = p.name.rsplit_once('/').map(|x| x.0).unwrap_or_default();
        let detail = match (p.kind, p.host.is_empty()) {
            (Kind::Local, _) => "On this device".into(),
            (k, true) => k.label().into(),
            (k, _) => format!("{}   {}", k.label(), p.host),
        };
        let width = rect.width() - 54.;
        let text = |text: &str, style: egui::TextStyle, color, y| {
            let mut job = egui::text::LayoutJob::simple_singleline(
                text.into(),
                style.resolve(ui.style()),
                color,
            );
            job.wrap = egui::text::TextWrapping::truncate_at_width(width);
            let g = ui.fonts(|f| f.layout_job(job));
            ui.painter()
                .galley(pos2(rect.left() + 44., rect.top() + y), g, color);
        };
        text(&name, egui::TextStyle::Body, v.strong_text_color(), 8.);
        text(&detail, egui::TextStyle::Small, v.weak_text_color(), 28.);
        let tip = if folder.is_empty() {
            format!("Connect to {name}")
        } else {
            format!("Connect to {name}\nFolder {folder}")
        };
        named(r.on_hover_text(tip), &format!("Connect to {name}")).clicked()
    }
}
fn short_label(p: &Profile) -> String {
    if p.name.trim().is_empty() && !p.host.is_empty() {
        if p.user.is_empty() {
            p.host.clone()
        } else {
            format!("{}@{}", p.user, p.host)
        }
    } else {
        workspace::short(p)
    }
}
