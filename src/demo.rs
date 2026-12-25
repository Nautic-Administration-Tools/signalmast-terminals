//! Fictional data for screenshots. SIGNALMAST_SCREENSHOT selects a view, SIGNALMAST_SIZE the window
//! size, SIGNALMAST_ZOOM the scale and SIGNALMAST_DARK the dark theme. Nothing here connects, reads or writes user files.
use super::*;

pub const MODES: &[&str] = &[
    "home",
    "empty",
    "toolbar",
    "tools",
    "split",
    "stacked",
    "four",
    "multi",
    "tabs",
    "ended",
    "palette",
    "quick",
    "toasts",
    "macro",
    "terminal-settings",
    "import",
    "recovery",
    "appearance",
    "dark",
    "dark-tabs",
    "terminal",
    "settings",
    "sftp",
    "preview",
    "vault",
    "credentials",
    "passwords",
    "picker",
    "tunnel",
    "dock",
    "ssh",
    "mosh",
    "toolbox",
    "sharing",
    "people",
    "agent",
    "agent-question",
    "join",
    "tunnels",
    "servers",
    "imported",
    "vnc",
    "windows",
    "windows-dialog",
    "unicode",
    "pictures",
    "approve",
    "plugins",
    "plugin-review",
    "plugin-session",
    "xdmcp",
    "dark-xdmcp",
    "x11",
];
struct Files;
impl remote::Remote for Files {
    fn features(&self) -> remote::Features {
        remote::Features {
            mkdir: true,
            rename: true,
            remove: true,
            chmod: true,
        }
    }
    fn list(&mut self, _: &str) -> anyhow::Result<(String, Vec<remote::Entry>)> {
        let rows = [
            ("backups", None, 0o755),
            ("config", None, 0o750),
            ("public", None, 0o755),
            ("README.md", Some(README.len() as u64), 0o644),
            ("access.log", Some(48_211_904), 0o640),
            ("deploy.sh", Some(2_418), 0o755),
            ("release-0.9.tar.gz", Some(12_902_400), 0o644),
            ("server.toml", Some(911), 0o600),
        ];
        let rows = rows.into_iter().enumerate();
        Ok((
            "/srv/www".into(),
            rows.map(|(i, (name, size, mode))| remote::Entry {
                name: name.into(),
                folder: size.is_none(),
                link: false,
                size,
                modified: Some(1_790_000_000 - i as i64 * 97_531),
                mode: Some(mode),
                id: None,
            })
            .collect(),
        ))
    }
    fn stat(&mut self, path: &str) -> anyhow::Result<remote::Entry> {
        let name = path.rsplit('/').next().unwrap_or_default();
        let (_, rows) = self.list("")?;
        rows.into_iter()
            .find(|r| r.name == name)
            .ok_or_else(|| anyhow::anyhow!("Sample data"))
    }
    fn download(
        &mut self,
        _: &str,
        to: &mut dyn std::io::Write,
        progress: &remote::Progress,
    ) -> anyhow::Result<u64> {
        to.write_all(README.as_bytes())?;
        progress.add(README.len())?;
        Ok(README.len() as u64)
    }
    fn upload(
        &mut self,
        _: &str,
        _: &mut dyn std::io::Read,
        _: u64,
        _: bool,
        _: &remote::Progress,
    ) -> anyhow::Result<u64> {
        anyhow::bail!("Sample data")
    }
}
const README: &str = "# Example site\n\nRun deploy.sh to publish the public folder.\n";
/// Sample files for the file browser.
pub fn files() -> remote::Connector {
    Box::new(|_| Ok(Box::new(Files)))
}
/// Scripts, symbols and drawing characters, each between bars that must line up.
const UNICODE: &str = "cat scripts.txt\r\n\
    |1234567890123456789012345678901234567890|\r\n\
    |你好，世界。简体中文繁體中文　全角ＡＢＣ|\r\n\
    |日本語のテキスト、カタカナ、ひらがな。＝|\r\n\
    |한국어텍스트한국어텍스트한국어텍스트한국|\r\n\
    |Ελληνικά Кириллица Tiếng Việt ąćęłńóśźż |\r\n\
    |→ ← ↑ ↓ ⇒ ✓ ✗ ✔ ✘ ● ○ ■ □ ▲ ▼ ★ ☆ ⚠ ⏻ ⌘ |\r\n\
    |∑ ∫ √ ∞ ≈ ≠ ≤ ≥ ± × ÷ ° µ π ⠋ ⠙ ⠹ ⠸ ⠼ ⠴ |\r\n\
    |🚀 🎉 🔥 ✅ ❌ 📦 🐳 😀 👍 🌍           |\r\n\
    |┌──┬──┐╔══╦══╗┏━━┳━━┓╭──╮ ▁▂▃▄▅▆▇█ ░▒▓█ |\r\n\
    |│  │  │║  ║  ║┃  ┃  ┃│  │ ▘▝▖▗▚▞▛▜▙▟ ▏▎▍|\r\n\
    |├──┼──┤╠══╬══╣┣━━╋━━┫│  │               |\r\n\
    |└──┴──┘╚══╩══╝┗━━┻━━┛╰──╯               |\r\n\
    \x1b[44;37m main \x1b[0;34;42m\u{e0b0}\x1b[30m src \x1b[0;32m\u{e0b0}\x1b[0m \u{e0b1} \u{e0b2} \u{e0b3}\r\n\
    \x1b[1m粗体 太字 굵게\x1b[0m \x1b[4m下線 underline\x1b[0m \x1b[7m反転 inverse\x1b[0m\r\n$ ";
/// A sixel color chart and an inline image with transparency.
fn pictures() -> String {
    const SIZE: (usize, usize) = (360, 120);
    let mut text = String::from("img2sixel chart.png\r\n\x1bPq\"1;1;360;120");
    let level = |x: usize| x * 100 / 23;
    for color in 0..24 {
        text += &format!("#{color};2;{};{};{}", level(color), 40, 100 - level(color));
    }
    for band in 0..SIZE.1 / 6 {
        for color in 0..24 {
            let gap = color * 15;
            // A wave cuts the bars.
            let edge = 10. + 8. * (color as f32 / 3.5).sin();
            let bits = if band as f32 > edge { '~' } else { '?' };
            text += &format!("#{color}!{gap}?!14{bits}$");
        }
        text.push('-');
    }
    text += "\x1b\\\r\nimgcat icon.png\r\n";
    let icon = include_bytes!("../assets/signalmast-term.png");
    text += &format!(
        "\x1b]1337;File=inline=1;height=8:{}\x07 text continues here\r\n$ ",
        terminal::base64(icon)
    );
    text
}
/// A terminal with sample output that echoes what is typed.
pub fn terminal(p: &Profile) -> Terminal {
    let name = workspace::short(p).to_lowercase().replace(' ', "-");
    let local = p.kind == Kind::Local;
    let ends = p.notes == "ends";
    let sample = p.notes.clone();
    Terminal::from_link(link::Link::spawn(move |w| {
        if local {
            w.print("Signalmast > ");
        } else {
            w.print(&format!(
                "Welcome to {name}\r\n\r\n\
                 \x1b[32malex@{name}\x1b[0m:\x1b[34m~\x1b[0m$ uptime\r\n \
                 10:24:03 up 41 days,  2 users,  load average: 0.08, 0.05, 0.01\r\n\
                 \x1b[32malex@{name}\x1b[0m:\x1b[34m~\x1b[0m$ "
            ));
        }
        let _ = match sample.as_str() {
            "unicode" => w.print(UNICODE),
            "pictures" => w.print(&pictures()),
            _ => true,
        };
        if ends {
            w.print("exit\r\nlogout\r\n");
            return Ok(());
        }
        while let Ok(input) = w.input.recv() {
            if let link::Input::Data(b) = input {
                w.print(&String::from_utf8_lossy(&b));
            }
        }
        Ok(())
    }))
}
impl App {
    pub fn demo(&mut self, mode: String) {
        self.locked = true;
        self.capture = Some(mode.clone());
        self.local.hints_seen = mode != "empty";
        if mode != "empty" {
            for (name, kind, host, color) in [
                ("Development/Web server", Kind::Ssh, "web.example.org", ""),
                (
                    "Development/Build server",
                    Kind::Ssh,
                    "build.example.org",
                    "#d9822b",
                ),
                (
                    "Development/Shared files",
                    Kind::Sftp,
                    "files.example.org",
                    "",
                ),
                (
                    "Development/Databases/Primary",
                    Kind::Ssh,
                    "db1.example.org",
                    "#c0392b",
                ),
                (
                    "Development/Databases/Replica",
                    Kind::Ssh,
                    "db2.example.org",
                    "",
                ),
                (
                    "Office/Windows desktop",
                    Kind::Rdp,
                    "desktop.example.org",
                    "",
                ),
                ("Office/Jump host", Kind::Ssh, "gate.example.org", ""),
                ("Office/Meeting room", Kind::Vnc, "room.example.org", ""),
                (
                    "Network/Core switch",
                    Kind::Telnet,
                    "switch.example.org",
                    "",
                ),
            ] {
                self.profiles.push(Profile {
                    name: name.into(),
                    kind,
                    host: host.into(),
                    color: color.into(),
                    ..Default::default()
                });
            }
            self.local.favorites = [0, 5].map(|i| workspace::key(&self.profiles[i])).into();
        }
        let shells = |a: &mut Self, rows: &[usize]| {
            for &i in rows {
                a.launch(a.profiles[i].clone())
            }
        };
        self.display.dark =
            mode.starts_with("dark") || std::env::var_os("SIGNALMAST_DARK").is_some();
        match mode.as_str() {
            "toolbar" => self.settings_page(4),
            "tools" => self.side = Side::Tools,
            "four" => {
                shells(self, &[0, 1, 3, 4]);
                self.layout(4, 2)
            }
            "stacked" => {
                shells(self, &[0, 1]);
                self.layout(2, 1)
            }
            "split" => {
                shells(self, &[0, 1]);
                self.toggle_split()
            }
            "multi" => {
                shells(self, &[0, 1, 3, 4, 6]);
                self.toggle_multi();
                let id = self.tabs[2].id;
                self.multi.as_mut().unwrap().skip.insert(id);
            }
            "tabs" | "dark-tabs" => {
                shells(self, &[0, 1, 3, 4, 6]);
                self.tabs[1].news = true;
                self.tabs[3].name = Some("Nightly backup".into());
                self.activate(2);
                self.tree.selected = Some(workspace::Pick::Item(3))
            }
            "unicode" | "pictures" => {
                let mut p = self.profiles[0].clone();
                p.notes = mode.clone();
                self.launch(p)
            }
            "ended" => {
                let mut p = self.profiles[0].clone();
                p.notes = "ends".into();
                self.launch(p)
            }
            "palette" => self.palette = Some(palette::Palette::with("se")),
            "quick" => self.find.text = "ssh alex@web.example.org -p 2222".into(),
            "toasts" => {
                self.toasts.push("Session moved to Office".into(), false);
                self.toasts.push(
                    launch::explain(
                        &std::io::Error::from(std::io::ErrorKind::NotFound).into(),
                        "ssh",
                    ),
                    true,
                )
            }
            "macro" => {
                self.launch(self.profiles[0].clone());
                self.toggle_recording();
                let id = self.tabs[0].id;
                self.input(id, vec!["df -h\r".into(), "uptime\r".into()]);
                self.toggle_recording()
            }
            "terminal-settings" => self.settings_page(2),
            "import" => self.import_path = Some(String::new()),
            "recovery" => {
                self.recovery = true;
                self.display.remember = true;
                self.previous = vec!["local".into()]
            }
            "appearance" => self.settings_page(1),
            "dock" => {
                self.launch(self.profiles[2].clone());
                let id = self.tabs[0].id;
                self.launch(self.profiles[0].clone());
                self.dock_files(id)
            }
            "plugins" => self.plugin_demo(false),
            "plugin-review" => self.plugin_demo(true),
            "plugin-session" => {
                self.plugin_demo(false);
                self.plugins.open = false;
                self.new_plugin_session("org.example.containers/docker");
                if let Some((_, p)) = &mut self.edit {
                    p.host = "web-1".into()
                }
            }
            "approve" => {
                let mut p = self.profiles[1].clone();
                p.kind = Kind::Rdp;
                (p.rdp_drives, p.rdp_printers) = (true, true);
                let grants = protocol::session_grants(&p);
                self.approve = Some((p, grants));
            }
            "ssh" => self.new_session(Kind::Ssh),
            "mosh" => self.new_session(Kind::Mosh),
            "toolbox" => self.toolbox.open = true,
            "sharing" => self.sharing_demo(false),
            "people" => self.sharing_demo(true),
            "join" => self.sharing.open = true,
            "agent" => self.agent.open = true,
            "agent-question" => {
                self.agent.example();
                self.vault = vault::Vault::new("personal.vault".into())
            }
            "servers" => {
                self.servers.open = true;
                self.servers.folder = r"C:\Firmware".into()
            }
            "imported" => self.imported.example(),
            "tunnels" => {
                self.tunnels = true;
                let mut rows = self.profiles.clone();
                for (name, kind, port, target) in [
                    (
                        "Office/Intranet",
                        Kind::LocalForward,
                        8080,
                        "intranet.example.org",
                    ),
                    ("Office/Demo site", Kind::RemoteForward, 9000, "localhost"),
                    ("Office/Proxy", Kind::DynamicForward, 1080, ""),
                ] {
                    rows.push(Profile {
                        name: name.into(),
                        kind,
                        host: "gate.example.org".into(),
                        bind_port: port,
                        target_host: target.into(),
                        target_port: 443,
                        ..Default::default()
                    })
                }
                self.set_profiles(rows)
            }
            "windows" | "windows-dialog" => {
                shells(self, &[0, 1, 3]);
                self.tabs[1].x11 = x11::Display::open("Lab", false).ok();
                self.demo_window = Some(self.tabs[1].id)
            }
            "vnc" => self.launch(Profile {
                name: "Lab".into(),
                kind: Kind::Vnc,
                host: "127.0.0.1".into(),
                port: std::env::var("SIGNALMAST_VNC")
                    .ok()
                    .and_then(|p| p.parse().ok())
                    .unwrap_or(1),
                ..Default::default()
            }),
            "xdmcp" | "dark-xdmcp" => self.launch(Profile {
                name: "Lab".into(),
                kind: Kind::Xdmcp,
                host: "127.0.0.1".into(),
                port: std::env::var("SIGNALMAST_XDMCP")
                    .ok()
                    .and_then(|p| p.parse().ok())
                    .unwrap_or(1),
                ..Default::default()
            }),
            "x11" => {
                if let Some(p) = self.profiles.iter().find(|p| p.kind == Kind::Ssh).cloned() {
                    self.launch(p);
                    if let Some(t) = self.tabs.last_mut() {
                        t.x11 = x11::Display::open("Lab", false).ok()
                    }
                }
            }
            "tunnel" => {
                self.edit = Some((
                    None,
                    Profile {
                        kind: Kind::LocalForward,
                        host: "gateway.example.org".into(),
                        bind_port: 13389,
                        target_host: "desktop.internal".into(),
                        target_port: 3389,
                        ..Default::default()
                    },
                ))
            }
            "sftp" | "preview" => self.launch(self.profiles[2].clone()),
            "terminal" => self.new_session(Kind::Local),
            "settings" => self.new_session(Kind::Rdp),
            "vault" => {
                self.manager = true;
                self.vault = vault::Vault::new("personal.vault".into())
            }
            "picker" => {
                self.vault = vault::Vault::example();
                self.new_session(Kind::Rdp);
                if let Some((_, p)) = &mut self.edit {
                    p.login = "Office desktop".into();
                    p.host = "desktop.example.org".into();
                }
            }
            "credentials" | "passwords" => {
                self.manager = true;
                self.vault = vault::Vault::example();
                self.vault.passwords = mode == "passwords";
            }
            _ => {}
        }
    }
    pub fn screenshot(&mut self, ctx: &egui::Context) {
        let Some(mode) = &self.capture else { return };
        if self.frames == 0 {
            if let Some(z) = std::env::var("SIGNALMAST_ZOOM")
                .ok()
                .and_then(|z| z.parse::<f32>().ok())
            {
                ctx.set_zoom_factor(z.clamp(0.7, 3.))
            }
        }
        if mode == "preview" && self.frames == 12 {
            if let Some(View::Files(browser)) = self.tabs.first_mut().map(|t| &mut t.term) {
                browser.demo_preview();
            }
        }
        if self.frames == 5 {
            if let Some(id) = self.demo_window {
                let ctx = ctx.clone();
                self.detach(id, None, &ctx)
            }
        }
        let Some(mode) = &self.capture else { return };
        self.frames += 1;
        ctx.request_repaint_after(Duration::from_millis(80));
        // The window of the tab is captured first, and tells when it is done.
        if self.frames == self.last_frame() && self.demo_window.is_none()
            || self.frames > self.last_frame() + 100
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
        }
        if save_shot(ctx, mode) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close)
        }
    }
    /// SIGNALMAST_FRAMES keeps the windows open for longer, for tests that drive them.
    fn last_frame(&self) -> usize {
        std::env::var("SIGNALMAST_FRAMES")
            .ok()
            .and_then(|n| n.parse().ok())
            // A remote desktop needs time to start.
            .unwrap_or(match &self.capture {
                Some(mode) if mode.ends_with("xdmcp") => 160,
                _ => 30,
            })
    }
    /// The same for the window of a tab. The main window waits for it.
    pub fn window_shot(&mut self, ctx: &egui::Context, id: u64) {
        let Some(mode) = self.capture.clone() else {
            return;
        };
        if self.demo_window != Some(id) {
            return;
        }
        let passes = ctx.cumulative_pass_nr() as usize;
        ctx.request_repaint_after(Duration::from_millis(80));
        if mode == "windows-dialog" && passes == 10 {
            self.close(vec![id])
        }
        if passes == self.last_frame() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()))
        }
        if save_shot(ctx, &format!("{mode}-tab")) {
            self.demo_window = None;
            self.frames = self.frames.min(self.last_frame() - 1)
        }
    }
}
/// Write the picture that this window asked for. False while there is none yet.
fn save_shot(ctx: &egui::Context, name: &str) -> bool {
    for event in ctx.input(|i| i.events.clone()) {
        if let egui::Event::Screenshot { image, .. } = event {
            // A minimized window has no picture.
            if image.width() == 0 || image.height() == 0 {
                return true;
            }
            let data: Vec<u8> = image.pixels.iter().flat_map(|c| c.to_array()).collect();
            image::save_buffer(
                format!("{}-{name}.png", std::env::consts::OS),
                &data,
                image.width() as u32,
                image.height() as u32,
                image::ColorType::Rgba8,
            )
            .unwrap();
            return true;
        }
    }
    false
}
