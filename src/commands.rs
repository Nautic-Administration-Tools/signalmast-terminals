//! Every action of the workspace. Menus, toolbar, shortcuts and the command palette share it.
use super::*;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Cmd {
    New(Kind),
    Home,
    Palette,
    QuickConnect,
    FindSession,
    Sessions,
    Tabs,
    SideTools,
    Sidebar,
    Refresh,
    Import,
    Putty,
    SshConfig,
    Recover,
    Duplicate,
    Reconnect,
    Rename,
    Detach,
    CloseTab,
    Reopen,
    NextTab,
    PreviousTab,
    BrowseFiles,
    FindText,
    CopyOutput,
    SaveOutput,
    Break,
    Layout(usize, usize),
    Split,
    MultiExec,
    Record,
    Macros,
    Toolbox,
    /// One of `tools::NAMES`.
    Tool(usize),
    Servers,
    Shared,
    Agent,
    Tunnels,
    Plugins,
    Vault,
    LockVault,
    Settings(usize),
    Fullscreen,
    ZoomIn,
    ZoomOut,
    ZoomReset,
}
use egui::{Key, Modifiers};
const CTRL: Modifiers = Modifiers::CTRL;
const CHORD: Modifiers = Modifiers {
    shift: true,
    ..Modifiers::CTRL
};
const ALT: Modifiers = Modifiers {
    alt: true,
    ..Modifiers::CTRL
};
/// Plain Ctrl+letter always belongs to the shell. Signalmast takes only Ctrl+Shift and Ctrl+Alt
/// combinations that shells do not tell apart from Ctrl+letter anyway. Ctrl+Shift+W is left
/// alone: shells delete a word with it when Shift is still down, and other programs close a tab
/// with it. Reopen uses Ctrl+Alt+W, next to Ctrl+Alt+Q for close.
pub const KEYS: [(Modifiers, Key, Cmd); 26] = [
    (CHORD, Key::P, Cmd::Palette),
    (CHORD, Key::Q, Cmd::QuickConnect),
    (CHORD, Key::F, Cmd::FindSession),
    (ALT, Key::F, Cmd::FindText),
    (CHORD, Key::T, Cmd::New(Kind::Local)),
    (ALT, Key::T, Cmd::New(Kind::Local)),
    (CHORD, Key::N, Cmd::New(Kind::Ssh)),
    (CHORD, Key::U, Cmd::Duplicate),
    (CHORD, Key::D, Cmd::Detach),
    (ALT, Key::Q, Cmd::CloseTab),
    (ALT, Key::W, Cmd::Reopen),
    (CHORD, Key::Tab, Cmd::PreviousTab),
    (CTRL, Key::Tab, Cmd::NextTab),
    (ALT, Key::ArrowLeft, Cmd::PreviousTab),
    (ALT, Key::ArrowRight, Cmd::NextTab),
    (CTRL, Key::PageUp, Cmd::PreviousTab),
    (CTRL, Key::PageDown, Cmd::NextTab),
    (CHORD, Key::S, Cmd::Split),
    (CHORD, Key::M, Cmd::MultiExec),
    (ALT, Key::Num1, Cmd::Layout(1, 1)),
    (ALT, Key::Num2, Cmd::Layout(2, 2)),
    (ALT, Key::Num3, Cmd::Layout(2, 1)),
    (ALT, Key::Num4, Cmd::Layout(4, 2)),
    (CHORD, Key::B, Cmd::Sidebar),
    (CHORD, Key::H, Cmd::Settings(3)),
    (Modifiers::NONE, Key::F11, Cmd::Fullscreen),
];
fn chord(m: Modifiers, k: Key) -> String {
    let mut s = String::new();
    if m.ctrl {
        s += "Ctrl+"
    }
    if m.alt {
        s += "Alt+"
    }
    if m.shift {
        s += "Shift+"
    }
    s + match k {
        Key::ArrowLeft => "Left",
        Key::ArrowRight => "Right",
        Key::PageUp => "Page Up",
        Key::PageDown => "Page Down",
        k => k.name(),
    }
}
impl Cmd {
    /// Commands offered in the palette.
    pub fn all() -> Vec<Self> {
        use Cmd::*;
        let mut v = vec![
            Home,
            QuickConnect,
            FindSession,
            BrowseFiles,
            FindText,
            Duplicate,
            Reconnect,
            Rename,
            Detach,
            CloseTab,
            Reopen,
            NextTab,
            PreviousTab,
            Layout(1, 1),
            Layout(2, 2),
            Layout(2, 1),
            Layout(4, 2),
            Split,
            MultiExec,
            Record,
            Macros,
            CopyOutput,
            SaveOutput,
            Break,
            Toolbox,
            Servers,
            Shared,
            Agent,
            Tunnels,
            Plugins,
            Vault,
            LockVault,
            Import,
            Putty,
            SshConfig,
            Recover,
            Refresh,
            Sessions,
            Tabs,
            SideTools,
            Sidebar,
            Settings(0),
            Settings(1),
            Settings(2),
            Settings(3),
            Settings(4),
            Fullscreen,
            ZoomIn,
            ZoomOut,
            ZoomReset,
        ];
        v.extend((0..tools::NAMES.len()).map(Tool));
        v.extend(Kind::ALL.map(New));
        v
    }
    pub fn label(self) -> String {
        use Cmd::*;
        match self {
            New(Kind::Local) => "Start local terminal",
            New(k) => return format!("New {} session", k.label()),
            Home => "Home",
            Palette => "Command palette",
            QuickConnect => "Quick connect",
            FindSession => "Find session",
            Sessions => "Show saved sessions",
            Tabs => "Show open tabs",
            SideTools => "Show tools and macros",
            Sidebar => "Show or hide sidebar",
            Refresh => "Refresh sessions",
            Import => "Import from MobaXterm…",
            Putty => "Import from PuTTY",
            SshConfig => "Import from OpenSSH config",
            Recover => "Recover previous sessions",
            Duplicate => "Duplicate tab",
            Reconnect => "Reconnect tab",
            Rename => "Rename tab…",
            Detach => "Move tab to new window, or back",
            CloseTab => "Close tab",
            Reopen => "Reopen closed tab",
            NextTab => "Next tab",
            PreviousTab => "Previous tab",
            BrowseFiles => "Browse files of this server",
            FindText => "Find in terminal",
            CopyOutput => "Copy all terminal output",
            SaveOutput => "Save terminal output…",
            Break => "Send break signal",
            Layout(1, _) => "Single terminal",
            Layout(2, 2) => "Two terminals side by side",
            Layout(2, _) => "Two terminals stacked",
            Layout(..) => "Four terminals",
            Split => "Split or join terminals",
            MultiExec => "MultiExec: type in all terminals",
            Record => "Record macro, or stop recording",
            Macros => "Manage macros",
            Toolbox => "Network and key tools",
            Tool(i) => tools::NAMES[i],
            Shared => "Shared sessions",
            Agent => "AI assistants",
            Servers => "Servers: TFTP, FTP and HTTP",
            Tunnels => "SSH tunnels",
            Plugins => "Plugins",
            Vault => "Passwords and keys",
            LockVault => "Lock vault",
            Settings(0) => "Settings: storage and sharing",
            Settings(1) => "Settings: display",
            Settings(2) => "Settings: terminal",
            Settings(3) => "Keyboard shortcuts",
            Settings(_) => "Settings: toolbar",
            Fullscreen => "Toggle fullscreen",
            ZoomIn => "Zoom in",
            ZoomOut => "Zoom out",
            ZoomReset => "Reset zoom",
        }
        .into()
    }
    /// Works on the tab of the window that has the keyboard. Other commands use the main window.
    fn local(self) -> bool {
        use Cmd::*;
        matches!(
            self,
            Reconnect
                | Rename
                | Detach
                | CloseTab
                | BrowseFiles
                | FindText
                | CopyOutput
                | SaveOutput
                | Break
                | Record
                | Fullscreen
                | ZoomIn
                | ZoomOut
                | ZoomReset
        )
    }
    pub fn keys(self) -> String {
        KEYS.iter()
            .find(|(_, _, c)| *c == self)
            .map(|(m, k, _)| chord(*m, *k))
            .unwrap_or_default()
    }
}
/// Menu entry with its shortcut at the right.
pub fn entry(ui: &mut egui::Ui, app: &mut App, cmd: Cmd) {
    let b = egui::Button::new(cmd.label()).shortcut_text(cmd.keys());
    let mut r = ui.add_enabled(app.available(cmd), b);
    if let (Cmd::Detach, Some(why)) = (cmd, app.front().and_then(windows::stays)) {
        r = r.on_disabled_hover_text(why)
    }
    if r.clicked() {
        app.run(cmd, ui.ctx());
        ui.close_menu()
    }
}
pub fn shortcuts(ui: &mut egui::Ui) {
    egui::Grid::new("keys")
        .striped(true)
        .num_columns(2)
        .spacing([28., 7.])
        .show(ui, |ui| {
            let mut row = |keys: &str, action: &str| {
                ui.monospace(keys);
                ui.label(action);
                ui.end_row();
            };
            for (m, k, c) in KEYS {
                row(&chord(m, k), &c.label())
            }
            row("Arrows, Enter, F2", "Choose, open or edit a saved session");
            row("Middle click", "Close a tab");
        });
    ui.weak("Ctrl with a letter, and Escape, always go to the terminal.");
}
impl App {
    pub fn available(&self, cmd: Cmd) -> bool {
        use Cmd::*;
        let front = self.front();
        let shell = front.is_some_and(Tab::shell);
        match cmd {
            // Another window has one tab. These keys belong to its terminal.
            NextTab | PreviousTab | Sidebar if self.here.is_some() => false,
            Duplicate | Rename | CloseTab => front.is_some(),
            Detach => front.is_some_and(|t| windows::stays(t).is_none()),
            Reconnect => front.is_some_and(|t| !matches!(t.term, View::Desktop(_))),
            BrowseFiles => shell && front.is_some_and(|t| t.profile.kind == Kind::Ssh),
            FindText | CopyOutput | SaveOutput => shell,
            Break => front.is_some_and(|t| matches!(t.profile.kind, Kind::Telnet | Kind::Serial)),
            Record => shell || self.recording.is_some(),
            NextTab | PreviousTab => !self.strip_order().is_empty(),
            Reopen => !self.closed.is_empty(),
            LockVault => self.vault.is_unlocked(),
            Toolbox | Tool(_) | Servers => cfg!(feature = "tools"),
            _ => true,
        }
    }
    pub fn keys(&mut self, ctx: &egui::Context) {
        for (m, k, cmd) in KEYS {
            // An unavailable command leaves the keys to the terminal.
            if self.available(cmd) && ctx.input_mut(|i| i.consume_key(m, k)) {
                self.run(cmd, ctx);
                return;
            }
        }
    }
    pub fn run(&mut self, cmd: Cmd, ctx: &egui::Context) {
        use Cmd::*;
        if !self.available(cmd) {
            return;
        }
        if let Some(window) = self.asks_elsewhere() {
            // One question at a time.
            return self.raise(window);
        }
        self.error.clear();
        let id = self.front_id();
        if self.here.is_some() && !cmd.local() {
            if matches!(cmd, Layout(..) | Split | MultiExec) {
                self.notice = "Splits and MultiExec use the tabs of the main window. Choose Move \
                               back first."
                    .into();
                return;
            }
            self.sent_home = true;
            self.raise(None)
        }
        match cmd {
            New(k) => self.new_session(k),
            Home => self.home = true,
            Palette => self.palette = Some(Default::default()),
            QuickConnect => {
                self.hidden = false;
                self.quick_focus = true
            }
            FindSession => {
                self.show_side(Side::Sessions);
                self.search_focus = true
            }
            Sessions => self.show_side(Side::Sessions),
            Tabs => self.show_side(Side::Tabs),
            SideTools => self.show_side(Side::Tools),
            Sidebar => self.hidden = !self.hidden,
            Refresh => self.start_refresh(ctx),
            Import => self.import_path = Some(String::new()),
            Putty => self.import_found("PuTTY", ctx, import::putty),
            SshConfig => self.import_found("OpenSSH config", ctx, || {
                import::ssh_config(&import::ssh_config_path()?)
            }),
            Recover => self.recovery = true,
            Duplicate => {
                if let Some(t) = self.front() {
                    self.launch(t.profile.clone())
                }
            }
            Reconnect => self.reconnect(id.unwrap_or_default()),
            Rename => {
                if let Some(t) = self.front() {
                    self.rename = Some((t.id, t.label()))
                }
            }
            Detach => match self.here {
                Some(id) => self.attach(id),
                None => self.detach(id.unwrap_or_default(), None, ctx),
            },
            CloseTab => self.close(id.into_iter().collect()),
            Reopen => self.reopen(),
            NextTab => self.cycle(true),
            PreviousTab => self.cycle(false),
            BrowseFiles => self.browse_files(),
            FindText => {
                if let Some(View::Shell(t)) = self.front_index().map(|i| &mut self.tabs[i].term) {
                    t.open_find()
                }
            }
            Break => {
                if let Some(View::Shell(t)) = self.front_index().map(|i| &mut self.tabs[i].term) {
                    t.send(link::BREAK)
                }
            }
            CopyOutput | SaveOutput => {
                if let Some(View::Shell(t)) = self.front_index().map(|i| &self.tabs[i].term) {
                    let text = t.text();
                    if cmd == CopyOutput {
                        ctx.copy_text(text);
                        self.notice = "Terminal output copied".into()
                    } else {
                        self.pick(picker::Pick::Output(text), ctx)
                    }
                }
            }
            Layout(n, columns) => self.layout(n, columns),
            Split => self.toggle_split(),
            MultiExec => self.toggle_multi(),
            Record => self.toggle_recording(),
            Macros => self.manage_macros = true,
            Toolbox | Tool(_) | Servers | Shared | Agent | Tunnels | Plugins => {
                match cmd {
                    Toolbox | Tool(_) => {
                        let host = self.front().map(|t| t.profile.host.clone());
                        self.toolbox.suggest(&host.unwrap_or_default());
                        if let Tool(i) = cmd {
                            self.toolbox.choose(i)
                        }
                        self.toolbox.open = true
                    }
                    Shared => self.sharing.open = true,
                    Agent => self.agent.open = true,
                    Servers => self.servers.open = true,
                    Plugins => self.plugins.open = true,
                    _ => self.tunnels = true,
                }
                // What is typed next must not go to the terminal behind the window.
                ctx.memory_mut(|m| {
                    if let Some(id) = m.focused() {
                        m.surrender_focus(id)
                    }
                })
            }
            Vault => self.manager = true,
            LockVault => {
                self.vault.lock();
                self.notice = "Vault locked".into()
            }
            Settings(page) => self.settings_page(page),
            Fullscreen => {
                let on = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!on))
            }
            ZoomIn => ctx.set_zoom_factor((ctx.zoom_factor() + 0.1).min(2.)),
            ZoomOut => ctx.set_zoom_factor((ctx.zoom_factor() - 0.1).max(0.7)),
            ZoomReset => ctx.set_zoom_factor(1.),
        }
    }
}
#[test]
fn shortcuts_are_unique_and_leave_plain_keys_alone() {
    for (i, (m, k, _)) in KEYS.iter().enumerate() {
        assert!(!KEYS[..i].iter().any(|(n, l, _)| (m, k) == (n, l)));
        assert!(m.ctrl && (m.shift || m.alt) || !(Key::A..=Key::Z).contains(k));
        assert_ne!(*k, Key::Escape);
    }
    assert_eq!(Cmd::Palette.keys(), "Ctrl+Shift+P");
    assert_eq!(Cmd::Layout(2, 1).keys(), "Ctrl+Alt+3");
}
