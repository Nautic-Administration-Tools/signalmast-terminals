//! Session tree and sidebar.
use super::*;
use appearance::{accent, named};
use chrome::Icon;
use egui::{pos2, vec2, Id, Key, Rect, Sense, Ui};
use std::collections::{BTreeMap, HashMap};

pub const TEAL: Color32 = Color32::from_rgb(86, 218, 207);
pub use signalmast_core::ui::BASE;
pub const SURFACE: Color32 = Color32::from_rgb(25, 35, 52);
const ROW: f32 = 25.;

/// Background of the active tab and of the content below it.
pub fn paper(v: &egui::Visuals) -> Color32 {
    if v.dark_mode {
        BASE
    } else {
        Color32::WHITE
    }
}
pub fn short(p: &Profile) -> String {
    let t = title(p);
    t.rsplit('/').next().unwrap_or(&t).to_string()
}
/// Identifies a session in local files without storing its name.
pub fn key(p: &Profile) -> String {
    use sha2::Digest;
    format!(
        "{:x}",
        sha2::Sha256::digest(format!("{}\0{}", p.kind.label(), p.name))
    )
}
pub fn same(a: &Profile, b: &Profile) -> bool {
    a.kind == b.kind && a.name == b.name && a.host == b.host && a.user == b.user
}
/// Lowercase search text per session. Rebuilt only when the catalog or favorites change.
#[derive(Default)]
pub struct Index {
    stamp: Option<(u64, *const Profile, usize)>,
    pub hay: Vec<String>,
    pub favorites: Vec<usize>,
}
impl Index {
    fn update(&mut self, profiles: &[Profile], revision: u64, favorites: &[String]) {
        let stamp = Some((revision, profiles.as_ptr(), profiles.len()));
        if self.stamp == stamp {
            return;
        }
        self.stamp = stamp;
        self.hay = profiles
            .iter()
            .map(|p| {
                format!("{} {} {} {}", title(p), p.host, p.kind.label(), p.notes).to_lowercase()
            })
            .collect();
        self.favorites = if favorites.is_empty() {
            vec![]
        } else {
            (0..profiles.len())
                .filter(|&i| favorites.contains(&key(&profiles[i])))
                .collect()
        };
    }
    /// Every word of the query must appear.
    pub fn search<'a>(&'a self, query: &str) -> impl Iterator<Item = usize> + 'a {
        let words: Vec<_> = query
            .to_lowercase()
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        (0..self.hay.len()).filter(move |&i| words.iter().all(|w| self.hay[i].contains(w)))
    }
}
#[derive(Default)]
struct Folder {
    children: BTreeMap<String, Folder>,
    items: Vec<usize>,
}
impl Folder {
    fn build(profiles: &[Profile], chosen: impl Iterator<Item = usize>) -> Self {
        let mut root = Self::default();
        for i in chosen {
            let mut node = &mut root;
            if let Some((path, _)) = profiles[i].name.rsplit_once('/') {
                for part in path.split('/').filter(|x| !x.is_empty()).take(24) {
                    if !node.children.contains_key(part) {
                        node.children.insert(part.into(), Self::default());
                    }
                    node = node.children.get_mut(part).unwrap()
                }
            }
            node.items.push(i)
        }
        root
    }
    fn count(&self) -> usize {
        self.items.len() + self.children.values().map(Self::count).sum::<usize>()
    }
    fn flatten(&self, path: &str, depth: usize, open: &dyn Fn(&str) -> bool, out: &mut Vec<Line>) {
        for (name, branch) in &self.children {
            let path = if path.is_empty() {
                name.clone()
            } else {
                format!("{path}/{name}")
            };
            let shown = open(&path);
            out.push(Line {
                depth,
                pick: Pick::Folder(path.clone()),
                name: name.clone(),
                count: branch.count(),
                open: shown,
            });
            if shown {
                branch.flatten(&path, depth + 1, open, out)
            }
        }
        for &i in &self.items {
            out.push(Line {
                depth,
                pick: Pick::Item(i),
                name: String::new(),
                count: 0,
                open: false,
            })
        }
    }
}
#[derive(Clone, PartialEq, Debug)]
pub enum Pick {
    Folder(String),
    Item(usize),
}
#[derive(Clone)]
pub struct Line {
    depth: usize,
    pub pick: Pick,
    name: String,
    count: usize,
    open: bool,
}
type Stamp = (u64, *const Profile, usize, String, u64);
#[derive(Default)]
pub struct Tree {
    stamp: Option<Stamp>,
    pub lines: Vec<Line>,
    total: usize,
    /// Folders the user opened or closed. Others follow `all`, or the catalog size.
    open: HashMap<String, bool>,
    all: Option<bool>,
    toggles: u64,
    pub selected: Option<Pick>,
    reveal: bool,
    offset: f32,
    height: f32,
}
impl Tree {
    fn update(&mut self, profiles: &[Profile], index: &Index, revision: u64, filter: &str) {
        let query = filter.trim().to_lowercase();
        let stamp = Some((
            revision,
            profiles.as_ptr(),
            profiles.len(),
            query,
            self.toggles,
        ));
        if self.stamp == stamp {
            return;
        }
        let query = &stamp.as_ref().unwrap().3;
        let root = Folder::build(profiles, index.search(query));
        let usual = self.all.unwrap_or(profiles.len() < 20);
        let open = |path: &str| !query.is_empty() || self.open.get(path).copied().unwrap_or(usual);
        let mut lines = Vec::new();
        root.flatten("", 0, &open, &mut lines);
        self.total = root.count();
        self.lines = lines;
        self.stamp = stamp;
    }
    fn fold(&mut self, path: &str, open: bool) {
        self.open.insert(path.into(), open);
        self.toggles += 1
    }
    fn fold_all(&mut self, open: bool) {
        self.open.clear();
        self.all = Some(open);
        self.toggles += 1
    }
    fn at(&self) -> Option<usize> {
        let pick = self.selected.as_ref()?;
        self.lines.iter().position(|l| l.pick == *pick)
    }
    fn step(&mut self, by: isize) {
        if self.lines.is_empty() {
            return;
        }
        let last = self.lines.len() as isize - 1;
        let to = match self.at() {
            Some(i) => (i as isize + by).clamp(0, last),
            None => 0,
        };
        self.selected = Some(self.lines[to as usize].pick.clone());
        self.reveal = true
    }
    /// Choose the first session of the search results.
    fn first(&mut self) {
        if let Some(l) = self
            .lines
            .iter()
            .find(|l| matches!(l.pick, Pick::Item(_)))
            .or(self.lines.first())
        {
            self.selected = Some(l.pick.clone());
            self.reveal = true
        }
    }
}
/// Where any word of the query occurs in `text`, as byte ranges.
fn marks(text: &str, query: &str) -> Vec<std::ops::Range<usize>> {
    let chars: Vec<(usize, char)> = text
        .char_indices()
        .map(|(i, c)| (i, c.to_lowercase().next().unwrap_or(c)))
        .collect();
    let mut hit = vec![false; chars.len()];
    for word in query.to_lowercase().split_whitespace() {
        let word: Vec<char> = word.chars().collect();
        for i in 0..(chars.len() + 1).saturating_sub(word.len()) {
            if word.iter().zip(&chars[i..]).all(|(w, (_, c))| w == c) {
                hit[i..i + word.len()].fill(true)
            }
        }
    }
    let mut out: Vec<std::ops::Range<usize>> = Vec::new();
    for (i, &(at, _)) in chars.iter().enumerate().filter(|(i, _)| hit[*i]) {
        let end = chars.get(i + 1).map_or(text.len(), |c| c.0);
        match out.last_mut() {
            Some(r) if r.end == at => r.end = end,
            _ => out.push(at..end),
        }
    }
    out
}
fn marked(ui: &Ui, text: &str, query: &str, color: Color32, width: f32) -> egui::text::LayoutJob {
    use egui::text::{LayoutJob, TextFormat, TextWrapping};
    let plain = TextFormat::simple(egui::TextStyle::Body.resolve(ui.style()), color);
    let found = TextFormat {
        background: ui.visuals().selection.bg_fill,
        color: ui.visuals().strong_text_color(),
        ..plain.clone()
    };
    let mut job = LayoutJob::default();
    let mut at = 0;
    for r in marks(text, query) {
        job.append(&text[at..r.start], 0., plain.clone());
        job.append(&text[r.clone()], 0., found.clone());
        at = r.end
    }
    job.append(&text[at..], 0., plain);
    job.wrap = TextWrapping::truncate_at_width(width.max(20.));
    job
}
/// Dragged session.
struct Drag(usize);
#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub enum Side {
    #[default]
    Sessions,
    Files,
    Tabs,
    Tools,
}
impl App {
    pub fn update_index(&mut self) {
        self.index
            .update(&self.profiles, self.revision, &self.local.favorites)
    }
    pub fn save_local(&mut self) {
        if self.capture.is_none() {
            if let Err(e) = self.local.save() {
                self.error = format!("Could not save window settings: {e}")
            }
        }
    }
    pub fn toggle_favorite(&mut self, p: &Profile) {
        let k = key(p);
        if self.local.favorites.contains(&k) {
            self.local.favorites.retain(|f| *f != k)
        } else {
            self.local.favorites.push(k)
        }
        self.revision += 1;
        self.save_local()
    }
    fn open_tab(&self, p: &Profile) -> Option<usize> {
        self.tabs
            .iter()
            .position(|t| t.owner.is_none() && same(&t.profile, p))
    }
    fn folder_profiles(&self, path: &str) -> Vec<Profile> {
        let prefix = format!("{path}/");
        self.profiles
            .iter()
            .filter(|p| p.name.starts_with(&prefix))
            .cloned()
            .collect()
    }
    pub fn open_all(&mut self, rows: Vec<Profile>) {
        if rows.len() > 5 {
            self.open_many = rows
        } else {
            self.queue.extend(rows)
        }
    }
    fn actions(&mut self, ui: &mut Ui, i: usize, p: &Profile) {
        if ui.button("Connect").clicked() {
            self.launch(p.clone());
            ui.close_menu()
        }
        if let Some(t) = self.open_tab(p) {
            if ui.button("Go to open tab").clicked() {
                self.activate(t);
                ui.close_menu()
            }
        }
        if p.kind == Kind::Ssh && ui.button("Browse files (SFTP)").clicked() {
            self.files(p.clone());
            ui.close_menu()
        }
        let tools = cfg!(feature = "tools") && !p.host.trim().is_empty();
        if tools
            && p.default_port() > 0
            && p.kind != Kind::Xdmcp
            && ui.button("Check port").clicked()
        {
            self.toolbox.check(&p.host, p.effective_port());
            ui.close_menu()
        }
        let favorite = self.index.favorites.contains(&i);
        let text = if favorite {
            "Remove from favorites"
        } else {
            "Add to favorites"
        };
        if ui.button(text).clicked() {
            self.toggle_favorite(p);
            ui.close_menu()
        }
        ui.separator();
        if ui.button("Edit").clicked() {
            self.edit = Some((Some(i), p.clone()));
            ui.close_menu()
        }
        if ui.button("Duplicate").clicked() {
            let mut q = p.clone();
            q.name = format!("{} copy", title(p));
            self.edit = Some((None, q));
            ui.close_menu()
        }
        self.move_menu(ui, &p.name, Some(i));
        if ui.button("Copy address").clicked() {
            ui.ctx().copy_text(p.host.clone());
            ui.close_menu()
        }
        ui.separator();
        if ui.button("Remove").clicked() {
            self.delete = Some(i);
            ui.close_menu()
        }
    }
    fn folder_actions(&mut self, ui: &mut Ui, tree: &mut Tree, path: &str, count: usize) {
        if ui.button(format!("Open all sessions ({count})")).clicked() {
            self.open_all(self.folder_profiles(path));
            ui.close_menu()
        }
        if ui.button("New session in folder").clicked() {
            self.new_session(Kind::Ssh);
            if let Some((_, profile)) = &mut self.edit {
                profile.name = format!("{path}/New session");
            }
            ui.close_menu();
        }
        self.move_menu(ui, path, None);
        ui.separator();
        self.fold_menu(ui, tree)
    }
    fn fold_menu(&mut self, ui: &mut Ui, tree: &mut Tree) {
        for (text, open) in [("Expand all", true), ("Collapse all", false)] {
            if ui.button(text).clicked() {
                tree.fold_all(open);
                ui.close_menu()
            }
        }
    }
    pub fn move_to(&mut self, source: &str, item: Option<usize>, target: &str) -> bool {
        match moved_profiles(&self.profiles, source, item, target) {
            Ok(rows) => self.save(rows),
            Err(message) => {
                self.error = message.into();
                false
            }
        }
    }
    fn move_menu(&mut self, ui: &mut Ui, source: &str, item: Option<usize>) {
        ui.menu_button(
            if item.is_some() {
                "Move to folder"
            } else {
                "Move or rename folder"
            },
            |ui| {
                let id = ui.make_persistent_id(("move-path", source));
                let mut target = ui
                    .ctx()
                    .data_mut(|d| d.get_temp::<String>(id).unwrap_or_default());
                ui.label(if item.is_some() {
                    "Destination folder (empty for root)"
                } else {
                    "New folder path"
                });
                ui.text_edit_singleline(&mut target);
                ui.ctx().data_mut(|d| d.insert_temp(id, target.clone()));
                if ui.button("Apply").clicked() && self.move_to(source, item, &target) {
                    ui.close_menu();
                }
            },
        );
    }
    fn tree_keys(&mut self, ui: &Ui, tree: &mut Tree, id: Id) {
        if !ui.memory(|m| m.has_focus(id)) || menu_open(ui.ctx()) {
            return;
        }
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                id,
                egui::EventFilter {
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    ..Default::default()
                },
            )
        });
        let key = |k| ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, k));
        let page = ((tree.height / ROW) as isize - 1).max(1);
        for (k, by) in [
            (Key::ArrowDown, 1),
            (Key::ArrowUp, -1),
            (Key::PageDown, page),
            (Key::PageUp, -page),
            (Key::Home, isize::MIN / 2),
            (Key::End, isize::MAX / 2),
        ] {
            if key(k) {
                tree.step(by)
            }
        }
        // A filter or a closed folder can hide the selection.
        match tree.selected.clone().filter(|_| tree.at().is_some()) {
            Some(Pick::Folder(path)) => {
                let open = tree.at().is_some_and(|i| tree.lines[i].open);
                if key(Key::ArrowRight) {
                    tree.fold(&path, true)
                } else if key(Key::ArrowLeft) {
                    tree.fold(&path, false)
                } else if key(Key::Enter) {
                    tree.fold(&path, !open)
                }
            }
            Some(Pick::Item(i)) => {
                let Some(p) = self.profiles.get(i).cloned() else {
                    return;
                };
                if key(Key::Enter) {
                    ui.memory_mut(|m| m.surrender_focus(id));
                    self.launch(p)
                } else if key(Key::F2) {
                    self.edit = Some((Some(i), p))
                } else if key(Key::Delete) {
                    self.delete = Some(i)
                } else if key(Key::ArrowLeft) {
                    if let Some((folder, _)) = p.name.rsplit_once('/') {
                        tree.selected = Some(Pick::Folder(folder.into()));
                        tree.reveal = true
                    }
                }
            }
            None => {}
        }
    }
    fn session_tree(&mut self, ui: &mut Ui) {
        let mut tree = std::mem::take(&mut self.tree);
        let focus = Id::new("session tree");
        let mut enter = false;
        let mut field = focus;
        ui.horizontal(|ui| {
            let r = ui.add_sized(
                [ui.available_width() - 32., 26.],
                egui::TextEdit::singleline(&mut self.filter)
                    .hint_text("Filter sessions")
                    .vertical_align(egui::Align::Center)
                    .margin(egui::Margin::symmetric(8, 4)),
            );
            r.widget_info(|| {
                let mut info = egui::WidgetInfo::text_edit(true, "", self.filter.as_str());
                info.label = Some("Filter sessions".into());
                info
            });
            if self.search_focus {
                r.request_focus();
                self.search_focus = false
            }
            if r.has_focus() && ui.input(|i| i.key_pressed(Key::ArrowDown)) {
                tree.first();
                ui.memory_mut(|m| m.request_focus(focus));
                // The same key press must not move the new selection.
                ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowDown));
            }
            enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            field = r.id;
            if self.filter.is_empty() {
                if chrome::small(ui, Icon::Plus, "New session", false) {
                    self.new_session(Kind::Ssh)
                }
            } else {
                let (rect, r) = ui.allocate_exact_size(vec2(26., 26.), Sense::click());
                chrome::cross(ui.painter(), rect.center(), ui.visuals().text_color());
                if named(r.on_hover_text("Clear filter"), "Clear filter").clicked() {
                    self.filter.clear()
                }
            }
        });
        self.update_index();
        tree.update(&self.profiles, &self.index, self.revision, &self.filter);
        if enter && !self.filter.trim().is_empty() {
            if tree.lines.is_empty() {
                // Nothing matches. Typing continues here and not in the terminal.
                ui.memory_mut(|m| m.request_focus(field))
            } else {
                tree.first();
                if let Some(Pick::Item(i)) = tree.selected {
                    self.launch(self.profiles[i].clone())
                }
            }
        }
        let (head, r) = ui.allocate_exact_size(vec2(ui.available_width(), 22.), Sense::hover());
        let text = if self.filter.trim().is_empty() {
            format!("Sessions   {}", self.profiles.len())
        } else {
            format!("Found   {} of {}", tree.total, self.profiles.len())
        };
        ui.painter().text(
            head.left_center() + vec2(4., 0.),
            egui::Align2::LEFT_CENTER,
            text,
            egui::TextStyle::Small.resolve(ui.style()),
            ui.visuals().weak_text_color(),
        );
        // Drop on the heading to move a session out of all folders.
        self.drop_target(ui, &r, "");
        r.context_menu(|ui| self.fold_menu(ui, &mut tree));
        let area = ui.available_rect_before_wrap();
        let whole = ui.interact(area, focus, Sense::focusable_noninteractive());
        whole.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Other, true, "Saved sessions")
        });
        self.tree_keys(ui, &mut tree, focus);
        tree.update(&self.profiles, &self.index, self.revision, &self.filter);
        if tree.lines.is_empty() {
            ui.add_space(6.);
            ui.weak(if self.filter.trim().is_empty() {
                "No sessions yet. Choose + to add one, or import from MobaXterm."
            } else {
                "No session matches this filter."
            });
        }
        ui.spacing_mut().item_spacing.y = 0.;
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt("tree")
            .auto_shrink([false, false]);
        if std::mem::take(&mut tree.reveal) {
            if let Some(i) = tree.at() {
                let y = i as f32 * ROW;
                if y < tree.offset {
                    scroll = scroll.vertical_scroll_offset(y)
                } else if y + ROW > tree.offset + tree.height {
                    scroll = scroll.vertical_scroll_offset(y + ROW - tree.height)
                }
            }
        }
        let count = tree.lines.len();
        let out = scroll.show_rows(ui, ROW, count, |ui, range| {
            for n in range {
                // An action can change the catalog or fold a folder in the middle of the loop.
                if let Some(line) = tree.lines.get(n).cloned() {
                    self.line(ui, &mut tree, line, focus)
                }
            }
        });
        tree.offset = out.state.offset.y;
        tree.height = out.inner_rect.height();
        self.tree = tree;
    }
    fn drop_target(&mut self, ui: &Ui, r: &egui::Response, folder: &str) {
        if r.dnd_hover_payload::<Drag>().is_some() {
            ui.painter()
                .rect_stroke(r.rect, 5., (1.5, accent(ui)), egui::StrokeKind::Inside);
        }
        if let Some(d) = r.dnd_release_payload::<Drag>() {
            if let Some(name) = self.profiles.get(d.0).map(|p| p.name.clone()) {
                let from = name.rsplit_once('/').map_or("", |x| x.0);
                if from != folder && self.move_to(&name, Some(d.0), folder) {
                    self.notice = if folder.is_empty() {
                        "Session moved out of its folder".into()
                    } else {
                        format!("Session moved to {folder}")
                    }
                }
            }
        }
    }
    fn line(&mut self, ui: &mut Ui, tree: &mut Tree, line: Line, focus: Id) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
        let v = ui.visuals().clone();
        let selected = tree.selected.as_ref() == Some(&line.pick);
        let id = ui.id().with(match &line.pick {
            Pick::Folder(p) => Id::new(p),
            Pick::Item(i) => Id::new(*i),
        });
        // Rows leave keyboard focus to the tree, so it survives scrolling.
        let r = ui.interact(rect, id, Sense::CLICK | Sense::DRAG);
        if selected {
            let color = if ui.memory(|m| m.has_focus(focus)) {
                v.selection.bg_fill
            } else {
                v.widgets.inactive.weak_bg_fill
            };
            ui.painter().rect_filled(rect, 5., color);
        } else if r.hovered() {
            ui.painter()
                .rect_filled(rect, 5., v.widgets.hovered.weak_bg_fill.gamma_multiply(0.6));
        }
        let x = rect.left() + 4. + line.depth.min(12) as f32 * 13.;
        let menu = Rect::from_center_size(rect.right_center() - vec2(14., 0.), vec2(24., 21.));
        let draw = |ui: &Ui, text: &str, color| {
            let at = x + 27.;
            let job = marked(ui, text, &self.filter, color, menu.left() - at - 18.);
            let g = ui.fonts(|f| f.layout_job(job));
            ui.painter().galley(
                pos2(at, rect.center().y - g.size().y / 2.),
                g.clone(),
                color,
            );
            at + g.size().x
        };
        let small = egui::TextStyle::Small.resolve(ui.style());
        match line.pick.clone() {
            Pick::Folder(path) => {
                let c = pos2(x + 5., rect.center().y);
                let d = if line.open {
                    [vec2(-3., -1.5), vec2(0., 2.), vec2(3., -1.5)]
                } else {
                    [vec2(-1.5, -3.), vec2(2., 0.), vec2(-1.5, 3.)]
                };
                ui.painter().add(egui::Shape::line(
                    d.map(|d| c + d).to_vec(),
                    egui::Stroke::new(1.4_f32, v.weak_text_color()),
                ));
                let end = draw(ui, &line.name, v.strong_text_color());
                // The indent of a folder leaves room for a small folder mark.
                chrome::folder(
                    ui.painter(),
                    pos2(x + 16., rect.center().y),
                    v.weak_text_color(),
                );
                ui.painter().text(
                    pos2(end + 8., rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    line.count,
                    small,
                    v.weak_text_color(),
                );
                r.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::CollapsingHeader,
                        ui.is_enabled(),
                        line.open,
                        &line.name,
                    )
                });
                if r.clicked() {
                    tree.selected = Some(line.pick.clone());
                    ui.memory_mut(|m| m.request_focus(focus));
                    if self.filter.trim().is_empty() {
                        tree.fold(&path, !line.open)
                    }
                }
                self.drop_target(ui, &r, &path);
                r.context_menu(|ui| self.folder_actions(ui, tree, &path, line.count));
            }
            Pick::Item(i) => {
                let Some(p) = self.profiles.get(i).cloned() else {
                    return;
                };
                let name = short(&p);
                chrome::kind_icon(ui, pos2(x + 11., rect.center().y), p.kind, 0.68, false);
                if let Ok(c) = Color32::from_hex(&p.color) {
                    ui.painter().rect_filled(
                        Rect::from_center_size(
                            pos2(rect.left() + 1.5, rect.center().y),
                            vec2(3., 15.),
                        ),
                        1.5,
                        c,
                    );
                }
                let end = draw(ui, &name, v.text_color());
                if self.index.favorites.contains(&i) {
                    ui.painter().text(
                        pos2(end + 6., rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        "★",
                        small,
                        v.warn_fg_color,
                    );
                }
                r.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::Button,
                        ui.is_enabled(),
                        selected,
                        &name,
                    )
                });
                if r.drag_started() {
                    r.dnd_set_drag_payload(Drag(i));
                }
                if r.dragged() {
                    egui::show_tooltip_at_pointer(
                        ui.ctx(),
                        ui.layer_id(),
                        Id::new("dragged session"),
                        |ui| ui.label(format!("Move {name} to a folder")),
                    );
                }
                let tab = self.open_tab(&p);
                let open = tab.map(|t| {
                    let at = Rect::from_center_size(
                        pos2(menu.left() - 8., rect.center().y),
                        vec2(16., 20.),
                    );
                    let d = ui.interact(at, id.with("open"), Sense::CLICK);
                    let size = if d.hovered() { 4.5 } else { 3.2 };
                    ui.painter().circle_filled(at.center(), size, accent(ui));
                    let tip = format!("Go to the open tab of {name}");
                    (t, named(d.on_hover_text(&tip), &tip).clicked())
                });
                let shown = r.contains_pointer() || selected;
                if shown {
                    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(menu));
                    child.spacing_mut().button_padding = vec2(5., 1.);
                    child.style_mut().visuals.button_frame = false;
                    let m = child
                        .menu_button("···", |ui| self.actions(ui, i, &p))
                        .response;
                    if m.clicked() {
                        tree.selected = Some(Pick::Item(i))
                    }
                    named(m, &format!("Actions for {name}"));
                }
                if let Some((t, true)) = open {
                    self.activate(t)
                } else if r.double_clicked() || r.clicked() && self.display.single_click {
                    tree.selected = Some(line.pick.clone());
                    self.launch(p.clone())
                } else if r.clicked() {
                    tree.selected = Some(line.pick.clone());
                    ui.memory_mut(|m| m.request_focus(focus))
                } else if r.secondary_clicked() {
                    tree.selected = Some(line.pick.clone())
                }
                r.context_menu(|ui| self.actions(ui, i, &p));
                if !r.context_menu_opened() && !r.dragged() {
                    let mut tip = format!("{}\n{}", title(&p), p.kind.label());
                    if !p.host.is_empty() {
                        tip += &format!("   {}", p.host)
                    }
                    if !p.notes.trim().is_empty() {
                        tip += &format!("\n{}", p.notes.trim())
                    }
                    if !self.display.single_click {
                        tip += "\nDouble-click to connect"
                    }
                    r.on_hover_text(tip);
                }
            }
        }
    }
    pub fn show_side(&mut self, side: Side) {
        // Files opened from another window appear in that window.
        if let (Side::Files, Some(id)) = (side, self.here) {
            if let Some(shown) = self.shown_files(id) {
                *shown = true
            }
            return;
        }
        self.hidden = false;
        self.side = side
    }
    /// The file browser to show in the sidebar: the one of this terminal, or a docked tab.
    pub fn docked(&self) -> Option<usize> {
        if self.side != Side::Files {
            return None;
        }
        self.side_files()
    }
    fn side_files(&self) -> Option<usize> {
        let front = self.front_id();
        self.tabs
            .iter()
            .position(|t| t.owner.is_some() && t.owner == front)
            .or_else(|| {
                self.dock
                    .filter(|id| Some(*id) != front)
                    .and_then(|id| self.index_of(id))
            })
    }
    pub fn sidebar(&mut self, ctx: &egui::Context, enabled: bool) {
        if self.hidden {
            return;
        }
        let dock = self.docked();
        let (id, usual) = if dock.is_some() {
            ("dock", self.local.files)
        } else {
            ("sessions", self.local.sidebar)
        };
        let usual = if (200. ..=560.).contains(&usual) {
            usual
        } else if dock.is_some() {
            385.
        } else {
            262.
        };
        let most = (ctx.screen_rect().width() - 320.).clamp(200., 560.);
        let panel = egui::SidePanel::left(id)
            .default_width(usual.min(most))
            .width_range(200. ..=most)
            .show(ctx, |ui| {
                if !enabled {
                    appearance::dim(ui)
                }
                // Keep the resizable panel independent of nested row widths.
                let area = ui.available_rect_before_wrap();
                ui.allocate_rect(area, Sense::hover());
                let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(area));
                inner.set_clip_rect(area.expand(3.).intersect(ui.clip_rect()));
                inner.add_space(4.);
                self.quick_field(&mut inner, false);
                inner.add_space(2.);
                self.side_tabs(&mut inner, dock.is_some());
                inner.add_space(2.);
                match (dock, self.side) {
                    (Some(i), _) => self.docked_files(&mut inner, i, enabled),
                    (_, Side::Tabs) => self.open_tabs(&mut inner),
                    (_, Side::Tools) => {
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(&mut inner, |ui| self.tool_panel(ui));
                    }
                    _ => self.session_tree(&mut inner),
                }
            });
        let width = panel.response.rect.width();
        if dock.is_some() {
            self.local.files = width
        } else {
            self.local.sidebar = width
        }
    }
    fn side_tabs(&mut self, ui: &mut Ui, files: bool) {
        let has_files = self.side_files().is_some();
        let shown = if files {
            Side::Files
        } else if self.side == Side::Files {
            Side::Sessions
        } else {
            self.side
        };
        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 27.), Sense::hover());
        let tabs: Vec<_> = [
            (Side::Sessions, "Sessions"),
            (Side::Files, "Files"),
            (Side::Tabs, "Tabs"),
            (Side::Tools, "Tools"),
        ]
        .into_iter()
        .filter(|(s, _)| *s != Side::Files || has_files)
        .collect();
        let w = bar.width() / tabs.len() as f32;
        for (n, (side, name)) in tabs.into_iter().enumerate() {
            let r = Rect::from_min_size(bar.min + vec2(n as f32 * w, 0.), vec2(w, bar.height()));
            let on = side == shown;
            let b = ui.interact(r, Id::new(("side", name)), Sense::click());
            if b.hovered() {
                ui.painter().rect_filled(
                    r.shrink2(vec2(1., 2.)),
                    5.,
                    ui.visuals().widgets.hovered.weak_bg_fill,
                );
            }
            let color = if on {
                accent(ui)
            } else {
                ui.visuals().text_color().gamma_multiply(0.8)
            };
            ui.painter().text(
                r.center(),
                egui::Align2::CENTER_CENTER,
                name,
                egui::TextStyle::Body.resolve(ui.style()),
                color,
            );
            let line = if on {
                (2., accent(ui))
            } else {
                (1., ui.visuals().widgets.noninteractive.bg_stroke.color)
            };
            ui.painter().hline(r.x_range(), r.bottom() - 1., line);
            b.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::WidgetType::SelectableLabel,
                    ui.is_enabled(),
                    on,
                    format!("{name} panel"),
                )
            });
            if b.clicked() {
                self.side = side
            }
        }
    }
    fn open_tabs(&mut self, ui: &mut Ui) {
        let mut show = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.tabs.is_empty() {
                    ui.weak("No open tabs");
                }
                let all = self.strip_order().into_iter().chain(self.apart());
                for (n, i) in all.enumerate() {
                    let t = &self.tabs[i];
                    let mut text = format!("{}   {}", n + 1, t.label());
                    if t.ended.is_some() {
                        text += "   (ended)"
                    } else if t.news {
                        text += "   (new output)"
                    }
                    if t.window.is_some() {
                        text += "   (own window)"
                    }
                    if ui
                        .selectable_label(!self.home && self.active == i, text)
                        .clicked()
                    {
                        show = Some(i)
                    }
                }
            });
        if let Some(i) = show {
            self.activate(i)
        }
    }
}
fn moved_profiles(
    profiles: &[Profile],
    source: &str,
    item: Option<usize>,
    target: &str,
) -> Result<Vec<Profile>, &'static str> {
    if target.chars().any(char::is_control)
        || target.contains('\\')
        || (!target.is_empty()
            && target
                .split('/')
                .any(|p| p.trim().is_empty() || p != p.trim() || p == "." || p == ".."))
        || (item.is_none() && target.is_empty())
    {
        return Err("Enter a folder path like Team/Servers, without empty parts or backslashes.");
    }
    let prefix = format!("{source}/");
    if item.is_none() && (target == source || target.starts_with(&prefix)) {
        return Err("A folder cannot be moved into itself.");
    }
    if item.is_none()
        && profiles
            .iter()
            .any(|p| p.name.starts_with(&format!("{target}/")))
    {
        return Err("Destination folder already exists. Choose another name.");
    }
    let mut rows = profiles.to_vec();
    for (i, p) in rows.iter_mut().enumerate() {
        if item == Some(i) {
            let name = short(p);
            p.name = if target.is_empty() {
                name.clone()
            } else {
                format!("{target}/{name}")
            };
        } else if item.is_none() && p.name.starts_with(&prefix) {
            p.name = format!("{target}/{}", &p.name[prefix.len()..]);
        }
    }
    for (i, p) in rows.iter().enumerate() {
        if profiles[i].name != p.name
            && rows
                .iter()
                .enumerate()
                .any(|(j, q)| j != i && q.name == p.name && profiles[j].name != profiles[i].name)
        {
            return Err("That folder already has a session with this name. Rename one first.");
        }
    }
    Ok(rows)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn rows(names: &[&str]) -> Vec<Profile> {
        names
            .iter()
            .map(|n| Profile {
                name: (*n).into(),
                ..Default::default()
            })
            .collect()
    }
    fn build(rows: &[Profile], filter: &str) -> Tree {
        let mut index = Index::default();
        index.update(rows, 0, &[]);
        let mut tree = Tree::default();
        tree.update(rows, &index, 0, filter);
        tree
    }
    #[test]
    fn nested_sessions_match_parent_and_protocol() {
        let mut rows = rows(&["Ops/EU/App", "Ops/US/Desk"]);
        rows[1].kind = Kind::Rdp;
        let tree = build(&rows, "ops");
        let names: Vec<_> = tree
            .lines
            .iter()
            .map(|l| (l.depth, l.pick.clone()))
            .collect();
        assert_eq!(
            names,
            [
                (0, Pick::Folder("Ops".into())),
                (1, Pick::Folder("Ops/EU".into())),
                (2, Pick::Item(0)),
                (1, Pick::Folder("Ops/US".into())),
                (2, Pick::Item(1)),
            ]
        );
        assert_eq!(build(&rows, "rdp").total, 1);
        assert_eq!(build(&rows, "desk ops").total, 1);
        assert_eq!(build(&rows, "desk eu").total, 0);
    }
    #[test]
    fn large_catalogs_are_cached() {
        let names: Vec<_> = (0..2000).map(|i| format!("F{}/S{i}", i % 50)).collect();
        let rows = rows(&names.iter().map(String::as_str).collect::<Vec<_>>());
        let mut index = Index::default();
        index.update(&rows, 0, &[]);
        let mut tree = Tree::default();
        tree.update(&rows, &index, 0, "s1");
        let before = tree.lines.as_ptr();
        // The second call must reuse the rows, whatever the machine speed.
        tree.update(&rows, &index, 0, "s1");
        assert_eq!(before, tree.lines.as_ptr());
        tree.update(&rows, &index, 0, "");
        assert_eq!(tree.lines.len(), 50);
        tree.fold_all(true);
        tree.update(&rows, &index, 0, "");
        assert_eq!(tree.lines.len(), 2050);
    }
    #[test]
    fn highlights_follow_the_original_text() {
        assert_eq!(marks("Web server", "web"), [0..3]);
        assert_eq!(marks("Büro WEB", "web üro"), [1..5, 6..9]);
        assert!(marks("Web", "website").is_empty());
        // Lowercase İ is two characters. The ranges must still be valid.
        for r in marks("İxİ web", "web i") {
            assert!("İxİ web".get(r).is_some())
        }
    }
    #[test]
    fn folder_moves_validate_and_preserve_nested_names() {
        let rows = rows(&["Ops/EU/App", "Other/Desk"]);
        assert_eq!(
            moved_profiles(&rows, "Ops", None, "Team").unwrap()[0].name,
            "Team/EU/App"
        );
        assert!(moved_profiles(&rows, "Ops", None, "Ops/EU").is_err());
        assert!(moved_profiles(&rows, "Ops", None, "Other").is_err());
        assert!(moved_profiles(&rows, "Ops", None, "bad//path").is_err());
        assert_eq!(
            moved_profiles(&rows, "Ops/EU/App", Some(0), "").unwrap()[0].name,
            "App"
        );
    }
    #[test]
    fn move_ignores_unrelated_duplicate_names() {
        let rows = rows(&["A/One", "B/Two", "B/Two", "C/One"]);
        assert!(moved_profiles(&rows, "A/One", Some(0), "D").is_ok());
        assert!(moved_profiles(&rows, "A/One", Some(0), "C").is_err());
    }
}
