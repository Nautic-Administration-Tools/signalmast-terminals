//! Short notices fade. Errors stay until the user dismisses them.
use crate::appearance::accent;
use eframe::egui::{self, Color32};

const SHOWN: f64 = 6.;
const FADE: f64 = 0.6;
pub const AREA: &str = "toasts";
const MAX: usize = 4;
pub struct Toast {
    pub text: String,
    pub error: bool,
    until: Option<f64>,
}
#[derive(Default)]
pub struct Toasts {
    pub items: Vec<Toast>,
}
impl Toasts {
    pub fn push(&mut self, text: String, error: bool) {
        self.items.retain(|t| t.text != text);
        self.items.push(Toast {
            text,
            error,
            until: None,
        });
        // Old notices make room first, so an error is never pushed out by a notice.
        while self.items.len() > MAX {
            let i = self.items.iter().position(|t| !t.error).unwrap_or(0);
            self.items.remove(i);
        }
    }
    fn expire(&mut self, now: f64) {
        for t in &mut self.items {
            t.until.get_or_insert(now + SHOWN);
        }
        self.items
            .retain(|t| t.error || t.until.is_none_or(|end| end > now));
    }
    /// Text and buttons of one toast. Returns true to dismiss it.
    fn row(ui: &mut egui::Ui, t: &Toast, width: f32) -> bool {
        let mut close = false;
        let color = if t.error {
            ui.visuals().error_fg_color
        } else {
            accent(ui)
        };
        ui.horizontal_top(|ui| {
            let (r, _) = ui.allocate_exact_size(egui::vec2(8., 18.), egui::Sense::hover());
            ui.painter().circle_filled(r.center(), 3.5, color);
            ui.vertical(|ui| {
                ui.set_max_width(width);
                ui.add(egui::Label::new(&t.text).wrap());
                if t.error {
                    ui.horizontal(|ui| {
                        if ui.small_button("Copy").clicked() {
                            ui.ctx().copy_text(t.text.clone())
                        }
                        close = ui.small_button("Dismiss").clicked();
                    });
                }
            });
        });
        close
    }
    pub fn show(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        self.expire(now);
        if self.items.is_empty() {
            return;
        }
        let mut dismiss = None;
        let width = (ctx.screen_rect().width() - 80.).clamp(160., 360.);
        egui::Area::new(egui::Id::new(AREA))
            .anchor(egui::Align2::RIGHT_BOTTOM, [-14., -40.])
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                for (i, t) in self.items.iter_mut().enumerate() {
                    let left = t.until.unwrap_or(now) - now;
                    let alpha = if t.error {
                        1.
                    } else {
                        (left / FADE).clamp(0., 1.) as f32
                    };
                    let r = ui
                        .scope(|ui| {
                            ui.multiply_opacity(alpha);
                            egui::Frame::popup(ui.style())
                                .inner_margin(egui::Margin::symmetric(12, 9))
                                .shadow(egui::Shadow {
                                    offset: [0, 3],
                                    blur: 12,
                                    spread: 0,
                                    color: Color32::from_black_alpha(45),
                                })
                                .show(ui, |ui| Self::row(ui, t, width))
                        })
                        .inner;
                    if r.inner {
                        dismiss = Some(i)
                    }
                    if r.response.contains_pointer() {
                        t.until = Some((now + 2.).max(t.until.unwrap_or(0.)))
                    }
                    if !t.error {
                        ctx.request_repaint_after(std::time::Duration::from_secs_f64(
                            (left - FADE).max(0.033),
                        ));
                    }
                }
            });
        if let Some(i) = dismiss {
            self.items.remove(i);
        }
    }
    /// A native remote desktop covers floating widgets, so show the latest message in the bar.
    pub fn inline(&mut self, ui: &mut egui::Ui) {
        self.expire(ui.input(|i| i.time));
        if let Some(t) = self.items.last() {
            let width = (ui.available_width() - 40.).max(80.);
            if Self::row(ui, t, width) {
                self.items.pop();
            }
        }
    }
}
#[test]
fn errors_outlive_notices() {
    let mut t = Toasts::default();
    t.push("broken".into(), true);
    for i in 0..6 {
        t.push(format!("note {i}"), false)
    }
    t.expire(10.);
    assert_eq!(t.items.len(), MAX);
    assert_eq!(t.items[0].text, "broken");
    t.expire(10. + SHOWN + 1.);
    assert_eq!(t.items.len(), 1);
    assert!(t.items[0].error);
}
