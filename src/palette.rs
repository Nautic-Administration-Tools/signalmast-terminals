//! Command palette: one search over open tabs, saved sessions and commands.
use super::*;
use egui::{vec2, Key, Sense};

#[derive(Default)]
pub struct Palette {
    pub query: String,
    chosen: usize,
    stamp: Option<(String, u64)>,
    hits: Vec<Hit>,
    scroll: bool,
}
#[derive(Clone, PartialEq, Debug)]
enum Hit {
    Address(String),
    Tab(u64),
    Session(usize),
    Command(Cmd),
    /// The ids of a plugin and its command.
    Plugin(String, String),
    /// The key and name of a type of session that a plugin adds.
    NewPlugin(String, String),
}
/// Rank `text` for `query`. Each word must appear with its letters in order. Whole words and
/// word starts rank higher. Returns None without a match.
pub fn score(query: &str, text: &str) -> Option<i32> {
    let text: Vec<char> = text.to_lowercase().chars().collect();
    let mut total = 0;
    for word in query.to_lowercase().split_whitespace() {
        let word: Vec<char> = word.chars().collect();
        let starts = |i: usize| i == 0 || !text[i - 1].is_alphanumeric();
        let whole = (0..text.len())
            .filter(|&i| text[i..].starts_with(&word))
            .map(|i| 60 + 10 * word.len() as i32 + if starts(i) { 40 } else { 0 })
            .max();
        total += match whole {
            Some(n) => n,
            None => {
                let (mut at, mut points, mut last) = (0, 0, None);
                for c in &word {
                    let i = at + text[at..].iter().position(|t| t == c)?;
                    points += if starts(i) {
                        12
                    } else if last.is_some_and(|l| l + 1 == i) {
                        6
                    } else {
                        1
                    };
                    last = Some(i);
                    at = i + 1;
                }
                // Loose matches that are spread over a long text are noise.
                if points < 3 * word.len() as i32 {
                    return None;
                }
                points
            }
        };
    }
    Some(total - text.len() as i32 / 8)
}
impl Palette {
    pub fn with(query: &str) -> Self {
        Self {
            query: query.into(),
            ..Default::default()
        }
    }
}
impl App {
    fn hits(&self, query: &str) -> Vec<Hit> {
        let query = query.trim();
        let mut found: Vec<(i32, Hit)> = Vec::new();
        for i in self.strip_order().into_iter().chain(self.apart()) {
            let t = &self.tabs[i];
            if let Some(n) = score(query, &t.label()) {
                found.push((n + 8, Hit::Tab(t.id)))
            }
        }
        for (i, p) in self.profiles.iter().enumerate() {
            let text = format!("{} {} {}", title(p), p.kind.label(), p.host);
            if let Some(n) = score(query, &text) {
                found.push((n + 4, Hit::Session(i)))
            }
        }
        for c in Cmd::all() {
            if c != Cmd::Palette && self.available(c) {
                if let Some(n) = score(query, &c.label()) {
                    found.push((n, Hit::Command(c)))
                }
            }
        }
        for (p, c) in self.plugin_commands() {
            if let Some(n) = score(query, &format!("{} {}", c.name, p.name)) {
                found.push((n, Hit::Plugin(p.id.clone(), c.id.clone())))
            }
        }
        for t in self.plugins.types() {
            if let Some(n) = score(query, &format!("New {} session {}", t.name, t.key)) {
                found.push((n, Hit::NewPlugin(t.key, t.name)))
            }
        }
        found.sort_by_key(|(n, _)| -n);
        let mut hits: Vec<_> = found.into_iter().map(|(_, h)| h).take(60).collect();
        // Offer to connect only when the text looks like an address, not like a search.
        if query.contains(['@', ':']) || query.contains(' ') && quick::parse(query).is_ok() {
            if quick::parse(query).is_ok() {
                hits.insert(0, Hit::Address(query.into()))
            }
        }
        hits
    }
    pub fn palette_window(&mut self, ctx: &egui::Context) {
        let Some(mut p) = self.palette.take() else {
            return;
        };
        // The click on the Commands button is also a click outside the new window.
        let fresh = p.stamp.is_none();
        let stamp = (p.query.clone(), self.revision);
        if p.stamp.as_ref() != Some(&stamp) {
            p.hits = self.hits(&p.query);
            p.chosen = 0;
            p.stamp = Some(stamp);
        }
        let mut open = !ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
        let mut go = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
        let step = ctx.input_mut(|i| {
            i.count_and_consume_key(egui::Modifiers::NONE, Key::ArrowDown) as isize
                - i.count_and_consume_key(egui::Modifiers::NONE, Key::ArrowUp) as isize
        });
        if step != 0 && !p.hits.is_empty() {
            p.chosen = (p.chosen as isize + step).rem_euclid(p.hits.len() as isize) as usize;
            p.scroll = true;
        }
        let screen = ctx.screen_rect();
        let width = (screen.width() - 40.).min(560.);
        let window = egui::Window::new("Command palette")
            .title_bar(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_TOP, [0., screen.height() * 0.1])
            .fixed_size([width, screen.height() * 0.7])
            .show(ctx, |ui| {
                let r = ui.add_sized(
                    [ui.available_width(), 32.],
                    egui::TextEdit::singleline(&mut p.query)
                        .hint_text("Search sessions, tabs and commands")
                        .vertical_align(egui::Align::Center)
                        .margin(egui::Margin::symmetric(9, 5)),
                );
                r.request_focus();
                if r.changed() {
                    // Enter can arrive in the same frame and must not run an older result.
                    p.hits = self.hits(&p.query);
                    p.chosen = 0;
                    p.stamp = Some((p.query.clone(), self.revision))
                }
                ui.add_space(4.);
                if p.hits.is_empty() {
                    ui.weak("Nothing matches. Try fewer letters.");
                }
                egui::ScrollArea::vertical()
                    .max_height((screen.height() * 0.6).min(400.))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 1.;
                        for (n, hit) in p.hits.iter().enumerate() {
                            if self.hit(ui, hit, n == p.chosen, &mut p.scroll) {
                                p.chosen = n;
                                go = true
                            }
                        }
                    });
            });
        if let Some(w) = window {
            open &= fresh || !w.response.clicked_elsewhere()
        }
        if go {
            if let Some(hit) = p.hits.get(p.chosen).cloned() {
                self.palette = None;
                match hit {
                    Hit::Address(text) => {
                        if let Ok(p) = quick::parse(&text) {
                            self.launch(p)
                        }
                    }
                    Hit::Tab(id) => {
                        if let Some(i) = self.index_of(id) {
                            self.activate(i)
                        }
                    }
                    Hit::Session(i) => {
                        if let Some(p) = self.profiles.get(i).cloned() {
                            self.launch(p)
                        }
                    }
                    Hit::Command(c) => self.run(c, ctx),
                    Hit::Plugin(id, command) => self.run_plugin(&id, &command, ctx),
                    Hit::NewPlugin(key, _) => self.new_plugin_session(&key),
                }
                return;
            }
        }
        if open {
            self.palette = Some(p)
        }
    }
    fn hit(&self, ui: &mut egui::Ui, hit: &Hit, chosen: bool, scroll: &mut bool) -> bool {
        let (name, detail, kind) = match hit {
            Hit::Address(text) => match quick::parse(text) {
                Ok(p) => (
                    format!("Connect to {text}"),
                    quick::describe(&p),
                    Some(p.kind),
                ),
                Err(e) => (e, String::new(), None),
            },
            Hit::Tab(id) => {
                let Some(t) = self.index_of(*id).map(|i| &self.tabs[i]) else {
                    return false;
                };
                (t.label(), "Open tab".into(), Some(t.profile.kind))
            }
            Hit::Session(i) => {
                let Some(p) = self.profiles.get(*i) else {
                    return false;
                };
                (title(p), p.host.clone(), Some(p.kind))
            }
            Hit::Command(c) => (c.label(), c.keys(), None),
            Hit::NewPlugin(key, name) => (
                format!("New {name} session"),
                key.clone(),
                Some(Kind::Plugin),
            ),
            Hit::Plugin(id, command) => {
                let all = self.plugin_commands();
                let Some((p, c)) = all.iter().find(|(p, c)| p.id == *id && c.id == *command) else {
                    return false;
                };
                (c.name.clone(), p.name.clone(), None)
            }
        };
        let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 28.), Sense::click());
        let v = ui.visuals();
        if chosen || r.hovered() {
            let fill = if chosen {
                v.selection.bg_fill
            } else {
                v.widgets.hovered.weak_bg_fill
            };
            ui.painter().rect_filled(rect, 5., fill);
        }
        let at = rect.left_center() + vec2(16., 0.);
        match kind {
            Some(k) => chrome::kind_icon(ui, at, k, 0.7, false),
            None => chrome::glyph(ui.painter(), at, chrome::Icon::Command, v.weak_text_color()),
        }
        let p = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        let font = egui::TextStyle::Body.resolve(ui.style());
        let right = p.text(
            rect.right_center() - vec2(10., 0.),
            egui::Align2::RIGHT_CENTER,
            &detail,
            egui::TextStyle::Small.resolve(ui.style()),
            v.weak_text_color(),
        );
        let mut job = egui::text::LayoutJob::simple_singleline(name.clone(), font, v.text_color());
        job.wrap = egui::text::TextWrapping::truncate_at_width(
            (right.left() - rect.left() - 44.).max(80.),
        );
        let text = ui.fonts(|f| f.layout_job(job));
        p.galley(
            egui::pos2(rect.left() + 34., rect.center().y - text.size().y / 2.),
            text,
            v.text_color(),
        );
        if chosen && std::mem::take(scroll) {
            r.scroll_to_me(None)
        }
        appearance::named(r, &format!("{name} {detail}")).clicked()
    }
}
#[test]
fn ranking_prefers_words_over_scattered_letters() {
    let rank = |q: &str, a: &str, b: &str| score(q, a) > score(q, b);
    assert!(rank("web", "Development/Web server", "Cobweb"));
    assert!(rank(
        "split",
        "Split or join terminals",
        "SSH tunnels print"
    ));
    assert!(score("ws", "Development/Web server").is_some());
    assert!(score("server web", "Development/Web server").is_some());
    assert!(score("xyz", "Development/Web server").is_none());
    assert!(score("wbsrvr", "Development/Web server").is_some());
    assert_eq!(score("", "anything at"), Some(-1));
}
