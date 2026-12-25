use super::*;
use store::file;
#[cfg_attr(test, allow(dead_code))]
mod fallback;
#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Display {
    pub policy: vault::Policy,
    pub remember: bool,
    pub toolbar: Vec<usize>,
    pub dark: bool,
    pub hide_toolbar: bool,
    pub compact: bool,
    pub font: u8,
    /// Connect with one click in the session tree instead of two.
    pub single_click: bool,
    /// Open the file browser beside every SSH terminal. This logs in a second time.
    pub sftp_sidebar: bool,
    /// Use the X server that DISPLAY names instead of the built-in one.
    pub x11_external: bool,
    /// Text selected in an X window goes to the clipboard at once.
    pub x11_primary: bool,
    pub terminal: crate::prefs::Prefs,
}
/// Window size, favorites and recent sessions of this device. Sessions are stored as hashes,
/// and nothing here reaches the shared catalog.
#[derive(Default, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Local {
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
    pub sidebar: f32,
    pub files: f32,
    pub favorites: Vec<String>,
    pub recent: Vec<String>,
    pub hints_seen: bool,
    /// Shared sessions that may give the server access to this computer, as fingerprints.
    pub approved: Vec<String>,
    /// Places of tabs in their own window.
    pub windows: Vec<windows::Spot>,
    /// The list of this user, to go back to from a shared one.
    pub own_list: String,
}
impl Local {
    pub fn read() -> Self {
        std::fs::read(file("state.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }
    pub fn save(&self) -> anyhow::Result<()> {
        store::atomic(&file("state.json"), &serde_json::to_vec_pretty(self)?)
    }
    pub fn size(&self) -> [f32; 2] {
        let or = |n: f32, low: f32, usual: f32| {
            if n.is_finite() && (low..=8000.).contains(&n) {
                n
            } else {
                usual
            }
        };
        [or(self.width, 740., 1150.), or(self.height, 480., 745.)]
    }
}
fn fonts(ctx: &egui::Context) {
    use egui::{FontDefinitions, FontFamily};
    let mut f = FontDefinitions::default();
    #[cfg_attr(any(test, not(windows)), allow(unused_mut))]
    let mut strong = f.families[&FontFamily::Proportional].clone();
    // The system font matches other Windows programs and stays sharp at every scale.
    #[cfg(all(windows, not(test)))]
    {
        let dir =
            PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
                .join("Fonts");
        for (name, path) in [("ui", "segoeui.ttf"), ("ui-strong", "seguisb.ttf")] {
            if let Ok(bytes) = std::fs::read(dir.join(path)) {
                f.font_data
                    // egui copies bytes that it owns whenever it loads fonts again.
                    .insert(
                        name.into(),
                        egui::FontData::from_static(Vec::leak(bytes)).into(),
                    );
                if name == "ui" {
                    f.families
                        .get_mut(&FontFamily::Proportional)
                        .unwrap()
                        .insert(0, name.into());
                }
                strong.insert(0, name.into());
            }
        }
    }
    f.families.insert(FontFamily::Name("strong".into()), strong);
    ctx.set_fonts(f);
    #[cfg(not(test))]
    fallback::install(ctx);
}
pub use signalmast_core::ui::{accent, bold, primary};
/// Disable a panel behind a dialog. It fades to the background instead of to gray.
pub fn dim(ui: &mut egui::Ui) {
    let v = ui.visuals_mut();
    let usual = v.widgets.noninteractive.weak_bg_fill;
    v.widgets.noninteractive.weak_bg_fill = v.panel_fill;
    ui.disable();
    ui.visuals_mut().widgets.noninteractive.weak_bg_fill = usual;
}
/// Accessible name for a widget that shows only an icon.
pub fn named(r: egui::Response, name: &str) -> egui::Response {
    r.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, r.enabled(), name.to_owned())
    });
    r
}
impl Display {
    pub fn read() -> Self {
        std::fs::read(file("appearance.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }
    pub fn save(&self) -> anyhow::Result<()> {
        store::atomic(&file("appearance.json"), &serde_json::to_vec_pretty(self)?)
    }
    pub fn apply(&self, ctx: &egui::Context) {
        let ready = egui::Id::new("fonts ready");
        if !ctx.data(|d| d.get_temp::<bool>(ready).unwrap_or(false)) {
            ctx.data_mut(|d| d.insert_temp(ready, true));
            fonts(ctx);
        }
        ctx.set_theme(if self.dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        let rgb = Color32::from_rgb;
        let line = |c| egui::Stroke::new(1.0_f32, c);
        let mut v = if self.dark {
            let mut v = egui::Visuals::dark();
            v.panel_fill = workspace::SURFACE;
            v.window_fill = rgb(29, 40, 59);
            v.window_stroke = line(rgb(58, 74, 97));
            v.extreme_bg_color = workspace::BASE;
            v.faint_bg_color = rgb(31, 43, 62);
            v.hyperlink_color = workspace::TEAL;
            v.error_fg_color = rgb(255, 138, 138);
            v.warn_fg_color = rgb(250, 196, 102);
            v.selection.bg_fill = rgb(26, 88, 99);
            v.selection.stroke = line(rgb(232, 248, 248));
            let w = &mut v.widgets;
            w.noninteractive.fg_stroke.color = rgb(222, 230, 241);
            // Weak text is halfway to this color. The default is too faint to read.
            w.noninteractive.weak_bg_fill = rgb(72, 82, 98);
            w.noninteractive.bg_stroke = line(rgb(49, 63, 83));
            w.inactive.fg_stroke.color = rgb(214, 225, 240);
            w.inactive.weak_bg_fill = rgb(42, 56, 78);
            w.inactive.bg_fill = rgb(50, 66, 91);
            w.inactive.bg_stroke = line(rgb(66, 84, 111));
            w.hovered.weak_bg_fill = rgb(51, 70, 97);
            w.hovered.bg_stroke = line(rgb(92, 116, 148));
            w.active.weak_bg_fill = rgb(37, 85, 98);
            w.open.weak_bg_fill = rgb(37, 50, 71);
            w.open.bg_stroke = line(rgb(66, 84, 111));
            v
        } else {
            let mut v = egui::Visuals::light();
            let ink = rgb(30, 41, 56);
            v.panel_fill = rgb(245, 247, 250);
            v.window_fill = Color32::WHITE;
            v.window_stroke = line(rgb(205, 213, 223));
            v.extreme_bg_color = Color32::WHITE;
            v.faint_bg_color = rgb(240, 244, 248);
            v.hyperlink_color = rgb(0, 109, 119);
            v.error_fg_color = rgb(180, 32, 40);
            v.warn_fg_color = rgb(146, 84, 0);
            v.selection.bg_fill = rgb(199, 231, 233);
            v.selection.stroke = line(rgb(8, 62, 70));
            let w = &mut v.widgets;
            w.noninteractive.fg_stroke.color = ink;
            w.noninteractive.weak_bg_fill = rgb(190, 198, 208);
            w.noninteractive.bg_stroke = line(rgb(219, 225, 233));
            w.inactive.fg_stroke.color = ink;
            w.inactive.weak_bg_fill = rgb(236, 240, 245);
            w.inactive.bg_fill = rgb(226, 232, 239);
            w.inactive.bg_stroke = line(rgb(188, 198, 210));
            w.hovered.fg_stroke.color = ink;
            w.hovered.weak_bg_fill = rgb(222, 230, 238);
            w.hovered.bg_stroke = line(rgb(138, 153, 171));
            w.active.weak_bg_fill = rgb(199, 231, 233);
            w.open.weak_bg_fill = rgb(240, 243, 247);
            w.open.bg_stroke = line(rgb(188, 198, 210));
            w.active.fg_stroke.color = ink;
            v
        };
        let round = egui::CornerRadius::same(5);
        for w in [
            &mut v.widgets.noninteractive,
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
        ] {
            w.corner_radius = round;
            w.expansion = 0.;
        }
        v.window_corner_radius = egui::CornerRadius::same(9);
        v.menu_corner_radius = egui::CornerRadius::same(7);
        ctx.set_visuals(v);
        ctx.style_mut(|s| {
            use egui::{FontFamily, FontId, TextStyle};
            s.text_styles = [
                (TextStyle::Small, 11.),
                (TextStyle::Body, 13.),
                (TextStyle::Button, 13.),
                (TextStyle::Heading, 18.),
            ]
            .map(|(k, n)| (k, FontId::new(n, FontFamily::Proportional)))
            .into();
            s.text_styles
                .insert(TextStyle::Monospace, FontId::monospace(12.5));
            s.spacing.button_padding = egui::vec2(8., 4.);
            s.spacing.item_spacing = egui::vec2(6., 5.);
            s.spacing.indent = 14.;
            s.spacing.interact_size.y = 24.;
            s.spacing.window_margin = egui::Margin::same(12);
        });
    }
}
#[test]
fn old_settings_stay_readable() {
    let d: Display = serde_json::from_str(r#"{"remember":true,"dark":true,"font":12}"#).unwrap();
    assert!(d.remember && d.dark && !d.single_click && !d.sftp_sidebar);
    assert_eq!(d.terminal.scrollback, 10_000);
    let l: Local = serde_json::from_str(r#"{"width":1e30,"height":600}"#).unwrap();
    assert_eq!(l.size(), [1150., 600.]);
}
