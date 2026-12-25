//! The Tools side of the sidebar: every tool with its icon and what it does now.
use super::*;
use chrome::Icon;
use egui::{pos2, vec2, Align2, Rect, Sense, Ui};

const START: [Kind; 8] = [
    Kind::Local,
    Kind::Ssh,
    Kind::Rdp,
    Kind::Sftp,
    Kind::Vnc,
    Kind::Telnet,
    Kind::Serial,
    Kind::Browser,
];
fn icon(cmd: Cmd) -> Icon {
    match cmd {
        Cmd::Tool(0) => Icon::Plug,
        Cmd::Tool(1) => Icon::Search,
        Cmd::Tool(2) => Icon::Pulse,
        Cmd::Tool(3) => Icon::List,
        Cmd::Tool(4) => Icon::Key,
        Cmd::Tool(5) => Icon::Power,
        Cmd::Tool(_) => Icon::Dots,
        Cmd::Servers => Icon::Server,
        Cmd::Tunnels => Icon::Tunnel,
        Cmd::Shared => Icon::People,
        Cmd::Agent => Icon::Spark,
        Cmd::Vault => Icon::Vault,
        Cmd::MultiExec => Icon::Grid,
        Cmd::Split => Icon::Split,
        Cmd::Plugins => Icon::Plugin,
        Cmd::Recover => Icon::Clock,
        Cmd::Record | Cmd::Macros => Icon::Macro,
        Cmd::Import | Cmd::Putty | Cmd::SshConfig => Icon::Import,
        _ => Icon::Tools,
    }
}
fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(8.);
    ui.label(
        appearance::bold(text)
            .size(12.)
            .color(ui.visuals().weak_text_color()),
    );
    ui.add_space(1.);
}
fn row(ui: &mut Ui, icon: Icon, name: &str, state: &str, enabled: bool) -> egui::Response {
    ui.add_enabled_ui(enabled, |ui| {
        let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 27.), Sense::click());
        let v = ui.visuals();
        let hot = r.hovered() && ui.is_enabled();
        if hot {
            ui.painter()
                .rect_filled(rect, 5., v.widgets.hovered.weak_bg_fill);
        }
        if r.has_focus() {
            let edge = (1.5, appearance::accent(ui));
            ui.painter()
                .rect_stroke(rect, 5., edge, egui::StrokeKind::Inside);
        }
        let middle = rect.center().y;
        let ink = if hot {
            appearance::accent(ui)
        } else {
            v.text_color().gamma_multiply(0.8)
        };
        chrome::small_glyph(ui, pos2(rect.left() + 15., middle), icon, ink);
        let small = egui::TextStyle::Small.resolve(ui.style());
        let shown = ui.painter().text(
            pos2(rect.right() - 8., middle),
            Align2::RIGHT_CENTER,
            state,
            small,
            appearance::accent(ui),
        );
        let body = egui::TextStyle::Body.resolve(ui.style());
        let mut job = egui::text::LayoutJob::simple_singleline(name.into(), body, v.text_color());
        let room = shown.left() - rect.left() - 40.;
        job.wrap = egui::text::TextWrapping::truncate_at_width(room.max(20.));
        let text = ui.fonts(|f| f.layout_job(job));
        let at = pos2(rect.left() + 32., middle - text.size().y / 2.);
        ui.painter().galley(at, text, v.text_color());
        appearance::named(r, name)
    })
    .inner
}
impl App {
    /// What a tool does now, in a word or two.
    fn tool_state(&mut self, cmd: Cmd) -> String {
        let on = |b: bool| if b { "On" } else { "" }.to_owned();
        match cmd {
            Cmd::Servers => match self.servers.active() {
                s if s.is_empty() => s,
                s => format!("{s} on"),
            },
            Cmd::Tunnels => match self.running_tunnels() {
                0 => String::new(),
                n => format!("{n} running"),
            },
            Cmd::Shared if self.read_only() => "View only".into(),
            Cmd::Shared => on(self.on_shared_list()),
            Cmd::Agent => self.agent.state().into(),
            Cmd::Vault => on(self.vault.is_unlocked()).replace("On", "Open"),
            Cmd::MultiExec => on(self.multi.is_some()),
            Cmd::Split => on(self.split_visible()),
            Cmd::Record => on(self.recording.is_some()),
            _ => String::new(),
        }
    }
    fn tool_rows(&mut self, ui: &mut Ui, name: &str, all: &[Cmd]) {
        let tools = cfg!(feature = "tools");
        let shown = |c: &&Cmd| tools || !matches!(c, Cmd::Tool(_) | Cmd::Servers);
        let all: Vec<_> = all.iter().filter(shown).copied().collect();
        if all.is_empty() {
            return;
        }
        heading(ui, name);
        for cmd in all {
            let state = self.tool_state(cmd);
            let label = match cmd {
                // The heading says the rest.
                Cmd::Import => "MobaXterm…".into(),
                Cmd::Putty => "PuTTY".into(),
                Cmd::SshConfig => "OpenSSH config".into(),
                Cmd::Vault => "Vault".into(),
                Cmd::MultiExec => "Type in all terminals".into(),
                Cmd::Servers => "TFTP, FTP and HTTP servers".into(),
                Cmd::Record if self.recording.is_some() => "Stop recording".into(),
                Cmd::Record => "Record input of this terminal".into(),
                cmd => cmd.label(),
            };
            let mut r = row(ui, icon(cmd), &label, &state, self.available(cmd));
            r = r.on_disabled_hover_text("Open a terminal first");
            let keys = cmd.keys();
            if !keys.is_empty() {
                r = r.on_hover_text(keys)
            }
            if r.clicked() {
                self.run(cmd, ui.ctx())
            }
        }
    }
    fn start_tiles(&mut self, ui: &mut Ui) {
        let gap = 4.;
        let columns = ((ui.available_width() / 58.) as usize).clamp(2, 8);
        let width = (ui.available_width() - gap * (columns - 1) as f32) / columns as f32;
        let size = vec2(width, 50.);
        for line in START.chunks(columns) {
            let (all, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), size.y), Sense::hover());
            for (i, &kind) in line.iter().enumerate() {
                let at = all.min + vec2(i as f32 * (width + gap), 0.);
                let rect = Rect::from_min_size(at, size);
                let r = ui.interact(rect, ui.id().with(("start", kind.label())), Sense::click());
                let v = ui.visuals();
                let fill = if r.hovered() && ui.is_enabled() {
                    v.widgets.hovered.weak_bg_fill
                } else {
                    v.faint_bg_color
                };
                ui.painter().rect_filled(rect, 6., fill);
                if r.has_focus() {
                    let edge = (1.5, appearance::accent(ui));
                    ui.painter()
                        .rect_stroke(rect, 6., edge, egui::StrokeKind::Inside);
                }
                chrome::kind_icon(ui, rect.center_top() + vec2(0., 18.), kind, 0.8, false);
                ui.painter().text(
                    rect.center_bottom() - vec2(0., 5.),
                    Align2::CENTER_BOTTOM,
                    kind.label(),
                    egui::FontId::proportional(11.),
                    v.text_color(),
                );
                let name = format!("New {} session", kind.label());
                if appearance::named(r.on_hover_text(&name), &name).clicked() {
                    self.new_session(kind)
                }
            }
        }
    }
    pub fn tool_panel(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 2.;
        heading(ui, "New session");
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 4.;
            self.start_tiles(ui)
        });
        self.tool_rows(ui, "Network", &[0, 1, 2, 3, 5].map(Cmd::Tool));
        let services = [Cmd::Tunnels, Cmd::Servers, Cmd::Shared, Cmd::Agent];
        self.tool_rows(ui, "Connect and share", &services);
        let secrets = [Cmd::Vault, Cmd::Tool(4), Cmd::Tool(6)];
        self.tool_rows(ui, "Passwords and keys", &secrets);
        self.tool_rows(ui, "Terminals", &[Cmd::MultiExec, Cmd::Split, Cmd::Record]);
        let shell = self.front().is_some_and(Tab::shell);
        let mut play = None;
        for (i, m) in self.macros.iter().enumerate() {
            let r = row(ui, Icon::Play, &m.name, "", shell)
                .on_hover_text("Play in the current terminal")
                .on_disabled_hover_text("Open a terminal to play this macro");
            if r.clicked() {
                play = Some(i)
            }
        }
        if let Some(m) = play.and_then(|i| self.macros.get(i)) {
            let text = m.text.clone();
            self.play(&text)
        }
        if row(ui, Icon::Macro, "Manage macros…", "", true).clicked() {
            self.run(Cmd::Macros, ui.ctx())
        }
        self.tool_rows(ui, "Plugins", &[Cmd::Plugins]);
        let commands: Vec<_> = self
            .plugin_commands()
            .into_iter()
            .map(|(p, c)| (p.id.clone(), c.id.clone(), c.name.clone(), p.name.clone()))
            .collect();
        for (plugin, command, name, of) in commands {
            if row(ui, Icon::Play, &name, "", true)
                .on_hover_text(of)
                .clicked()
            {
                self.run_plugin(&plugin, &command, ui.ctx())
            }
        }
        let mut import = vec![Cmd::Import, Cmd::Putty, Cmd::SshConfig];
        if !self.previous.is_empty() {
            import.push(Cmd::Recover)
        }
        self.tool_rows(ui, "Bring in sessions", &import);
        ui.add_space(8.);
    }
}
