//! Toolbar and icon buttons.
use crate::{
    appearance::{accent, named},
    commands::Cmd,
    icons,
    protocol::Kind,
};
use eframe::egui::{emath::TSTransform, *};
pub use icons::{glyph, Icon};

/// The icon of a row in a list.
pub fn small_glyph(ui: &Ui, c: Pos2, icon: Icon, ink: Color32) {
    scaled(ui.painter(), c, 0.75, |p| glyph(p, c, icon, ink))
}
/// Draw around `c` at another scale. The shapes themselves have one fixed size.
fn scaled(p: &Painter, c: Pos2, scale: f32, draw: impl FnOnce(&Painter)) {
    let layer = p.layer_id();
    let start = p
        .ctx()
        .graphics(|g| g.get(layer).map_or(layers::ShapeIdx(0), |l| l.next_idx()));
    draw(p);
    let shift = TSTransform::from_translation(c.to_vec2())
        * TSTransform::from_scaling(scale)
        * TSTransform::from_translation(-c.to_vec2());
    p.ctx().graphics_mut(|g| {
        let list = g.entry(layer);
        let end = list.next_idx();
        list.transform_range(start, end, shift)
    });
}
/// The colored protocol icon at another size.
pub fn kind_icon(ui: &Ui, center: Pos2, kind: Kind, scale: f32, faded: bool) {
    let mut p = ui.painter().clone();
    if faded {
        p.multiply_opacity(0.45)
    }
    let dark = ui.visuals().dark_mode;
    scaled(&p, center, scale, |p| icons::kind(p, center, kind, dark));
}
pub fn folder(p: &Painter, c: Pos2, ink: Color32) {
    scaled(p, c, 0.68, |p| glyph(p, c, Icon::Folder, ink))
}
pub fn cross(p: &Painter, c: Pos2, ink: Color32) {
    for d in [vec2(3.5, 3.5), vec2(3.5, -3.5)] {
        p.line_segment([c - d, c + d], Stroke::new(1.4_f32, ink));
    }
}
/// Hover fill and icon of a small square button.
pub fn paint(ui: &Ui, r: &Response, icon: Icon, on: bool) {
    if r.hovered() && ui.is_enabled() {
        ui.painter()
            .rect_filled(r.rect, 5., ui.visuals().widgets.hovered.weak_bg_fill);
    }
    let ink = if on {
        accent(ui)
    } else {
        ui.visuals().text_color().gamma_multiply(0.8)
    };
    let c = r.rect.center();
    scaled(ui.painter(), c, 0.8, |p| glyph(p, c, icon, ink));
}
pub fn small(ui: &mut Ui, icon: Icon, name: &str, on: bool) -> bool {
    let (_, r) = ui.allocate_exact_size(vec2(28., 26.), Sense::click());
    paint(ui, &r, icon, on);
    named(r.on_hover_text(name), name).clicked()
}
/// Toolbar buttons. The position is the id in saved settings, so only append.
pub const BUTTONS: [(&str, Icon, Cmd); 19] = [
    ("Session", Icon::Session, Cmd::New(Kind::Ssh)),
    ("Terminal", Icon::Kind(Kind::Local), Cmd::New(Kind::Local)),
    ("RDP", Icon::Kind(Kind::Rdp), Cmd::New(Kind::Rdp)),
    ("SFTP", Icon::Kind(Kind::Sftp), Cmd::New(Kind::Sftp)),
    ("Tunnels", Icon::Tunnel, Cmd::Tunnels),
    ("SSH", Icon::Kind(Kind::Ssh), Cmd::New(Kind::Ssh)),
    ("Telnet", Icon::Kind(Kind::Telnet), Cmd::New(Kind::Telnet)),
    ("Import", Icon::Import, Cmd::Import),
    ("Vault", Icon::Vault, Cmd::Vault),
    ("Settings", Icon::Settings, Cmd::Settings(0)),
    ("Split", Icon::Split, Cmd::Split),
    ("Sessions", Icon::List, Cmd::Sessions),
    ("Help", Icon::Help, Cmd::Settings(3)),
    ("Tools", Icon::Tools, Cmd::Toolbox),
    ("View", Icon::Side, Cmd::Sidebar),
    ("MultiExec", Icon::Grid, Cmd::MultiExec),
    ("VNC", Icon::Kind(Kind::Vnc), Cmd::New(Kind::Vnc)),
    ("Commands", Icon::Command, Cmd::Palette),
    ("Record", Icon::Macro, Cmd::Record),
];
pub const DEFAULT: [usize; 14] = [0, 1, 3, 2, 16, 10, 15, 4, 13, 7, 8, 17, 9, 12];
pub fn tool(ui: &mut Ui, i: usize, compact: bool, on: bool) -> bool {
    let (label, icon, _) = BUTTONS[i];
    let size = if compact {
        vec2(36., 32.)
    } else {
        vec2(60., 46.)
    };
    let (r, response) = ui.allocate_exact_size(size, Sense::click());
    let v = ui.visuals();
    if on {
        ui.painter().rect_filled(r, 6., v.selection.bg_fill);
    } else if response.hovered() {
        ui.painter()
            .rect_filled(r, 6., v.widgets.hovered.weak_bg_fill);
    }
    let ink = if on || i == 0 {
        accent(ui)
    } else {
        v.text_color()
    };
    let c = if compact {
        r.center()
    } else {
        r.center_top() + vec2(0., 16.)
    };
    match icon {
        Icon::Kind(k) => kind_icon(ui, c, k, 0.85, false),
        icon => glyph(ui.painter(), c, icon, ink),
    }
    if !compact {
        ui.painter().text(
            r.center_bottom() - vec2(0., 3.),
            Align2::CENTER_BOTTOM,
            label,
            FontId::proportional(11.),
            ui.visuals().text_color(),
        );
    }
    let tip = BUTTONS[i].2.label();
    let keys = BUTTONS[i].2.keys();
    let response = response.on_hover_text(if keys.is_empty() {
        tip
    } else {
        format!("{tip}   {keys}")
    });
    named(response, label).clicked()
}
pub fn order(v: &[usize]) -> Vec<usize> {
    let mut ids = Vec::new();
    for &i in v {
        if i < BUTTONS.len() && !ids.contains(&i) {
            ids.push(i)
        }
    }
    if ids.is_empty() {
        DEFAULT.to_vec()
    } else {
        ids
    }
}
pub fn customize(ui: &mut Ui, v: &mut Vec<usize>) {
    // Keep the empty default until the user changes something, so new buttons can appear later.
    let mut ids = order(v);
    let before = ids.clone();
    ui.horizontal(|ui| {
        ui.label(crate::appearance::bold("Toolbar buttons"));
        if ui.button("Restore defaults").clicked() {
            v.clear();
            ids = DEFAULT.to_vec();
        }
    });
    if ids != before {
        return;
    }
    ui.columns(2, |cols| {
        cols[0].weak("Available");
        cols[1].weak("Visible, left to right");
        for (i, (label, ..)) in BUTTONS.iter().enumerate() {
            if !ids.contains(&i) && cols[0].button(format!("+  {label}")).clicked() {
                ids.push(i)
            }
        }
        ScrollArea::vertical()
            .max_height(260.)
            .show(&mut cols[1], |ui| {
                for (j, id) in ids.clone().into_iter().enumerate() {
                    let mut changed = false;
                    ui.horizontal(|ui| {
                        ui.add_sized([85., 20.], Label::new(BUTTONS[id].0));
                        if ui.add_enabled(j > 0, Button::new("Up")).clicked() {
                            ids.swap(j, j - 1);
                            changed = true
                        }
                        if ui
                            .add_enabled(j + 1 < ids.len(), Button::new("Down"))
                            .clicked()
                        {
                            ids.swap(j, j + 1);
                            changed = true
                        }
                        if ui
                            .add_enabled(ids.len() > 1, Button::new("Remove"))
                            .clicked()
                        {
                            ids.remove(j);
                            changed = true
                        }
                    });
                    if changed {
                        break;
                    }
                }
            });
    });
    if ids != before {
        *v = ids
    }
}
#[test]
fn toolbar_filters_invalid_ids() {
    assert_eq!(order(&[3, 3, 90, 2]), [3, 2]);
    assert_eq!(order(&[]), DEFAULT);
}
