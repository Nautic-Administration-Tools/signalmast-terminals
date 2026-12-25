//! Layout and painting of the pane.
use super::*;
use eframe::egui::{pos2, vec2, Color32, Rect, Sense};
use paint::Metrics;
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

/// Width of the scrollbar.
pub(super) const BAR: f32 = 10.;

/// What the pane needs to know about the screen, copied in one short lock.
#[derive(Clone, Copy)]
pub(super) struct Status {
    pub first: u64,
    pub top: u64,
    pub offset: usize,
    pub alternate: bool,
    pub cursor: (u16, u16),
    pub cursor_visible: bool,
    pub cursor_style: vt100::CursorStyle,
    pub mouse: vt100::MouseProtocolMode,
    pub encoding: vt100::MouseProtocolEncoding,
    pub application: bool,
    pub focus_reports: bool,
}
impl Status {
    pub fn read(core: &mut core::Core) -> Self {
        let focus_reports = core.events().focus_reports;
        let screen = core.screen();
        Self {
            first: core.first(),
            top: core.top(),
            offset: screen.scrollback(),
            alternate: screen.alternate_screen(),
            cursor: screen.cursor_position(),
            cursor_visible: !screen.hide_cursor(),
            cursor_style: screen.cursor_style(),
            mouse: screen.mouse_protocol_mode(),
            encoding: screen.mouse_protocol_encoding(),
            application: screen.application_cursor(),
            focus_reports,
        }
    }
    /// Line number of the first visible row.
    pub fn view(&self) -> u64 {
        self.top - self.offset as u64
    }
}

/// Everything besides cell content that a row layout depends on.
#[derive(PartialEq, Clone)]
pub(super) struct Look {
    font: f32,
    pixels: f32,
    scheme: String,
    highlight: bool,
}
#[derive(Default)]
pub(super) struct Screen {
    pub rows: Vec<paint::Row>,
    seen: Option<(u64, usize)>,
    look: Option<Look>,
    /// egui replaces its glyph atlas at times, which invalidates every stored layout.
    atlas: Option<Arc<egui::Galley>>,
    pub pictures: HashMap<u32, (Arc<image::Picture>, egui::TextureHandle)>,
}
impl Terminal {
    pub fn show(&mut self, ui: &mut egui::Ui) {
        let response = self.pane(ui, true);
        if response.has_focus() && !response.gained_focus() {
            self.keyboard(ui);
        }
    }

    // Split views defer keyboard handling until all focus requests have settled.
    pub fn pane(&mut self, ui: &mut egui::Ui, autofocus: bool) -> egui::Response {
        self.watch(ui.ctx());
        self.shared.dirty.store(false, Ordering::Release);
        self.apply_scrollback();
        self.take_paste(ui);
        let pixels = ui.ctx().pixels_per_point();
        let snap = |v: f32| (v * pixels).round() / pixels;
        let metrics = {
            let font = egui::FontId::monospace(self.font_size);
            let (width, height) = ui.fonts(|f| (f.glyph_width(&font, 'M'), f.row_height(&font)));
            Metrics {
                font,
                cell: vec2(
                    snap(width).max(1. / pixels),
                    (height * pixels).ceil() / pixels + 1. / pixels,
                ),
                pixel: 1. / pixels,
            }
        };
        let step = metrics.cell;
        let (_, rect) = ui.allocate_space(ui.available_size());
        let response = ui.interact(rect, self.widget, Sense::click_and_drag());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Other, true, "Terminal screen")
        });
        let area = Rect::from_min_max(
            pos2(snap(rect.min.x + 6.), snap(rect.min.y + 4.)),
            rect.max - vec2(BAR + 2., 4.),
        );
        let (rows, cols) = (
            (area.height() / step.y).clamp(2., 256.) as u16,
            // The screen model mishandles some wide characters in two columns.
            (area.width() / step.x).clamp(10., 512.) as u16,
        );
        let cell = (step * pixels).round();
        let cell = (cell.x as u16, cell.y as u16);
        let counted = if self.counted { (10, 20) } else { cell };
        self.shared.view().events().cell = Some(counted);
        if (rows, cols) != self.size {
            if self.shared.view().settling() {
                ui.ctx().request_repaint_after(Duration::from_millis(20));
            } else {
                let size = vec2(f32::from(cols), f32::from(rows)) * step * pixels;
                self.resize(rows, cols, size);
            }
        }
        let (rows, cols) = self.size;
        let pressed = ui.input(|i| i.pointer.any_pressed()) && response.is_pointer_button_down_on();
        if (autofocus && self.focus) || response.clicked() || pressed {
            response.request_focus();
        }
        self.focus = false;
        if response.has_focus() {
            ui.memory_mut(|mem| {
                mem.set_focus_lock_filter(
                    response.id,
                    egui::EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    },
                )
            });
        }
        let mut status = Status::read(&mut self.shared.view());
        if status.alternate != self.alternate {
            self.alternate = status.alternate;
            self.selection = None;
            self.clicked = None;
            self.selecting = false;
        }
        let focused = response.has_focus() && ui.input(|i| i.focused);
        if focused != self.focused {
            self.focused = focused;
            if !focused {
                self.composing.clear();
                self.code.clear();
            }
            if status.focus_reports && !self.exited() {
                self.push(if focused { b"\x1b[I" } else { b"\x1b[O" }.to_vec());
            }
        }
        self.pointer(ui, &response, area, &metrics, status);
        self.menu(&response, status);

        // Input above may have scrolled. The view and its content must come from one lock.
        let look = Look {
            font: self.font_size,
            pixels,
            scheme: self.prefs.scheme.clone(),
            highlight: self.prefs.highlight && !status.alternate,
        };
        let atlas =
            ui.fonts(|f| f.layout_no_wrap("M".into(), metrics.font.clone(), Color32::PLACEHOLDER));
        let same_atlas = self
            .screen
            .atlas
            .as_ref()
            .is_some_and(|a| Arc::ptr_eq(a, &atlas));
        if !same_atlas || self.screen.look.as_ref() != Some(&look) {
            self.screen.rows.iter_mut().for_each(paint::Row::stale);
            self.screen.look = Some(look.clone());
            self.screen.atlas = Some(atlas);
        }
        let more = {
            let mut core = self.shared.view();
            let generation = self.shared.generation.load(Ordering::Acquire);
            let more = self.find.open && self.find.update(&mut core, generation);
            let seen = (generation, core.screen().scrollback());
            if self.screen.seen != Some(seen) {
                self.screen.seen = Some(seen);
                self.screen
                    .rows
                    .resize_with(usize::from(rows), Default::default);
                let screen = core.screen();
                for (r, row) in self.screen.rows.iter_mut().enumerate() {
                    row.set(
                        (0..cols)
                            .map_while(|c| screen.cell(r as u16, c).cloned())
                            .collect(),
                    );
                }
            }
            status = Status::read(&mut core);
            more
        };
        if more {
            ui.ctx().request_repaint();
        }
        self.paint(ui, rect, area, &metrics, status, look.highlight);
        if self.focused {
            // Windows of an input method open below this rectangle.
            let row = usize::from(status.cursor.0) + status.offset;
            let at = area.min
                + vec2(
                    f32::from(status.cursor.1.min(cols - 1)) * step.x,
                    row.min(usize::from(rows) - 1) as f32 * step.y,
                );
            let rect = Rect::from_min_size(at, step);
            ui.ctx().output_mut(|o| {
                o.ime = Some(egui::output::IMEOutput {
                    rect,
                    cursor_rect: rect,
                })
            });
        }
        self.scrollbar(ui, rect, status, &response);
        self.warning(ui, rect);
        if self.paste.is_some() {
            self.paste_panel(ui, rect, &response);
        }
        if self.find.open {
            self.find_bar(ui, rect, &response);
        }
        response
    }

    pub(super) fn paint(
        &mut self,
        ui: &egui::Ui,
        rect: Rect,
        area: Rect,
        metrics: &Metrics,
        status: Status,
        highlight: bool,
    ) {
        let scheme = paint::find(&self.prefs.scheme);
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0., paint::rgb(scheme.background));
        ui.fonts(|fonts| {
            for row in &mut self.screen.rows {
                row.layout(fonts, metrics, scheme, highlight);
            }
        });
        self.load_pictures(ui.ctx());
        let selected = self.selected();
        let cols = self.size.1;
        let mark = |span: find::Span, line: u64| -> Option<(u16, u16)> {
            let (start, end) = span;
            if !(start.0..=end.0).contains(&line) {
                return None;
            }
            let from = if line == start.0 { start.1 } else { 0 };
            let to = if line == end.0 { end.1 } else { cols }.min(cols - 1);
            (from <= to).then(|| (from, to - from + 1))
        };
        let matches = if self.find.open {
            let first = self
                .find
                .matches
                .partition_point(|m| m.1 .0 < status.view());
            let last = self
                .find
                .matches
                .partition_point(|m| m.0 .0 < status.view() + u64::from(self.size.0));
            &self.find.matches[first..last.max(first)]
        } else {
            &[]
        };
        for (r, row) in self.screen.rows.iter().enumerate() {
            let line = status.view() + r as u64;
            let at = area.min + vec2(0., r as f32 * metrics.cell.y);
            row.paint_fills(&painter, at, metrics);
            // Never mark half of a wide character.
            let whole = |(mut col, mut width): (u16, u16)| {
                let cell = |c: u16| row.cells.get(usize::from(c));
                if col > 0 && cell(col).is_some_and(|c| c.is_wide_continuation()) {
                    col -= 1;
                    width += 1;
                }
                if cell(col + width - 1).is_some_and(|c| c.is_wide()) {
                    width += 1;
                }
                (col, width)
            };
            for span in matches {
                if let Some((col, width)) = mark(*span, line).map(whole) {
                    let strong = self.find.current == Some(*span);
                    let color = if strong {
                        Color32::from_rgba_unmultiplied(255, 150, 0, 190)
                    } else {
                        Color32::from_rgba_unmultiplied(235, 190, 60, 90)
                    };
                    painter.rect_filled(paint::cells(at, col, width, metrics), 0., color);
                }
            }
            if let Some((col, width)) = selected.and_then(|s| mark(s, line)).map(whole) {
                painter.rect_filled(
                    paint::cells(at, col, width, metrics),
                    0.,
                    paint::rgb(scheme.selection),
                );
            }
            for part in &row.tiles {
                if let Some((picture, texture)) = self.screen.pictures.get(&part.picture) {
                    part.paint(&painter, at, metrics, picture, texture.id());
                }
            }
            row.paint_text(&painter, at, metrics);
            if let Some((col, width)) = self.link.as_ref().and_then(|(s, _)| mark(*s, line)) {
                let bounds = paint::cells(at, col, width, metrics);
                paint::underline(&painter, bounds, paint::rgb(scheme.foreground), metrics);
            }
        }
        self.paint_cursor(ui, &painter, area, metrics, status, scheme);
    }
    /// Keep textures for the pictures in view only.
    fn load_pictures(&mut self, ctx: &egui::Context) {
        let rows = &self.screen.rows;
        let shown = || rows.iter().flat_map(|r| &r.tiles).map(|t| t.picture);
        if self.screen.pictures.is_empty() && shown().next().is_none() {
            return;
        }
        let ids: HashSet<u32> = shown().collect();
        self.screen.pictures.retain(|id, _| ids.contains(id));
        for id in ids {
            if self.screen.pictures.contains_key(&id) {
                continue;
            }
            let Some(picture) = self.shared.view().pictures.get(id) else {
                continue;
            };
            let pixels = picture.fit(ctx.input(|i| i.max_texture_side));
            let texture =
                ctx.load_texture("terminal picture", pixels, egui::TextureOptions::LINEAR);
            self.screen.pictures.insert(id, (picture, texture));
        }
    }
    fn paint_cursor(
        &self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        area: Rect,
        metrics: &Metrics,
        status: Status,
        scheme: &paint::Scheme,
    ) {
        let row = usize::from(status.cursor.0) + status.offset;
        if (!status.cursor_visible && self.composing.is_empty())
            || row >= self.screen.rows.len()
            || !self.shared.open.load(Ordering::Acquire)
        {
            return;
        }
        let col = status.cursor.1.min(self.size.1 - 1);
        let at = area.min + vec2(0., row as f32 * metrics.cell.y);
        let cell = self.screen.rows[row].cells.get(usize::from(col));
        let width = 1 + u16::from(cell.is_some_and(|c| c.is_wide()));
        let bounds = paint::cells(at, col, width, metrics);
        let color = paint::rgb(scheme.cursor);
        let bar = metrics.pixel * (pixels(metrics) * 2.).round().max(1.);
        if !self.composing.is_empty() {
            let galley = painter.layout_no_wrap(
                self.composing.clone(),
                metrics.font.clone(),
                paint::rgb(scheme.background),
            );
            // The composition stays in the pane near the right edge.
            let end = area.min.x + f32::from(self.size.1) * metrics.cell.x;
            let left = bounds.min.x.min(end - galley.size().x).max(area.min.x);
            let min = pos2(left, bounds.min.y);
            painter.rect_filled(Rect::from_min_size(min, galley.size()), 0., color);
            painter.galley(min, galley, color);
            return;
        }
        if !self.focused {
            painter.rect_stroke(bounds, 0., (metrics.pixel, color), egui::StrokeKind::Inside);
            return;
        }
        use vt100::CursorStyle::*;
        match status.cursor_style {
            BlinkUnderline | SteadyUnderline => {
                let min = pos2(bounds.min.x, bounds.max.y - bar);
                painter.rect_filled(Rect::from_min_max(min, bounds.max), 0., color);
            }
            BlinkVerticalBar | SteadyVerticalBar => {
                let max = pos2(bounds.min.x + bar, bounds.max.y);
                painter.rect_filled(Rect::from_min_max(bounds.min, max), 0., color);
            }
            _ => {
                painter.rect_filled(bounds, 0., color);
                if let Some(cell) = cell.filter(|c| !image::text(c).is_empty()) {
                    let (galley, offset) = ui.fonts(|f| {
                        paint::glyph(
                            f,
                            metrics,
                            cell.contents(),
                            f32::from(width),
                            paint::rgb(scheme.background),
                            cell.italic(),
                        )
                    });
                    let offset = if cell.contents().is_ascii() {
                        egui::Vec2::ZERO
                    } else {
                        offset
                    };
                    painter.galley(bounds.min + offset, galley, color);
                }
            }
        }
    }

    pub(super) fn scrollbar(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        status: Status,
        terminal: &egui::Response,
    ) {
        let history = (status.top - status.first) as f32;
        if history < 1. {
            return;
        }
        let track = Rect::from_min_max(pos2(rect.max.x - BAR, rect.min.y), rect.max).shrink(2.);
        let rows = f32::from(self.size.0);
        let thumb = (track.height() * rows / (history + rows))
            .max(24.)
            .min(track.height());
        let room = (track.height() - thumb).max(1.);
        let bar = ui.interact(
            track,
            self.widget.with("scrollbar"),
            Sense::click_and_drag(),
        );
        bar.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Slider, true, "Terminal scrollbar")
        });
        let mut offset = status.offset as f32;
        if bar.is_pointer_button_down_on() || bar.clicked() {
            if let Some(p) = bar.interact_pointer_pos() {
                let part = ((p.y - track.min.y - thumb / 2.) / room).clamp(0., 1.);
                offset = (history * (1. - part)).round();
                self.shared
                    .view()
                    .parser
                    .screen_mut()
                    .set_scrollback(offset as usize);
                ui.ctx().request_repaint();
            }
        }
        let top = track.min.y + room * (1. - offset / history);
        let active = bar.hovered() || bar.dragged();
        let color = paint::rgb(paint::find(&self.prefs.scheme).foreground)
            .gamma_multiply(if active { 0.6 } else { 0.3 });
        let shape = Rect::from_min_size(pos2(track.min.x, top), vec2(track.width(), thumb));
        let shape = if active {
            shape
        } else {
            shape.shrink2(vec2(1.5, 0.))
        };
        ui.painter().rect_filled(shape, 3., color);
        if status.offset > 0 {
            let size = vec2(110., 24.);
            let place = Rect::from_min_size(rect.max - size - vec2(BAR + 8., 8.), size);
            let latest = ui
                .put(place, egui::Button::new("Jump to latest"))
                .on_hover_text("Scroll to the newest output");
            if latest.clicked() {
                self.scroll(i64::MIN / 2);
                terminal.request_focus();
            }
        }
    }
}

fn pixels(metrics: &Metrics) -> f32 {
    1. / metrics.pixel
}
