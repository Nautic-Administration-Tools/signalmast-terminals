//! Sorted, filtered and virtualized file list.
use super::{names, Action, Browser, Entry, Nav};
use eframe::egui::{
    self, vec2, Align2, Color32, EventFilter, FontId, Id, Key, Modifiers, Rect, Sense, Ui,
    WidgetInfo, WidgetType,
};
use std::{
    cell::OnceCell,
    collections::HashSet,
    ops::{Deref, DerefMut},
    rc::Rc,
};

pub const ROW: f32 = 22.;
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Column {
    Name,
    Size,
    Modified,
    Permissions,
}
pub struct Row {
    pub entry: Entry,
    pub shown: String,
    /// Lowercase name for sorting and filtering.
    key: String,
}
impl Row {
    pub fn new(entry: Entry) -> Self {
        let shown = names::shown(&entry.name);
        Self {
            key: shown.to_lowercase(),
            shown,
            entry,
        }
    }
}
/// Selected rows. A change forgets the summary.
#[derive(Default)]
pub struct Selection {
    rows: HashSet<usize>,
    summary: OnceCell<(Rc<[usize]>, u64)>,
}
impl Deref for Selection {
    type Target = HashSet<usize>;
    fn deref(&self) -> &HashSet<usize> {
        &self.rows
    }
}
impl DerefMut for Selection {
    fn deref_mut(&mut self) -> &mut HashSet<usize> {
        self.summary.take();
        &mut self.rows
    }
}
/// Columns that fit, with their right edge measured from the right side.
fn columns(width: f32) -> Vec<(Column, f32, f32)> {
    let mut list = Vec::new();
    let mut right = 10.;
    for (column, size, needs) in [
        (Column::Permissions, 88., 560.),
        (Column::Modified, 122., 420.),
        (Column::Size, 74., 220.),
    ] {
        if width >= needs {
            list.push((column, right, size));
            right += size;
        }
    }
    list
}

impl Browser {
    /// Apply the filter and the sort order.
    pub(super) fn arrange(&mut self) {
        self.selected.summary.take();
        let query = self.filter.trim().to_lowercase();
        let rows = &self.rows;
        self.view = (0..rows.len())
            .filter(|&i| {
                (self.hidden || !rows[i].entry.name.starts_with('.'))
                    && (query.is_empty() || rows[i].key.contains(&query))
            })
            .collect();
        let (column, up) = self.sort;
        self.view.sort_by(|&a, &b| {
            let (a, b) = (&rows[a], &rows[b]);
            let by = match column {
                Column::Name => a.key.cmp(&b.key),
                Column::Size => a.entry.size.cmp(&b.entry.size),
                Column::Modified => a.entry.modified.cmp(&b.entry.modified),
                Column::Permissions => a.entry.mode.cmp(&b.entry.mode),
            };
            b.entry
                .folder
                .cmp(&a.entry.folder)
                .then(if up { by } else { by.reverse() })
                .then_with(|| a.key.cmp(&b.key))
                .then_with(|| a.entry.name.cmp(&b.entry.name))
        });
    }
    /// Selected rows on screen, in order. Rows that the filter hides do not count.
    pub(in crate::sftp) fn chosen(&self) -> Rc<[usize]> {
        self.chosen_size().0.clone()
    }
    /// The same rows and the size of their files. Every frame asks for this.
    pub(super) fn chosen_size(&self) -> &(Rc<[usize]>, u64) {
        self.selected.summary.get_or_init(|| {
            let chosen: Rc<[usize]> = if self.selected.is_empty() {
                Rc::default()
            } else {
                let view = self.view.iter().copied();
                view.filter(|i| self.selected.contains(i)).collect()
            };
            let files = chosen.iter().map(|&i| &self.rows[i].entry);
            let sizes = files.filter(|e| !e.folder).filter_map(|e| e.size);
            let size = sizes.fold(0, u64::saturating_add);
            (chosen, size)
        })
    }
    pub(super) fn select(&mut self, at: usize, modifiers: Modifiers) {
        let Some(&row) = self.view.get(at) else {
            return;
        };
        let anchor = self
            .anchor
            .and_then(|a| self.view.iter().position(|&i| i == a));
        if let (true, Some(from)) = (modifiers.shift, anchor) {
            if !modifiers.command {
                self.selected.clear()
            }
            self.selected
                .extend(&self.view[from.min(at)..=from.max(at)]);
        } else {
            if !modifiers.command {
                self.selected.clear();
                self.selected.insert(row);
            } else if !self.selected.remove(&row) {
                self.selected.insert(row);
            }
            self.anchor = Some(row);
        }
        self.cursor = Some(row);
    }

    fn header(&mut self, ui: &mut Ui) {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.), Sense::hover());
        let mut cells = vec![];
        let mut name = r;
        name.min.x += 4.;
        for (column, right, size) in columns(r.width()) {
            let cell = Rect::from_min_max(
                egui::pos2(r.right() - right - size, r.top()),
                egui::pos2(r.right() - right, r.bottom()),
            );
            name.max.x = name.max.x.min(cell.left());
            cells.push((column, cell));
        }
        cells.push((Column::Name, name));
        cells.reverse();
        for (column, cell) in cells {
            let label = format!("{column:?}");
            let response = ui
                .interact(cell, ui.id().with(("header", &label)), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(format!("Sort by {}", label.to_lowercase()));
            let text = if self.sort.0 != column {
                label.clone()
            } else if self.sort.1 {
                format!("{label} ⏶")
            } else {
                format!("{label} ⏷")
            };
            let (at, align) = if column == Column::Name {
                (cell.left_center(), Align2::LEFT_CENTER)
            } else {
                (cell.right_center(), Align2::RIGHT_CENTER)
            };
            let color = if response.hovered() {
                ui.visuals().strong_text_color()
            } else {
                super::view::accent(ui)
            };
            ui.painter()
                .text(at, align, text, FontId::proportional(11.), color);
            let name = format!("Sort by {}", label.to_lowercase());
            response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &name));
            if response.clicked() {
                // Newest and largest first is the usual question.
                self.sort = if self.sort.0 == column {
                    (column, !self.sort.1)
                } else {
                    (column, matches!(column, Column::Name | Column::Permissions))
                };
                self.arrange();
            }
        }
        ui.painter().hline(
            r.x_range(),
            r.bottom(),
            ui.visuals().widgets.noninteractive.bg_stroke,
        );
    }

    pub(super) fn files(&mut self, ui: &mut Ui, height: f32) -> Option<Action> {
        ui.spacing_mut().item_spacing.y = 0.;
        self.header(ui);
        let height = (height - 20.).max(ROW * 2.);
        let area = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), height));
        let table = ui.id().with("files");
        // This sits below the rows, takes clicks on empty space and owns the keyboard.
        let background = ui.interact(area, table, Sense::click());
        background.widget_info(|| WidgetInfo::labeled(WidgetType::Other, true, "Files"));
        if std::mem::take(&mut self.refocus) {
            background.request_focus()
        }
        let mut action = None;
        if background.has_focus() {
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    table,
                    EventFilter {
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        ..Default::default()
                    },
                )
            });
            action = self.keys(ui, (height / ROW) as usize);
        }
        // Enter also counts as a click on the focused widget, so ask for the mouse button.
        if background.clicked_by(egui::PointerButton::Primary) {
            self.selected.clear();
            background.request_focus();
        }
        if background.secondary_clicked() {
            self.selected.clear();
            background.request_focus();
        }
        background.context_menu(|ui| {
            if let Some(a) = self.menu(ui) {
                action = Some(a)
            }
        });
        if self.view.is_empty() && self.listing.is_none() {
            let text = if self.rows.is_empty() {
                "This folder is empty"
            } else if self.filter.trim().is_empty() {
                "Only hidden files here"
            } else {
                "No name matches the filter"
            };
            ui.painter().text(
                area.center_top() + vec2(0., 28.),
                Align2::CENTER_CENTER,
                text,
                FontId::proportional(13.),
                ui.visuals().weak_text_color(),
            );
        }
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt("remote")
            .auto_shrink([false, false])
            .max_height(height)
            .min_scrolled_height(height);
        if let Some(at) = self.scroll.take() {
            let top = at as f32 * ROW;
            let offset = if at == 0 {
                0.
            } else {
                self.offset.clamp((top + ROW - height).max(0.), top)
            };
            scroll = scroll.vertical_scroll_offset(offset);
        }
        let focused = background.has_focus();
        let output = scroll.show_rows(ui, ROW, self.view.len(), |ui, range| {
            for at in range {
                let row = self.view[at];
                let response = self.row(ui, row, focused);
                if response.clicked() {
                    let modifiers = ui.input(|i| i.modifiers);
                    self.select(at, modifiers);
                    background.request_focus();
                }
                if response.double_clicked() {
                    action = Some(Action::Open)
                }
                if response.secondary_clicked() {
                    if !self.selected.contains(&row) {
                        self.select(at, Modifiers::NONE)
                    }
                    background.request_focus();
                }
                response.context_menu(|ui| {
                    if let Some(a) = self.menu(ui) {
                        action = Some(a)
                    }
                });
            }
        });
        self.offset = output.state.offset.y;
        action
    }
    fn keys(&mut self, ui: &Ui, page: usize) -> Option<Action> {
        let mut moved = None;
        let at = self
            .cursor
            .and_then(|c| self.view.iter().position(|&i| i == c));
        let last = self.view.len().saturating_sub(1);
        let press = |key| {
            ui.input_mut(|i| {
                // Shift extends the selection, so accept it with every movement.
                i.consume_key(Modifiers::NONE, key) || i.consume_key(Modifiers::SHIFT, key)
            })
        };
        for (key, to) in [
            (Key::ArrowDown, at.map_or(0, |a| (a + 1).min(last))),
            (Key::ArrowUp, at.map_or(0, |a| a.saturating_sub(1))),
            (Key::PageDown, at.map_or(0, |a| (a + page).min(last))),
            (Key::PageUp, at.map_or(0, |a| a.saturating_sub(page))),
            (Key::Home, 0),
            (Key::End, last),
        ] {
            if press(key) {
                moved = Some(to)
            }
        }
        let mut action = None;
        for (key, a) in [
            (Key::Enter, Action::Open),
            (Key::F2, Action::Rename),
            (Key::Delete, Action::Delete),
            (Key::F5, Action::Refresh),
        ] {
            if press(key) {
                action = Some(a)
            }
        }
        if press(Key::Backspace) {
            self.go_up()
        }
        let ctrl = |key| ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, key));
        if ctrl(Key::A) {
            action = Some(Action::SelectAll)
        }
        if ctrl(Key::F) {
            ui.memory_mut(|m| m.request_focus(filter_id()))
        }
        let alt = |key| ui.input_mut(|i| i.consume_key(Modifiers::ALT, key));
        if alt(Key::ArrowLeft) {
            self.go_back();
            moved = None;
        }
        if alt(Key::ArrowRight) {
            self.go_forward();
            moved = None;
        }
        if let Some(to) = moved.filter(|_| !self.view.is_empty()) {
            let shift = ui.input(|i| i.modifiers.shift);
            self.select(
                to,
                if shift {
                    Modifiers::SHIFT
                } else {
                    Modifiers::NONE
                },
            );
            self.scroll = Some(to);
        }
        action
    }
    /// Menu for the selection, or for the folder when nothing is selected.
    pub(super) fn menu(&self, ui: &mut Ui) -> Option<Action> {
        let mut action = None;
        let chosen = self.chosen();
        let single = match &*chosen {
            [i] => Some(&self.rows[*i].entry),
            _ => None,
        };
        ui.set_min_width(170.);
        let f = self.features;
        {
            let mut item = |ui: &mut Ui, show: bool, label: &str, keys: &str, a: Action| {
                if show
                    && ui
                        .add(egui::Button::new(label).shortcut_text(keys))
                        .clicked()
                {
                    action = Some(a);
                    ui.close_menu()
                }
            };
            if let Some(e) = single {
                item(ui, e.folder, "Open", "Enter", Action::Open);
                item(ui, !e.folder, "Edit", "Enter", Action::Edit);
                item(ui, !e.folder, "Preview", "", Action::Preview);
            }
            if !chosen.is_empty() {
                item(ui, true, "Download…", "", Action::Download);
                ui.separator();
                item(
                    ui,
                    chosen.len() == 1 && self.renamable(chosen[0]),
                    "Rename…",
                    "F2",
                    Action::Rename,
                );
                item(ui, f.remove, "Delete…", "Del", Action::Delete);
                item(ui, f.chmod, "Permissions…", "", Action::Permissions);
                item(ui, true, "Copy path", "", Action::CopyPath);
                item(ui, single.is_some(), "Properties", "", Action::Properties);
                ui.separator();
            }
            item(ui, true, "Upload files…", "", Action::UploadFiles);
            item(ui, true, "Upload folder…", "", Action::UploadFolder);
            item(ui, f.mkdir, "New folder…", "", Action::NewFolder);
            ui.separator();
            item(ui, true, "Select all", "Ctrl+A", Action::SelectAll);
            item(ui, true, "Refresh", "F5", Action::Refresh);
        }
        action
    }
    fn row(&self, ui: &mut Ui, index: usize, focused: bool) -> egui::Response {
        let row = &self.rows[index];
        let selected = self.selected.contains(&index);
        let (r, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
        response.widget_info(|| {
            WidgetInfo::selected(WidgetType::SelectableLabel, true, selected, &row.shown)
        });
        let p = ui.painter();
        let v = ui.visuals();
        if selected || response.hovered() {
            let fill = if selected {
                v.selection.bg_fill
            } else {
                v.widgets.hovered.weak_bg_fill
            };
            p.rect_filled(r, 3., fill);
        }
        if focused && self.cursor == Some(index) {
            p.rect_stroke(r, 3., v.selection.stroke, egui::StrokeKind::Inside);
        }
        let ink = super::view::accent(ui);
        let muted = if selected {
            v.text_color()
        } else {
            v.weak_text_color()
        };
        let origin = r.left_center() + vec2(4., 0.);
        let rect = |x, y, w, h, color: Color32| {
            p.rect_filled(
                Rect::from_min_size(origin + vec2(x, y), vec2(w, h)),
                1.,
                color,
            );
        };
        if row.entry.folder {
            rect(0., -6., 7., 4., ink);
            rect(0., -4., 15., 10., ink);
            rect(1., -3., 13., 1., v.extreme_bg_color);
        } else {
            rect(2., -7., 11., 14., muted);
            rect(4., -3., 7., 1., v.extreme_bg_color);
            rect(4., 0., 5., 1., v.extreme_bg_color);
        }
        if row.entry.link {
            p.text(
                origin + vec2(9., 4.),
                Align2::LEFT_CENTER,
                "↗",
                FontId::proportional(11.),
                v.strong_text_color(),
            );
        }
        let mut name = r;
        for (column, right, size) in columns(r.width()) {
            let e = &row.entry;
            let text = match column {
                Column::Size if !e.folder => e.size.map(names::size),
                Column::Modified => e.modified.map(names::time),
                Column::Permissions => e.mode.map(|m| names::mode(m, e.folder, e.link)),
                _ => None,
            };
            let font = if column == Column::Permissions {
                FontId::monospace(10.5)
            } else {
                FontId::proportional(11.)
            };
            p.text(
                r.right_center() - vec2(right, 0.),
                Align2::RIGHT_CENTER,
                text.unwrap_or_default(),
                font,
                muted,
            );
            name.max.x = name.max.x.min(r.right() - right - size);
        }
        let mut job = egui::text::LayoutJob::simple_singleline(
            row.shown.clone(),
            FontId::proportional(13.),
            v.text_color(),
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width((name.width() - 28.).max(20.));
        let text = ui.fonts(|f| f.layout_job(job));
        p.galley(
            origin + vec2(22., -text.size().y / 2.),
            text,
            v.text_color(),
        );
        if response.hovered() {
            response.on_hover_text(&row.shown)
        } else {
            response
        }
    }
    pub(super) fn crumb(&mut self, path: String) {
        self.open(path, Nav::Go)
    }
}
pub fn filter_id() -> Id {
    Id::new("remote-filter")
}
