//! Small pieces that windows in every crate share.
use eframe::egui::{self, Color32, RichText};

/// The darkest color of the dark theme.
pub const BASE: Color32 = Color32::from_rgb(15, 23, 35);
/// The height a dialog can use for its content. The rest is its title bar and margins.
pub fn room(ctx: &egui::Context) -> f32 {
    ctx.screen_rect().height() - 90.
}
/// The width a dialog can use. It remembers its width, also after the window became smaller.
pub fn breadth(ctx: &egui::Context) -> f32 {
    ctx.screen_rect().width() - 40.
}
/// Semibold text for titles.
pub fn bold(text: impl Into<String>) -> RichText {
    RichText::new(text)
        .strong()
        .family(egui::FontFamily::Name("strong".into()))
}
pub fn accent(ui: &egui::Ui) -> Color32 {
    ui.visuals().hyperlink_color
}
/// The one filled button of a view.
pub fn primary(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let ink = if ui.visuals().dark_mode {
        BASE
    } else {
        Color32::WHITE
    };
    ui.add(
        egui::Button::new(bold(text).color(ink))
            .fill(accent(ui))
            .stroke(egui::Stroke::NONE),
    )
}
