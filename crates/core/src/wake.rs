//! Repaint requests from other threads when tabs have windows of their own.
use eframe::egui::{Context, ViewportId};
use std::sync::Mutex;

static OPEN: Mutex<Vec<ViewportId>> = Mutex::new(Vec::new());
/// The windows besides the main one.
pub fn set(open: Vec<ViewportId>) {
    *OPEN.lock().unwrap_or_else(|e| e.into_inner()) = open
}
/// Repaint the main window from another thread. A plain `request_repaint` there reaches the window
/// that happens to be drawn at that moment.
pub fn main(ctx: &Context) {
    ctx.request_repaint_of(ViewportId::ROOT)
}
/// Repaint every window from another thread. A plain `request_repaint` there reaches only the
/// main window, or the one that happens to be drawn at that moment.
pub fn all(ctx: &Context) {
    ctx.request_repaint_of(ViewportId::ROOT);
    let open = OPEN.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for id in open {
        ctx.request_repaint_of(id)
    }
}
