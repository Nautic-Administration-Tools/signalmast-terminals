//! The pointer: selection, links, the wheel, reports to programs and the menu.
use super::{pane::Status, *};
use eframe::egui::{vec2, Event, Key, MouseWheelUnit, PointerButton, Pos2, Rect};
use paint::Metrics;
use std::time::Duration;

impl Terminal {
    fn select_word(&mut self, point: Point) {
        let mut core = self.shared.view();
        let (line, i) = core.around(point);
        drop(core);
        let part = |c: char| {
            c.is_alphanumeric()
                || (!c.is_ascii() && !c.is_whitespace())
                || "_-./~:@%+\\".contains(c)
        };
        let Some(&c) = line.chars.get(i) else { return };
        let (mut start, mut end) = (i, i);
        if part(c) {
            while start > 0 && part(line.chars[start - 1]) {
                start -= 1;
            }
            while end + 1 < line.chars.len() && part(line.chars[end + 1]) {
                end += 1;
            }
        }
        self.selection = Some((line.at[start], line.at[end]));
    }
    fn select_line(&mut self, point: Point) {
        let (line, _) = self.shared.view().around(point);
        if let Some(start) = line.at.first() {
            self.selection = Some((*start, (line.end - 1, self.size.1 - 1)));
        }
    }
    fn select_all(&mut self) {
        let core = self.shared.view();
        self.selection = Some(((core.first(), 0), (core.end() - 1, core.cols() - 1)));
    }

    pub(super) fn pointer(
        &mut self,
        ui: &egui::Ui,
        response: &egui::Response,
        area: Rect,
        metrics: &Metrics,
        status: Status,
    ) {
        let (rows, cols) = self.size;
        let cell = |p: Pos2| -> (u16, u16) {
            // Rounding must not put the first pixel of a cell in the one before it.
            let v = p - area.min + vec2(metrics.pixel, metrics.pixel) / 4.;
            (
                ((v.y / metrics.cell.y) as u16).min(rows - 1),
                ((v.x / metrics.cell.x) as u16).min(cols - 1),
            )
        };
        let point = |p: Pos2| -> Point {
            let (row, col) = cell(p);
            (status.view() + u64::from(row), col)
        };
        let (events, held, position) =
            ui.input(|i| (i.events.clone(), i.modifiers, i.pointer.latest_pos()));
        // A disabled widget still reports the pointer.
        let over = response.contains_pointer() && ui.is_enabled();

        self.link = None;
        if let Some(p) = position.filter(|_| over && held.command) {
            let (line, i) = self.shared.view().around(point(p));
            let hit = paint::urls(&line.chars)
                .into_iter()
                .find(|(a, b)| (*a..*b).contains(&i));
            if let Some((a, b)) = hit {
                let text: String = line.chars[a..b].iter().collect();
                self.link = Some(((line.at[a], line.at[b - 1]), text));
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
        }
        if self.link.is_none() && response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }

        let ended = self.exited();
        let tracking = status.mouse != vt100::MouseProtocolMode::None && !ended;
        let mut wheel = 0.;
        for event in &events {
            match event {
                Event::MouseWheel { unit, delta, .. } if over => {
                    // Shift turns the wheel sideways on some systems.
                    let delta = if delta.y == 0. { delta.x } else { delta.y };
                    wheel += match unit {
                        MouseWheelUnit::Line => delta * 3.,
                        MouseWheelUnit::Point => delta / metrics.cell.y,
                        MouseWheelUnit::Page => delta * f32::from(rows),
                    };
                }
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers,
                } if tracking => {
                    let code = match button {
                        PointerButton::Primary => 0,
                        PointerButton::Middle => 1,
                        PointerButton::Secondary => 2,
                        _ => continue,
                    };
                    let kind = if *pressed {
                        if !over || modifiers.shift || self.link.is_some() {
                            continue;
                        }
                        self.mouse_button = Some(code);
                        keys::Mouse::Press
                    } else {
                        if self.mouse_button != Some(code) {
                            continue;
                        }
                        self.mouse_button = None;
                        keys::Mouse::Release
                    };
                    self.mouse_cell = Some(cell(*pos));
                    self.report(kind, code, cell(*pos), *modifiers, status);
                }
                Event::PointerMoved(pos)
                    if tracking
                        && (self.mouse_button.is_some() || (over && !held.shift))
                        && self.mouse_cell != Some(cell(*pos)) =>
                {
                    self.mouse_cell = Some(cell(*pos));
                    let button = self.mouse_button.unwrap_or(3);
                    self.report(keys::Mouse::Move, button, cell(*pos), held, status);
                }
                _ => {}
            }
        }
        if !tracking {
            self.mouse_button = None;
        }
        self.wheel(wheel, held, position.map(cell), status, tracking);

        // Shift hands the mouse back to the terminal while a program uses it.
        let local = !tracking || held.shift;
        let now = ui.input(|i| i.pointer.interact_pos());
        if let Some((_, url)) = &self.link {
            if response.clicked() {
                open(ui.ctx(), url);
                return;
            }
        }
        let mut finished = false;
        if response.drag_started_by(PointerButton::Primary) && local {
            if let Some((from, to)) = ui.input(|i| i.pointer.press_origin()).zip(now) {
                self.selecting = true;
                let anchor = match self.selection {
                    Some((anchor, _)) if held.shift && !tracking => anchor,
                    _ => point(from),
                };
                self.selection = Some((anchor, point(to)));
            }
        } else if response.dragged_by(PointerButton::Primary) && self.selecting {
            if let (Some(p), Some((_, end))) = (now, &mut self.selection) {
                *end = point(p);
                let beyond = if p.y < area.min.y {
                    (area.min.y - p.y) / metrics.cell.y + 1.
                } else if p.y > area.min.y + f32::from(rows) * metrics.cell.y {
                    (area.min.y + f32::from(rows) * metrics.cell.y - p.y) / metrics.cell.y - 1.
                } else {
                    0.
                };
                if beyond != 0. {
                    self.scroll(beyond.clamp(-10., 10.) as i64);
                    ui.ctx().request_repaint_after(Duration::from_millis(40));
                }
            }
        } else if response.drag_stopped() && std::mem::take(&mut self.selecting) {
            finished = true;
        } else if response.clicked_by(PointerButton::Primary) && local {
            if let Some(p) = now {
                let anchor = self.selection.map(|s| s.0).or(self.clicked);
                if let Some(anchor) = anchor.filter(|_| held.shift) {
                    self.selection = Some((anchor, point(p)));
                    finished = true;
                } else if response.triple_clicked() {
                    self.select_line(point(p));
                    finished = true;
                } else if response.double_clicked() {
                    self.select_word(point(p));
                    finished = true;
                } else {
                    self.selection = None;
                    self.clicked = Some(point(p));
                }
            }
        }
        if finished && self.prefs.copy_on_select {
            self.copy(ui.ctx());
        }
    }
    fn report(
        &mut self,
        kind: keys::Mouse,
        button: u8,
        at: (u16, u16),
        m: egui::Modifiers,
        status: Status,
    ) {
        if let Some(bytes) = keys::mouse(kind, button, at, m, status.mouse, status.encoding) {
            self.push(bytes);
        }
    }
    fn wheel(
        &mut self,
        lines: f32,
        held: egui::Modifiers,
        at: Option<(u16, u16)>,
        status: Status,
        tracking: bool,
    ) {
        if lines == 0. {
            return;
        }
        if lines.signum() != self.wheel.signum() {
            self.wheel = 0.;
        }
        self.wheel += lines;
        // Zooming and mouse reports count notches of three lines.
        let zoom = held.ctrl || held.command;
        let report = tracking && !held.shift;
        let unit = if zoom || report { 3. } else { 1. };
        let steps = (self.wheel / unit).trunc();
        self.wheel -= steps * unit;
        let steps = steps.clamp(-200., 200.) as i64;
        if steps == 0 {
            return;
        }
        if zoom {
            self.zoom(steps as f32);
        } else if report {
            let button = if steps > 0 { 64 } else { 65 };
            for _ in 0..steps.abs().min(10) {
                self.report(
                    keys::Mouse::Press,
                    button,
                    at.unwrap_or_default(),
                    held,
                    status,
                );
            }
        } else if status.alternate {
            let key = if steps > 0 {
                Key::ArrowUp
            } else {
                Key::ArrowDown
            };
            if let Some(s) = keys::sequence(key, Default::default(), status.application) {
                if !self.exited() {
                    self.push(s.repeat(steps.unsigned_abs() as usize).into_bytes());
                }
            }
        } else {
            self.scroll(steps);
        }
    }
    fn zoom(&mut self, by: f32) {
        self.font_size = (self.font_size + by).clamp(*FONT_RANGE.start(), *FONT_RANGE.end());
    }

    pub(super) fn menu(&mut self, response: &egui::Response, status: Status) {
        let held = response.ctx.input(|i| i.modifiers);
        if response.secondary_clicked() && !response.context_menu_opened() {
            let tracking = status.mouse != vt100::MouseProtocolMode::None && !self.exited();
            if tracking && !held.shift {
                return;
            }
            if self.prefs.right_click_paste && !held.shift && !held.ctrl {
                response.request_focus();
                self.ask_paste(&response.ctx);
                return;
            }
        }
        response.context_menu(|ui| {
            let selected = self.selection.is_some();
            if ui
                .add_enabled(selected, egui::Button::new("Copy selection"))
                .clicked()
            {
                self.copy(ui.ctx());
                ui.close_menu()
            }
            if ui.button("Paste").clicked() {
                response.request_focus();
                self.ask_paste(ui.ctx());
                ui.close_menu();
            }
            if ui.button("Select all").clicked() {
                self.select_all();
                ui.close_menu();
            }
            if ui.button("Copy all output").clicked() {
                ui.ctx().copy_text(self.text());
                ui.close_menu();
            }
            if ui.button("Find...").clicked() {
                self.open_find();
                ui.close_menu();
            }
            ui.separator();
            if ui.button("Increase font size").clicked() {
                self.zoom(1.);
                ui.close_menu();
            }
            if ui.button("Decrease font size").clicked() {
                self.zoom(-1.);
                ui.close_menu();
            }
            if ui.button("Reset font size").clicked() {
                self.font_size = 14.0;
                ui.close_menu();
            }
            ui.separator();
            if ui.button("Scroll to bottom").clicked() {
                self.scroll(i64::MIN / 2);
                ui.close_menu()
            }
        });
    }
}

/// The address in session output that may be opened, if it is a web address.
pub(super) fn web_address(text: &str) -> Option<String> {
    let url = url::Url::parse(text).ok()?;
    (matches!(url.scheme(), "http" | "https") && url.has_host()).then(|| url.into())
}
fn open(ctx: &egui::Context, text: &str) {
    if let Some(url) = web_address(text) {
        ctx.open_url(egui::OpenUrl::new_tab(url));
    }
}
