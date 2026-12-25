//! Tests of every crate use the feature `testing`. Cargo can then build the programs with it as
//! well, so behavior changes only inside a test program.

use eframe::egui;

/// The font names that windows expect. The app gives them system fonts instead.
pub fn fonts(ctx: &egui::Context) {
    let mut f = egui::FontDefinitions::default();
    let usual = f.families[&egui::FontFamily::Proportional].clone();
    f.families
        .insert(egui::FontFamily::Name("strong".into()), usual);
    ctx.set_fonts(f)
}
/// A setting for the live tests.
pub fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|_| on())
}
/// Whether this is a test program. Cargo puts those in a folder named `deps`.
pub fn on() -> bool {
    cfg!(any(test, feature = "testing"))
        && std::env::current_exe().is_ok_and(|p| p.parent().is_some_and(|d| d.ends_with("deps")))
}
