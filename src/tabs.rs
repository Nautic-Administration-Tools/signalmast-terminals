//! Open tabs and the tab strip. Layouts and side panels refer to tabs by id, so they stay
//! right when a tab moves or closes. Only `App::active` is an index.
use super::*;
use appearance::{accent, named};
use egui::{pos2, vec2, Id, Rect, Sense, Stroke, Ui};

pub enum View {
    Shell(Terminal),
    Files(sftp::Browser),
    Desktop(rdp::Rdp),
    Vnc(vnc::Vnc),
    Screen(x11::Desktop),
}
impl View {
    pub fn exited(&mut self) -> bool {
        match self {
            Self::Shell(t) => t.exited(),
            Self::Files(b) => b.exited(),
            Self::Vnc(v) => v.exited(),
            Self::Screen(d) => d.exited(),
            Self::Desktop(d) => d.exited(),
        }
    }
}
pub struct Tab {
    pub id: u64,
    pub profile: Profile,
    /// Name given by the user. Only for this tab.
    pub name: Option<String>,
    pub term: View,
    /// Terminal tab that shows this file browser in the sidebar. Such a tab is not in the strip.
    pub owner: Option<u64>,
    pub follow: bool,
    pub followed: String,
    /// New output arrived while the tab was in the background.
    pub news: bool,
    pub ended: Option<std::time::Instant>,
    /// Keyboard focus id of the terminal, known after it was drawn once.
    pub widget: Option<egui::Id>,
    /// The tab has a window of its own and is not in the strip.
    pub window: Option<windows::Window>,
    pub _key: Option<tempfile::NamedTempFile>,
    /// The display for graphical programs of this SSH session.
    pub x11: Option<x11::Display>,
    /// Ends the program of a plugin with the tab.
    pub plugin: Option<signalmast_plugins::Stop>,
}
impl Tab {
    pub fn new(id: u64, profile: Profile, term: View) -> Self {
        Self {
            id,
            profile,
            name: None,
            term,
            owner: None,
            follow: false,
            followed: String::new(),
            news: false,
            ended: None,
            widget: None,
            window: None,
            _key: None,
            x11: None,
            plugin: None,
        }
    }
    pub fn label(&self) -> String {
        if let Some(n) = &self.name {
            return n.clone();
        }
        if let View::Shell(t) = &self.term {
            if self.profile.name.is_empty() {
                if let Some(s) = t.title() {
                    let s: String = s.chars().filter(|c| !c.is_control()).take(80).collect();
                    // The console host of Windows starts with the path of the shell.
                    let path = s.to_ascii_lowercase().ends_with(".exe")
                        && std::path::Path::new(&s).is_absolute();
                    if !s.trim().is_empty() && !path {
                        return s;
                    }
                }
            }
        }
        workspace::short(&self.profile)
    }
    /// Names of remote files whose local edits were not uploaded yet.
    pub fn unsaved(&self) -> Vec<String> {
        match &self.term {
            View::Files(b) => b.unsaved_edits(),
            _ => vec![],
        }
    }
    /// Uploads or downloads are running or waiting.
    pub fn transfers(&self) -> bool {
        matches!(&self.term, View::Files(b) if b.copying())
    }
    /// Closing the tabs `ids` closes this one too.
    pub fn goes_with(&self, ids: &[u64]) -> bool {
        ids.contains(&self.id) || self.owner.is_some_and(|o| ids.contains(&o))
    }
    pub fn shell(&self) -> bool {
        matches!(self.term, View::Shell(_))
    }
    /// A terminal that splits and MultiExec can use. One in another window is never typed in
    /// unseen.
    pub fn in_grid(&self) -> bool {
        self.shell() && self.window.is_none()
    }
    /// Work that goes on while the tab is not on screen.
    pub fn poll(&mut self, ctx: &egui::Context) {
        match &mut self.term {
            // Uploads of edited files continue while another tab is in front.
            View::Files(b) => b.poll(ctx),
            View::Shell(term) => term.watch(ctx),
            _ => {}
        }
        if self.term.exited() {
            self.ended.get_or_insert_with(std::time::Instant::now);
        } else {
            self.ended = None
        }
    }
}
/// How the next connection is placed. `App::connect` takes it.
#[derive(Default)]
pub struct Place {
    /// Keep the position, name and layout of this tab.
    pub replace: Option<u64>,
    /// Show the file browser beside this terminal tab.
    pub owner: Option<u64>,
    pub name: Option<String>,
}
enum Act {
    Show(usize),
    Close(Vec<u64>),
    Move(usize, usize),
    Rename(u64, String),
    Duplicate(Profile),
    Reconnect(u64),
    Dock(u64),
    Detach(u64, Option<egui::Pos2>),
}
impl App {
    pub fn index_of(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }
    /// The tab in front in the window that is drawn now, unless the home page is open.
    pub fn front(&self) -> Option<&Tab> {
        self.front_index().map(|i| &self.tabs[i])
    }
    pub fn front_id(&self) -> Option<u64> {
        self.front().map(|t| t.id)
    }
    pub fn next_id(&mut self) -> u64 {
        self.last_id += 1;
        self.last_id
    }
    /// Indices of the tabs in the strip.
    pub fn strip_order(&self) -> Vec<usize> {
        (0..self.tabs.len())
            .filter(|&i| self.tabs[i].owner.is_none() && self.tabs[i].window.is_none())
            .collect()
    }
    pub fn activate(&mut self, i: usize) {
        if i < self.tabs.len() {
            if self.tabs[i].window.is_some() {
                let id = self.tabs[i].id;
                return self.raise(Some(id));
            }
            if self.here.is_some() {
                self.raise(None)
            }
            self.home = false;
            self.active = i;
            self.tabs[i].news = false;
            self.show_tab = true;
            self.refocus = true;
        }
    }
    pub fn cycle(&mut self, forward: bool) {
        let order = self.strip_order();
        if order.is_empty() {
            return;
        }
        let n = order.len();
        let at = order.iter().position(|&i| i == self.active);
        let next = match (at.filter(|_| !self.home), forward) {
            (None, true) => 0,
            (None, false) => n - 1,
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
        };
        self.activate(order[next])
    }
    pub fn move_tab(&mut self, from: usize, to: usize) {
        if from == to || from >= self.tabs.len() || to >= self.tabs.len() {
            return;
        }
        let active = self.tabs.get(self.active).map(|t| t.id);
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        self.active = active.and_then(|id| self.index_of(id)).unwrap_or(0);
        self.remember_tabs();
    }
    /// End tabs without a question.
    pub fn close_now(&mut self, ids: &[u64]) {
        let active = self.tabs.get(self.active).map(|t| t.id);
        // The neighbor on the right takes over, then the one on the left.
        let order = self.strip_order();
        let next = order
            .iter()
            .filter(|&&i| i >= self.active)
            .chain(order.iter().rev().filter(|&&i| i < self.active))
            .map(|&i| self.tabs[i].id)
            .find(|id| !ids.contains(id));
        for i in 0..self.tabs.len() {
            let t = &self.tabs[i];
            if ids.contains(&t.id) && t.owner.is_none() {
                self.closed.push((t.profile.clone(), t.name.clone()));
                if t.window.is_some() {
                    self.keep_spot(i);
                    self.save_local()
                }
            }
        }
        if self.closed.len() > 20 {
            self.closed.drain(..self.closed.len() - 20);
        }
        self.tabs
            .retain(|t| !ids.contains(&t.id) && !t.owner.is_some_and(|o| ids.contains(&o)));
        let keep: Vec<_> = self.tabs.iter().map(|t| t.id).collect();
        self.leave_layouts(ids);
        self.dock = self.dock.filter(|id| keep.contains(id));
        self.closing.retain(|id| keep.contains(id));
        if self
            .recording
            .as_ref()
            .is_some_and(|r| !keep.contains(&r.tab))
        {
            self.recording = None;
            self.notice = "Recording stopped because its tab closed.".into()
        }
        match active
            .and_then(|id| self.index_of(id))
            .or(next.and_then(|id| self.index_of(id)))
        {
            Some(i) => self.active = i,
            None => {
                self.active = 0;
                self.home = true
            }
        }
        self.show_tab = true;
        self.remember_tabs();
    }
    /// Close tabs, and ask first when one of them still runs, copies files or has edits to upload.
    pub fn close(&mut self, ids: Vec<u64>) {
        let running = self
            .tabs
            .iter_mut()
            .any(|t| ids.contains(&t.id) && !t.term.exited())
            || self
                .tabs
                .iter()
                .any(|t| t.goes_with(&ids) && (t.transfers() || !t.unsaved().is_empty()));
        if running {
            if let Some(window) = self.asks_elsewhere() {
                // One question at a time.
                return self.raise(window);
            }
            self.closing = ids
        } else {
            self.close_now(&ids)
        }
    }
    pub fn running(&mut self) -> usize {
        self.tabs
            .iter_mut()
            .filter(|t| t.owner.is_none())
            .filter_map(|t| (!t.term.exited()).then_some(()))
            .count()
    }
    pub fn reopen(&mut self) {
        if let Some((p, name)) = self.closed.pop() {
            self.start(
                p,
                Place {
                    name,
                    ..Default::default()
                },
            )
        }
    }
    pub fn reconnect(&mut self, id: u64) {
        if let Some(window) = self.asks_elsewhere() {
            // A question that waits for an answer uses `pending` and `place`.
            return self.raise(window);
        }
        if let Some(i) = self.index_of(id) {
            let p = self.tabs[i].profile.clone();
            self.start(
                p,
                Place {
                    replace: Some(id),
                    ..Default::default()
                },
            )
        }
    }
    pub fn others(&self, id: u64) -> Vec<u64> {
        self.strip_order()
            .into_iter()
            .map(|i| self.tabs[i].id)
            .filter(|t| *t != id)
            .collect()
    }
    pub fn to_right(&self, id: u64) -> Vec<u64> {
        self.strip_order()
            .into_iter()
            .map(|i| self.tabs[i].id)
            .skip_while(|t| *t != id)
            .skip(1)
            .collect()
    }
    /// Show a file browser in the sidebar instead of in a tab.
    pub fn dock_files(&mut self, id: u64) {
        self.dock = Some(id);
        self.side = Side::Files;
        self.hidden = false;
        if self.front_id() == Some(id) {
            match self.tabs.iter().rposition(Tab::in_grid) {
                Some(i) => self.activate(i),
                None => self.home = true,
            }
        }
    }
    fn act(&mut self, act: Act, ctx: &egui::Context) {
        match act {
            Act::Show(i) => self.activate(i),
            Act::Close(ids) => self.close(ids),
            Act::Move(a, b) => self.move_tab(a, b),
            Act::Rename(id, name) => self.rename = Some((id, name)),
            Act::Duplicate(p) => self.launch(p),
            Act::Reconnect(id) => self.reconnect(id),
            Act::Dock(id) => self.dock_files(id),
            Act::Detach(id, at) => self.detach(id, at, ctx),
        }
    }
    pub fn strip(&mut self, ui: &mut Ui) {
        const H: f32 = 34.;
        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), H), Sense::hover());
        let v = ui.visuals().clone();
        let fill = v.panel_fill;
        ui.painter().rect_filled(bar, 0., fill);
        ui.painter().hline(
            bar.x_range(),
            bar.bottom() - 0.5,
            v.widgets.noninteractive.bg_stroke,
        );
        let order = self.strip_order();
        let mut row = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(bar.shrink2(vec2(4., 0.)))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        let ui = &mut row;
        ui.spacing_mut().item_spacing.x = 2.;
        let side = if self.hidden {
            "Show sidebar"
        } else {
            "Hide sidebar"
        };
        if chrome::small(ui, chrome::Icon::Side, side, !self.hidden) {
            self.hidden = !self.hidden
        }
        if chrome::small(ui, chrome::Icon::Home, "Home", self.home) {
            self.home = true
        }
        let browse = self
            .front()
            .is_some_and(|t| t.profile.kind == Kind::Ssh && t.shell());
        let actions = if browse { 74. } else { 0. };
        let room = (ui.available_width() - 62. - actions).max(60.);
        let width = (room / order.len().max(1) as f32).clamp(104., 190.);
        let used = (width * order.len() as f32).min(room);
        // Keep the active tab in view when the window or zoom changes.
        self.show_tab |= self.strip_width != used;
        self.strip_width = used;
        let mut act = None;
        // Far enough from the strip to be a wish for another window.
        let torn = |p: egui::Pos2| p.y < bar.top() - 60. || p.y > bar.bottom() + 50.;
        let area = Rect::from_min_size(pos2(ui.cursor().min.x, bar.top()), vec2(used, H));
        ui.allocate_rect(area, Sense::hover());
        let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(area));
        inner.style_mut().visuals.clip_rect_margin = 0.;
        inner.style_mut().always_scroll_the_only_direction = true;
        egui::ScrollArea::horizontal()
            .id_salt("tab strip")
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(&mut inner, |ui| {
                ui.spacing_mut().item_spacing.x = 0.;
                let total = vec2(width * order.len() as f32, H);
                let (all, _) = ui.allocate_exact_size(total, Sense::hover());
                let mut rects = Vec::new();
                let mut dragged = None;
                for (n, &i) in order.iter().enumerate() {
                    let at = all.min + vec2(n as f32 * width, 0.);
                    let r = Rect::from_min_size(at, vec2(width, H));
                    rects.push((i, r));
                    if self.show_tab && i == self.active && !self.home {
                        ui.scroll_to_rect(r, None);
                    }
                    let tab = self.tab(ui, i, r, &mut act);
                    if tab.drag_stopped() {
                        let p = ui.ctx().pointer_interact_pos();
                        if let Some(p) = p.filter(|p| torn(*p)) {
                            act = Some(Act::Detach(self.tabs[i].id, Some(p)))
                        }
                    } else if tab.dragged() {
                        dragged = Some(i)
                    }
                }
                if let (Some(from), Some(p)) = (dragged, ui.ctx().pointer_interact_pos()) {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                    if torn(p) {
                        let t = &self.tabs[from];
                        let text = match windows::stays(t) {
                            Some(why) => why.to_owned(),
                            None => format!("Release to move {} to its own window", t.label()),
                        };
                        egui::show_tooltip_at_pointer(
                            ui.ctx(),
                            ui.layer_id(),
                            Id::new("torn tab"),
                            |ui| ui.label(text),
                        );
                    } else if let Some((to, _)) = rects
                        .iter()
                        .find(|(i, r)| *i != from && r.x_range().contains(p.x))
                    {
                        act = Some(Act::Move(from, *to))
                    }
                }
            });
        self.show_tab = false;
        if chrome::small(ui, chrome::Icon::Plus, "New local terminal", false) {
            self.new_session(Kind::Local)
        }
        let list = ui.allocate_exact_size(vec2(26., 26.), Sense::click()).1;
        chrome::paint(ui, &list, chrome::Icon::Down, false);
        let list = named(list.on_hover_text("List tabs"), "List tabs");
        let popup = Id::new("tab list");
        if list.clicked() {
            ui.memory_mut(|m| m.toggle_popup(popup))
        }
        egui::popup_below_widget(
            ui,
            popup,
            &list,
            egui::PopupCloseBehavior::CloseOnClick,
            |ui| {
                ui.set_min_width(210.);
                egui::ScrollArea::vertical()
                    .max_height(360.)
                    .show(ui, |ui| {
                        let all: Vec<_> = order.iter().copied().chain(self.apart()).collect();
                        if all.is_empty() {
                            ui.weak("No open tabs");
                        }
                        for i in all {
                            let here = i == self.active && !self.home;
                            let mut text = self.tabs[i].label();
                            if self.tabs[i].ended.is_some() {
                                text += "   (ended)"
                            }
                            if self.tabs[i].window.is_some() {
                                text += "   (own window)"
                            }
                            if ui.selectable_label(here, text).clicked() {
                                act = Some(Act::Show(i))
                            }
                        }
                    });
            },
        );
        if browse {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let r = ui
                    .add_sized([66., 24.], egui::Button::new("Files"))
                    .on_hover_text("Show the files of this server beside the terminal");
                if named(r, "Browse files").clicked() {
                    self.run(Cmd::BrowseFiles, ui.ctx())
                }
            });
        }
        if let Some(a) = act {
            self.act(a, &ui.ctx().clone())
        }
    }
    fn tab(&self, ui: &mut Ui, i: usize, r: Rect, act: &mut Option<Act>) -> egui::Response {
        let t = &self.tabs[i];
        let id = t.id;
        let name = t.label();
        let front = i == self.active && !self.home;
        let grouped = self
            .split
            .as_ref()
            .is_some_and(|s| s.ids.contains(&id) && self.multi.is_none());
        let response = ui.interact(r, Id::new(("tab", id)), Sense::click_and_drag());
        let v = ui.visuals().clone();
        let hot = response.contains_pointer();
        let p = ui.painter();
        if front {
            p.rect_filled(r, 0., workspace::paper(&v));
            for x in [r.left(), r.right()] {
                p.vline(x, r.y_range(), v.widgets.noninteractive.bg_stroke);
            }
        } else if hot {
            p.rect_filled(r.shrink2(vec2(1., 3.)), 5., v.widgets.hovered.weak_bg_fill);
        }
        let own = Color32::from_hex(&t.profile.color).ok();
        if front || grouped || own.is_some() {
            let line = Rect::from_min_size(
                r.min + vec2(if front { 0. } else { 8. }, 0.),
                vec2(r.width() - if front { 0. } else { 16. }, 2.5),
            );
            let color = own.unwrap_or(accent(ui));
            p.rect_filled(
                line,
                1.,
                if front {
                    color
                } else {
                    color.gamma_multiply(0.6)
                },
            );
        }
        let ended = t.ended.is_some();
        chrome::kind_icon(
            ui,
            r.left_center() + vec2(17., 0.),
            t.profile.kind,
            0.66,
            ended,
        );
        let end = Rect::from_center_size(r.right_center() - vec2(14., 0.), vec2(20., 20.));
        let color = if front {
            v.strong_text_color()
        } else if ended {
            v.weak_text_color()
        } else {
            v.text_color()
        };
        let mut job = egui::text::LayoutJob::simple_singleline(
            name.clone(),
            egui::TextStyle::Body.resolve(ui.style()),
            color,
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width(end.left() - r.left() - 34.);
        let text = ui.fonts(|f| f.layout_job(job));
        ui.painter().galley(
            pos2(r.left() + 31., r.center().y - text.size().y / 2.),
            text,
            color,
        );
        if hot || front {
            let c = ui.interact(end, Id::new(("close tab", id)), Sense::click());
            if c.hovered() {
                ui.painter()
                    .rect_filled(end, 4., v.widgets.active.weak_bg_fill);
            }
            chrome::cross(ui.painter(), end.center(), v.weak_text_color());
            let c = named(c.on_hover_text("Close tab"), &format!("Close {name}"));
            if c.clicked() {
                *act = Some(Act::Close(vec![id]))
            }
        } else if t.news {
            ui.painter().circle_filled(end.center(), 3.5, accent(ui));
        } else if ended {
            ui.painter().circle_stroke(
                end.center(),
                3.5,
                Stroke::new(1.3_f32, v.weak_text_color()),
            );
        }
        let state = if ended {
            ", ended"
        } else if t.news {
            ", new output"
        } else {
            ""
        };
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::SelectableLabel,
                ui.is_enabled(),
                front,
                format!("Tab {name}{state}"),
            )
        });
        let response = if response.dragged() || response.context_menu_opened() {
            response
        } else {
            let mut tip = format!("{}   {}", t.profile.kind.label(), title(&t.profile));
            if !t.profile.host.is_empty() {
                tip += &format!("\n{}", t.profile.host)
            }
            if ended {
                tip += "\nSession ended"
            }
            response.on_hover_text(tip)
        };
        if response.middle_clicked() {
            *act = Some(Act::Close(vec![id]))
        } else if response.double_clicked() {
            *act = Some(Act::Rename(id, name.clone()))
        } else if response.clicked() || response.drag_started() {
            *act = Some(Act::Show(i))
        }
        response.context_menu(|ui| {
            let mut item = |ui: &mut Ui, enabled: bool, text: &str, a: Act| {
                if ui.add_enabled(enabled, egui::Button::new(text)).clicked() {
                    *act = Some(a);
                    ui.close_menu()
                }
            };
            item(ui, true, "Rename…", Act::Rename(id, name.clone()));
            item(ui, true, "Duplicate", Act::Duplicate(t.profile.clone()));
            item(
                ui,
                !matches!(t.term, View::Desktop(_)),
                "Reconnect",
                Act::Reconnect(id),
            );
            if matches!(t.term, View::Files(_)) {
                item(ui, true, "Show in sidebar", Act::Dock(id));
            }
            let why = windows::stays(t);
            let button = egui::Button::new("Move to new window").shortcut_text(Cmd::Detach.keys());
            let r = ui.add_enabled(why.is_none(), button);
            if r.on_disabled_hover_text(why.unwrap_or_default()).clicked() {
                *act = Some(Act::Detach(id, None));
                ui.close_menu()
            }
            let mut item = |ui: &mut Ui, enabled: bool, text: &str, a: Act| {
                if ui.add_enabled(enabled, egui::Button::new(text)).clicked() {
                    *act = Some(a);
                    ui.close_menu()
                }
            };
            ui.separator();
            let (others, right) = (self.others(id), self.to_right(id));
            item(ui, true, "Close", Act::Close(vec![id]));
            item(ui, !others.is_empty(), "Close others", Act::Close(others));
            item(
                ui,
                !right.is_empty(),
                "Close tabs to the right",
                Act::Close(right),
            );
        });
        response
    }
}
