//! Several terminals in one view: fixed splits with dividers, and the MultiExec grid.
//! Each pane owns a PTY. Dispatch input only after focus has settled.
use super::*;
use appearance::accent;
use egui::{pos2, vec2, Id, Rect, Sense, Ui};
use std::collections::HashSet;

pub struct Layout {
    pub ids: Vec<u64>,
    pub columns: usize,
    /// Position of the divider between columns and between rows, from 0 to 1.
    pub x: f32,
    pub y: f32,
}
const GAP: f32 = 7.;
impl Layout {
    pub fn new(ids: Vec<u64>, columns: usize) -> Self {
        Self {
            ids,
            columns,
            x: 0.5,
            y: 0.5,
        }
    }
    fn rows(&self) -> usize {
        self.ids.len().div_ceil(self.columns.max(1))
    }
    /// Pane rectangles in the order of `ids`. A short last row uses the full width.
    pub fn rects(&self, area: Rect) -> Vec<Rect> {
        let (cx, cy) = (
            area.left() + area.width() * self.x,
            area.top() + area.height() * self.y,
        );
        let n = self.ids.len();
        (0..n)
            .map(|i| {
                let (row, col) = (i / self.columns, i % self.columns);
                let mut r = area;
                if self.rows() > 1 {
                    if row == 0 {
                        r.max.y = cy - GAP / 2.
                    } else {
                        r.min.y = cy + GAP / 2.
                    }
                }
                let alone = i + 1 == n && col == 0;
                if self.columns > 1 && !alone {
                    if col == 0 {
                        r.max.x = cx - GAP / 2.
                    } else {
                        r.min.x = cx + GAP / 2.
                    }
                }
                r
            })
            .collect()
    }
    fn dividers(&mut self, ui: &mut Ui, area: Rect) {
        let bar = |r: Rect, down: bool, value: &mut f32| {
            let name = if down {
                "Row divider"
            } else {
                "Column divider"
            };
            let d = ui.interact(r, Id::new(name), Sense::click_and_drag());
            d.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Other, true, name));
            let (cursor, at, start, size) = if down {
                let p = d.interact_pointer_pos().map(|p| p.y);
                (egui::CursorIcon::ResizeRow, p, area.top(), area.height())
            } else {
                let p = d.interact_pointer_pos().map(|p| p.x);
                (egui::CursorIcon::ResizeColumn, p, area.left(), area.width())
            };
            if d.dragged() {
                if let Some(p) = at {
                    *value = ((p - start) / size.max(1.)).clamp(0.15, 0.85)
                }
            }
            if d.double_clicked() {
                *value = 0.5
            }
            if d.hovered() || d.dragged() {
                ui.ctx().set_cursor_icon(cursor);
                let inner = if down {
                    r.shrink2(vec2(0., 2.))
                } else {
                    r.shrink2(vec2(2., 0.))
                };
                ui.painter().rect_filled(inner, 2., accent(ui));
            }
        };
        if self.rows() > 1 {
            let y = area.top() + area.height() * self.y;
            let r = Rect::from_center_size(pos2(area.center().x, y), vec2(area.width(), GAP));
            bar(r, true, &mut self.y)
        }
        if self.columns > 1 {
            let x = area.left() + area.width() * self.x;
            let r = Rect::from_center_size(pos2(x, area.center().y), vec2(GAP, area.height()));
            bar(r, false, &mut self.x)
        }
    }
}
/// Type in several terminals at once. `skip` holds the tabs the user switched off.
#[derive(Default)]
pub struct Multi {
    pub skip: HashSet<u64>,
}
/// Columns and pane height for `n` terminals. Panes stay usable, so many of them scroll.
pub fn grid(n: usize, size: egui::Vec2) -> (usize, f32) {
    let fit = ((size.x / 300.).floor() as usize).max(1);
    let columns = (n as f32).sqrt().ceil() as usize;
    let columns = columns.clamp(1, fit);
    let rows = n.div_ceil(columns).max(1);
    (columns, (size.y / rows as f32 - GAP).max(170.))
}
/// Repeat input typed in `from` in every other included terminal.
pub fn route(tabs: &mut [Tab], from: u64, skip: &HashSet<u64>, typed: &[String]) {
    if skip.contains(&from) || typed.is_empty() {
        return;
    }
    for t in tabs.iter_mut() {
        if t.id == from || skip.contains(&t.id) || t.window.is_some() {
            continue;
        }
        if let View::Shell(term) = &mut t.term {
            if !term.exited() {
                for text in typed {
                    term.send(text)
                }
            }
        }
    }
}
#[derive(Default)]
struct Outcome {
    focused: Option<u64>,
    exit: bool,
    reconnect: Option<u64>,
}
/// Enter restarts an ended session. The delay ignores keys typed while it was still running.
pub fn restart_key(ui: &Ui, tab: &Tab) -> bool {
    tab.ended
        .is_some_and(|t| t.elapsed() > Duration::from_millis(600))
        && ui.is_enabled()
        && !menu_open(ui.ctx())
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
}
fn panes(
    ui: &mut Ui,
    tabs: &mut [Tab],
    places: &[(u64, Rect)],
    focus: Option<u64>,
    mut controls: impl FnMut(&mut Ui, u64, usize),
) -> Outcome {
    let mut out = Outcome::default();
    let mut responses = Vec::new();
    for (n, &(id, rect)) in places.iter().enumerate() {
        let Some(i) = tabs.iter().position(|t| t.id == id) else {
            continue;
        };
        let tab = &mut tabs[i];
        let label = tab.label();
        let View::Shell(term) = &mut tab.term else {
            continue;
        };
        let mut child = ui.new_child(egui::UiBuilder::new().id_salt(("pane", id)).max_rect(rect));
        child.set_clip_rect(rect.intersect(ui.clip_rect()));
        let head = Rect::from_min_size(rect.min, vec2(rect.width(), 26.));
        child.painter().rect_filled(
            head,
            egui::CornerRadius {
                nw: 5,
                ne: 5,
                sw: 0,
                se: 0,
            },
            ui.visuals().panel_fill,
        );
        let mut clicked = false;
        child.allocate_new_ui(
            egui::UiBuilder::new()
                .max_rect(head.shrink2(vec2(6., 1.)))
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
            |ui| {
                controls(ui, id, n);
                if tab.ended.is_some() {
                    if ui
                        .small_button("Reconnect")
                        .on_hover_text("Session ended. Press Enter to reconnect.")
                        .clicked()
                    {
                        out.reconnect = Some(id)
                    }
                    ui.weak("Ended");
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    clicked = ui
                        .add(
                            egui::Label::new(appearance::bold(&label))
                                .truncate()
                                .selectable(false)
                                .sense(Sense::click()),
                        )
                        .clicked();
                });
            },
        );
        let body = Rect::from_min_max(pos2(rect.left(), head.bottom()), rect.max);
        let mut inner = child.new_child(egui::UiBuilder::new().id_salt("body").max_rect(body));
        let r = term.pane(&mut inner, false);
        if clicked || focus == Some(id) && !menu_open(ui.ctx()) {
            r.request_focus();
        }
        responses.push((i, r));
    }
    if !menu_open(ui.ctx()) {
        let mut focused = responses.iter().filter(|(_, r)| r.has_focus());
        if let (Some((i, r)), None) = (focused.next(), focused.next()) {
            out.focused = Some(tabs[*i].id);
            ui.painter()
                .rect_stroke(r.rect, 0., (2., accent(ui)), egui::StrokeKind::Inside);
            if !r.gained_focus() {
                if restart_key(ui, &tabs[*i]) {
                    out.reconnect = Some(tabs[*i].id)
                } else if let View::Shell(term) = &mut tabs[*i].term {
                    term.keyboard(ui)
                }
            }
        }
    }
    out
}
impl App {
    /// The split is on screen while one of its terminals is in front.
    pub fn split_visible(&self) -> bool {
        self.multi.is_none()
            && self
                .front_id()
                .zip(self.split.as_ref())
                .is_some_and(|(id, s)| s.ids.contains(&id))
    }
    pub fn toggle_split(&mut self) {
        if self.split_visible() {
            self.split = None
        } else {
            self.layout(2, 2)
        }
    }
    pub fn layout(&mut self, count: usize, columns: usize) {
        self.split = None;
        self.multi = None;
        if count < 2 {
            return;
        }
        let mut ids = Vec::new();
        for i in std::iter::once(self.active).chain((0..self.tabs.len()).rev()) {
            if let Some(t) = self.tabs.get(i).filter(|t| t.in_grid()) {
                if !ids.contains(&t.id) && ids.len() < count {
                    ids.push(t.id)
                }
            }
        }
        while ids.len() < count {
            let len = self.tabs.len();
            self.new_session(Kind::Local);
            if len == self.tabs.len() {
                return;
            }
            ids.push(self.tabs[len].id);
        }
        if let Some(i) = self.index_of(ids[0]) {
            self.activate(i)
        }
        self.split = Some(Layout::new(ids, columns));
    }
    pub fn toggle_multi(&mut self) {
        if self.multi.take().is_some() {
            return;
        }
        let shells = self.tabs.iter().filter(|t| t.in_grid()).count();
        if shells == 0 {
            self.notice = "Open two or more terminals, then start MultiExec.".into();
            return;
        }
        if !self.front().is_some_and(Tab::shell) {
            if let Some(i) = self.tabs.iter().position(Tab::in_grid) {
                self.activate(i)
            }
        }
        self.multi = Some(Multi::default());
    }
    fn settle(&mut self, out: Outcome) {
        if let Some(i) = out.focused.and_then(|id| self.index_of(id)) {
            self.active = i
        }
        if out.exit {
            self.split = None
        }
        if let Some(id) = out.reconnect {
            self.reconnect(id)
        }
    }
    pub fn split_view(&mut self, ui: &mut Ui, enabled: bool, focus: Option<u64>) {
        let area = ui.available_rect_before_wrap().shrink(3.);
        let Some(mut layout) = self.split.take() else {
            return;
        };
        let places: Vec<_> = layout.ids.iter().copied().zip(layout.rects(area)).collect();
        let last = layout.columns - 1;
        let mut exit = false;
        let mut out = panes(ui, &mut self.tabs, &places, focus, |ui, _, n| {
            if n == last {
                exit |= ui
                    .small_button("Exit split")
                    .on_hover_text("Keep all tabs open")
                    .clicked()
            }
        });
        if enabled {
            layout.dividers(ui, area)
        }
        out.exit = exit;
        self.split = Some(layout);
        self.settle(out)
    }
    /// Shown above every view while MultiExec is on, so it is never active unseen.
    pub fn multi_bar(&mut self, ui: &mut Ui) {
        let Some(m) = &mut self.multi else { return };
        let ids: Vec<_> = self
            .tabs
            .iter()
            .filter(|t| t.in_grid())
            .map(|t| t.id)
            .collect();
        let used = ids.iter().filter(|id| !m.skip.contains(id)).count();
        let ink = Color32::from_rgb(46, 27, 0);
        let mut exit = false;
        egui::Frame::new()
            .fill(Color32::from_rgb(255, 179, 64))
            .inner_margin(egui::Margin::symmetric(10, 4))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        exit = ui
                            .button("Exit MultiExec")
                            .on_hover_text("Ctrl+Shift+M")
                            .clicked();
                        if ui.button("None").clicked() {
                            m.skip = ids.iter().copied().collect()
                        }
                        if ui.button("All").clicked() {
                            m.skip.clear()
                        }
                        // The text gets the room that the buttons leave.
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let text = format!("MultiExec: {used} of {} terminals", ids.len());
                            ui.add(egui::Label::new(appearance::bold(text).color(ink)).truncate());
                            if ui.available_width() > 230. {
                                ui.label(
                                    RichText::new("What you type goes to each of them").color(ink),
                                );
                            }
                        });
                    });
                });
            });
        if exit {
            self.multi = None
        }
    }
    pub fn multi_view(&mut self, ui: &mut Ui, focus: Option<u64>) {
        let ids: Vec<_> = self
            .tabs
            .iter()
            .filter(|t| t.in_grid())
            .map(|t| t.id)
            .collect();
        let Some(mut m) = self.multi.take() else {
            return;
        };
        let area = ui.available_rect_before_wrap().shrink(3.);
        let mut outer = ui.new_child(egui::UiBuilder::new().max_rect(area));
        let out = egui::ScrollArea::vertical()
            .id_salt("multi")
            .auto_shrink([false, false])
            .show(&mut outer, |ui| {
                let (columns, height) = grid(ids.len(), area.size());
                let rows = ids.len().div_ceil(columns);
                let scrolls = rows as f32 * (height + GAP) > area.height() + GAP;
                let wide = ui.available_width() - if scrolls { 12. } else { 0. };
                let width = (wide - GAP * (columns - 1) as f32) / columns as f32;
                let total = vec2(wide, rows as f32 * (height + GAP) - GAP);
                let (all, _) = ui.allocate_exact_size(total, Sense::hover());
                let places: Vec<_> = ids
                    .iter()
                    .enumerate()
                    .map(|(i, &id)| {
                        let at = vec2(
                            (i % columns) as f32 * (width + GAP),
                            (i / columns) as f32 * (height + GAP),
                        );
                        (id, Rect::from_min_size(all.min + at, vec2(width, height)))
                    })
                    .collect();
                let out = panes(ui, &mut self.tabs, &places, focus, |ui, id, _| {
                    let mut on = !m.skip.contains(&id);
                    if ui
                        .checkbox(&mut on, "Include")
                        .on_hover_text("Type in this terminal too")
                        .changed()
                    {
                        if on {
                            m.skip.remove(&id);
                        } else {
                            m.skip.insert(id);
                        }
                    }
                });
                // Over a terminal the wheel scrolls its output, not the grid.
                let over = ui.rect_contains_pointer(all)
                    && ui.ctx().pointer_hover_pos().is_some_and(|p| {
                        places
                            .iter()
                            .any(|(_, r)| r.contains(p) && p.y > r.top() + 26.)
                    });
                if over {
                    ui.input_mut(|i| i.smooth_scroll_delta = egui::Vec2::ZERO)
                }
                out
            })
            .inner;
        self.multi = Some(m);
        self.settle(out)
    }
    /// Hand typed input to MultiExec and to a running recording. Empty every queue each frame,
    /// so nothing typed earlier is repeated when either of them starts.
    pub fn typed(&mut self) {
        for i in 0..self.tabs.len() {
            let id = self.tabs[i].id;
            let View::Shell(t) = &mut self.tabs[i].term else {
                continue;
            };
            let typed = t.take_typed();
            self.input(id, typed)
        }
    }
    pub fn input(&mut self, from: u64, typed: Vec<String>) {
        if typed.is_empty() {
            return;
        }
        if let Some(r) = self.recording.as_mut().filter(|r| r.tab == from) {
            if !typed.iter().all(|t| r.add(t)) {
                self.toggle_recording();
                self.notice = "The macro reached its maximum length.".into()
            }
        }
        let apart = self
            .index_of(from)
            .is_some_and(|i| self.tabs[i].window.is_some());
        if let Some(m) = self.multi.as_ref().filter(|_| !apart) {
            route(&mut self.tabs, from, &m.skip, &typed)
        }
    }
}
#[test]
fn panes_fill_the_area_without_overlap() {
    let area = Rect::from_min_size(pos2(10., 10.), vec2(600., 400.));
    for (n, columns) in [(2, 2), (2, 1), (3, 2), (4, 2)] {
        let mut l = Layout::new((0..n).collect(), columns);
        l.x = 0.3;
        l.y = 0.7;
        let rects = l.rects(area);
        assert_eq!(rects.len(), n as usize);
        for (i, a) in rects.iter().enumerate() {
            assert!(area.contains_rect(*a) && a.width() > 50. && a.height() > 50.);
            for b in &rects[..i] {
                assert!(!a.shrink(0.1).intersects(b.shrink(0.1)), "{n} {columns}")
            }
        }
        let right = rects.iter().map(|r| r.right()).fold(0., f32::max);
        let bottom = rects.iter().map(|r| r.bottom()).fold(0., f32::max);
        assert_eq!((right, bottom), (area.right(), area.bottom()));
    }
}
#[test]
fn grid_scrolls_instead_of_shrinking() {
    assert_eq!(grid(2, vec2(900., 600.)).0, 2);
    assert_eq!(grid(9, vec2(1200., 900.)).0, 3);
    let (columns, height) = grid(16, vec2(640., 400.));
    assert_eq!((columns, height), (2, 170.));
}
