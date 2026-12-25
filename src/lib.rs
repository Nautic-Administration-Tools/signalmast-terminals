//! Signalmast Terminals as one library. The programs in `src/bin` only call `desktop` or `cli`, so both share
//! one build of every module. `share.rs` builds alone, because its container copies only that file.
mod agent;
mod agent_cli;
mod appearance;
mod chrome;
mod cli;
mod commands;
mod demo;
mod desktop;
mod dialogs;
mod editor;
mod files;
mod frame;
mod home;
mod icons;
mod imported;
mod launch;
#[cfg(test)]
mod live_tests;
mod login;
mod macros;
mod off;
mod palette;
mod picker;
mod plugins;
mod quick;
mod sessions;
mod settings;
mod sharing;
mod sharing_cli;
mod split;
mod sync;
mod tabs;
mod toast;
mod toolpanel;
mod tunnels;
#[cfg(test)]
mod ui_tests;
mod windows;
mod workspace;
#[cfg(all(test, feature = "x11"))]
mod x11_tests;
use commands::Cmd;
use eframe::egui::{self, Color32, RichText};
use protocol::{Kind, Profile};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use signalmast_core::{
    askpass, block_on, catalog, import, link, prefs, protocol, remote, shellopen, store, team, wake,
};
use signalmast_files::{ftp, s3, sftp};
use signalmast_links::{rsh, serial, telnet};
use signalmast_terminal as terminal;
use signalmast_vault::{auth, vault};
use std::{path::PathBuf, time::Duration};
use tabs::{Place, Tab, View};
use terminal::Terminal;
use workspace::Side;

// Modules that a build can leave out.
#[cfg(not(feature = "mosh"))]
use off::mosh;
#[cfg(not(feature = "rdp"))]
use off::rdp;
#[cfg(not(feature = "vnc"))]
use off::vnc;
#[cfg(not(feature = "x11"))]
use off::x11;
#[cfg(not(feature = "tools"))]
use off::{servers, tools};
#[cfg(feature = "mosh")]
use signalmast_mosh as mosh;
#[cfg(feature = "rdp")]
use signalmast_rdp as rdp;
#[cfg(feature = "tools")]
use signalmast_services::{servers, tools};
#[cfg(feature = "vnc")]
use signalmast_vnc as vnc;
#[cfg(feature = "x11")]
use signalmast_x11 as x11;

/// The artwork at 128 pixels. Windows and the start page show it at 126 at most.
const ICON: &[u8] = include_bytes!("../assets/signalmast-term-128.png");
const VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION_MAJOR"),
    ".",
    env!("CARGO_PKG_VERSION_MINOR"),
    " alpha"
);
/// Where people find the source and report problems.
const PROJECT: &str = "https://github.com/Nautic-Administration-Tools/signalmast-terminals";
/// Runs the command line program.
pub fn cli() {
    cli::main()
}
/// Runs the desktop program until its last window closes.
pub fn desktop() -> eframe::Result<()> {
    x11::xauth();
    askpass::askpass();
    team::take_token();
    if let Some(path) = std::env::args_os()
        .nth(1)
        .filter(|_| std::env::args_os().nth(2).as_deref() == Some(std::ffi::OsStr::new("--import")))
    {
        let mut a = App::load(true);
        if let Err(e) = a.merge(&PathBuf::from(path)) {
            eprintln!("{e}");
            std::process::exit(1)
        }
        println!("{}", a.notice);
        return Ok(());
    }
    let icon = std::sync::Arc::new(
        eframe::icon_data::from_png_bytes(ICON).expect("Bundled Signalmast Terminals icon"),
    );
    let local = if std::env::var_os("SIGNALMAST_SCREENSHOT").is_some() {
        appearance::Local::default()
    } else {
        appearance::Local::read()
    };
    let size = capture_size().unwrap_or(local.size());
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(icon.clone())
            .with_inner_size(size)
            .with_maximized(local.maximized)
            .with_min_inner_size([740., 480.]),
        ..Default::default()
    };
    let result = eframe::run_native(
        "Signalmast Terminals",
        options,
        Box::new(|cc| {
            let mut app = App::load(false);
            app.display.apply(&cc.egui_ctx);
            if app.capture.is_none() {
                app.agent.listen(&agent::place(), &cc.egui_ctx)
            }
            app.icon = Some(icon.clone());
            app.logo = Some(cc.egui_ctx.load_texture(
                "Signalmast Terminals",
                egui::ColorImage::from_rgba_unmultiplied(
                    [icon.width as usize, icon.height as usize],
                    &icon.rgba,
                ),
                egui::TextureOptions::LINEAR,
            ));
            Ok(Box::new(windows::Shell::new(app)))
        }),
    );
    mosh::finish();
    result
}
/// Window size for a screenshot run, like SIGNALMAST_SIZE=740x480.
fn capture_size() -> Option<[f32; 2]> {
    std::env::var_os("SIGNALMAST_SCREENSHOT")?;
    let size = std::env::var("SIGNALMAST_SIZE").ok()?;
    let (w, h) = size.split_once('x')?;
    Some([w.parse().ok()?, h.parse().ok()?])
}
#[derive(Default)]
struct App {
    toolbox: tools::Toolbox,
    servers: servers::Servers,
    tunnels: bool,
    sharing: sharing::Sharing,
    agent: agent::Agent,
    plugins: plugins::Plugins,
    split: Option<split::Layout>,
    multi: Option<split::Multi>,
    recovery: bool,
    previous: Vec<String>,
    display: appearance::Display,
    draft: appearance::Display,
    local: appearance::Local,
    page: usize,
    logo: Option<egui::TextureHandle>,
    icon: Option<std::sync::Arc<egui::IconData>>,

    tabs: Vec<Tab>,
    last_id: u64,
    active: usize,
    home: bool,
    place: Place,
    closed: Vec<(Profile, Option<String>)>,
    closing: Vec<u64>,
    rename: Option<(u64, String)>,
    show_tab: bool,
    strip_width: f32,
    refocus: bool,
    queue: std::collections::VecDeque<Profile>,
    open_many: Vec<Profile>,

    /// The tab whose window is drawn now. None is the main window.
    here: Option<u64>,
    /// The tab whose window shows the open question. None is the main window.
    asker: Option<u64>,
    /// The command that runs now opens its question in the main window.
    sent_home: bool,
    raised: Option<egui::ViewportId>,
    last_window: u64,
    /// The tab that a screenshot run shows in its own window.
    demo_window: Option<u64>,

    side: Side,
    hidden: bool,
    dock: Option<u64>,
    tree: workspace::Tree,
    index: workspace::Index,
    filter: String,
    search_focus: bool,
    quick: quick::Quick,
    find: quick::Quick,
    quick_focus: bool,
    quick_history: Vec<String>,
    recent: Vec<Profile>,

    palette: Option<palette::Palette>,
    macros: Vec<macros::Macro>,
    recording: Option<macros::Recording>,
    review: Option<macros::Review>,
    manage_macros: bool,
    picking: Option<picker::Waiting>,
    importing: Option<(&'static str, std::sync::mpsc::Receiver<Found>)>,
    import_path: Option<String>,
    imported: imported::Imported,

    notice: String,
    error: String,
    toasts: toast::Toasts,
    capture: Option<String>,
    frames: usize,
    quitting: bool,
    /// Close once the running save is done.
    save_first: bool,
    quit: bool,

    profiles: Vec<Profile>,
    /// Changes with every new list of profiles, so views know when to rebuild.
    revision: u64,
    settings: catalog::Settings,
    snapshot: catalog::Snapshot,
    config: Option<catalog::Settings>,
    refresh: Option<std::sync::mpsc::Receiver<anyhow::Result<catalog::Snapshot>>>,
    sync: sync::Sync,
    last: Option<std::time::Instant>,
    locked: bool,
    edit: Option<(Option<usize>, Profile)>,
    delete: Option<usize>,

    vault: vault::Vault,
    manager: bool,
    prompt: bool,
    remember_secret: bool,
    session_secret: zeroize::Zeroizing<String>,
    idle: Option<std::time::Instant>,
    pending: Option<Profile>,
    /// A shared session that waits for the user to allow what it gives the server.
    approve: Option<(Profile, protocol::SessionGrants)>,
    /// What came from a shared catalog since the start. A session can be waiting to open while a
    /// refresh takes it out of the catalog.
    shared: std::collections::HashSet<String>,
    item_password: zeroize::Zeroizing<String>,
}
/// Menus and popups, also the kinds that egui does not count as popups. Toasts do not matter.
fn menu_open(ctx: &egui::Context) -> bool {
    ctx.memory(|m| {
        m.any_popup_open()
            || m.areas()
                .visible_layer_ids()
                .iter()
                .any(|l| l.order == egui::Order::Foreground && l.id != egui::Id::new(toast::AREA))
    })
}
fn attention(ctx: &egui::Context) {
    ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
        egui::UserAttentionType::Informational,
    ))
}
/// Imported sessions and the number of skipped entries.
type Found = anyhow::Result<(Vec<Profile>, usize)>;
fn title(p: &Profile) -> String {
    if !p.name.trim().is_empty() {
        return p.name.clone();
    }
    if p.host.is_empty() {
        return p.kind.label().into();
    }
    format!("{} · {}", p.kind.label(), p.host)
}
impl App {
    fn load(wait: bool) -> Self {
        let mut a = Self {
            home: true,
            ..Default::default()
        };
        a.sync.direct = wait;
        if let Ok(mode) = std::env::var("SIGNALMAST_SCREENSHOT") {
            if demo::MODES.contains(&mode.as_str()) {
                a.demo(mode);
                return a;
            }
        }
        let result = (|| -> anyhow::Result<()> {
            a.display = appearance::Display::read();
            a.local = appearance::Local::read();
            a.macros = macros::read();
            a.plugins.reload();
            if a.display.remember {
                a.previous = desktop::previous()
            }
            a.settings = catalog::Settings::read()?;
            a.vault = vault::Vault::new(a.settings.vault.clone().into());
            if wait || !catalog::remote(&a.settings.source) {
                a.reload()?
            } else {
                // A slow server must not delay the window.
                a.locked = true;
                a.fetch(None)
            }
            Ok(())
        })();
        if let Err(e) = result {
            a.locked = true;
            a.error = format!(
                "Could not load your sessions: {}. Check Settings, Storage and sharing. \
                 Nothing is saved until this is solved.",
                team::explain(&e)
            )
        }
        a
    }
    /// Work that does not depend on the layout: timers and results of other threads.
    fn tick(&mut self, ctx: &egui::Context) {
        self.watch_vault(ctx);
        self.hear_agent(ctx);
        self.sync.ctx.get_or_insert_with(|| ctx.clone());
        let calm = !self.modal() && !menu_open(ctx) && ctx.dragged_id().is_none();
        self.synced(calm);
        self.picked();
        self.found();
        // A refresh can change positions in the session list, so it waits for open dialogs.
        if !self.modal() {
            if self.capture.is_none() && !self.settings.source.is_empty() {
                ctx.request_repaint_after(Duration::from_secs(30));
                if self
                    .last
                    .is_some_and(|t| t.elapsed() >= Duration::from_secs(900))
                {
                    self.start_refresh(ctx)
                }
            }
            // Open menus and dragged sessions also hold a position.
            if !menu_open(ctx) && ctx.dragged_id().is_none() {
                self.refreshed(ctx)
            }
            if let Some(p) = self.queue.pop_front() {
                self.launch(p);
                ctx.request_repaint()
            }
        }
        // The other windows do this for their own tabs.
        let apart: Vec<_> = self.apart().iter().map(|&i| self.tabs[i].id).collect();
        for t in self.tabs.iter_mut().filter(|t| !t.goes_with(&apart)) {
            t.poll(ctx)
        }
        let locked = !self.vault.is_unlocked();
        for t in &mut self.tabs {
            let View::Files(b) = &mut t.term else {
                continue;
            };
            if locked && b.vault_locked() {
                t._key = None
            }
        }
        self.logins(|t| !t.goes_with(&apart))
    }
    /// Ask for the vault login of file browsers that reconnect, in the window that shows them.
    pub fn logins(&mut self, mine: impl Fn(&Tab) -> bool) {
        for i in 0..self.tabs.len() {
            let t = &mut self.tabs[i];
            if !mine(t) {
                continue;
            }
            let id = t.id;
            if let View::Files(b) = &mut t.term {
                if b.wants_login() {
                    self.reconnect(id)
                }
            }
        }
    }
    /// Lock the vault after 15 minutes without input in any window.
    fn watch_vault(&mut self, ctx: &egui::Context) {
        if self.vault.is_unlocked() {
            let idle = self.idle.get_or_insert_with(std::time::Instant::now);
            if idle.elapsed() >= Duration::from_secs(900) {
                self.vault.lock();
                self.session_secret = Default::default();
                self.prompt = false;
                self.item_password = Default::default();
                self.idle = None;
                self.notice = "Vault locked after 15 minutes".into()
            } else if ctx.input(|i| !i.events.is_empty()) {
                *idle = std::time::Instant::now()
            }
            ctx.request_repaint_after(Duration::from_secs(30));
        } else {
            self.idle = None
        }
    }
    /// Take the bell and new output of the tab in this window.
    fn ring(&mut self, ctx: &egui::Context, i: usize) {
        let View::Shell(term) = &mut self.tabs[i].term else {
            return;
        };
        term.take_activity();
        if term.take_bell() && !ctx.input(|i| i.focused) {
            attention(ctx)
        }
    }
    /// Mark new output in tabs that are not on screen.
    fn activity(&mut self, ctx: &egui::Context) {
        let front = self.front_id();
        let all = self.multi.is_some() && self.front().is_some_and(Tab::shell);
        let group = self.split_visible();
        for i in 0..self.tabs.len() {
            let t = &mut self.tabs[i];
            if t.window.is_some() {
                continue;
            }
            let View::Shell(term) = &mut t.term else {
                continue;
            };
            let news = term.take_activity();
            let bell = term.take_bell();
            let seen = Some(t.id) == front
                || all
                || group && self.split.as_ref().is_some_and(|s| s.ids.contains(&t.id));
            if seen {
                t.news = false
            } else if news || bell {
                t.news = true
            }
            if bell && !ctx.input(|i| i.focused) {
                attention(ctx)
            }
        }
    }
}
impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.check_asker();
        self.tick(ctx);
        self.screenshot(ctx);
        self.guard_close(ctx);
        if !self.modal() || self.asker.is_some() {
            self.keys(ctx)
        }
        let enabled = !self.modal();
        egui::TopBottomPanel::top("tools").show(ctx, |ui| {
            if !enabled {
                appearance::dim(ui)
            }
            self.menus(ui);
            self.toolbar(ui, ctx)
        });
        self.status(ctx);
        self.unsaved_bar(ctx);
        self.sidebar(ctx, enabled);
        let paper = workspace::paper(&ctx.style().visuals);
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(paper))
            .show(ctx, |ui| {
                if !enabled {
                    appearance::dim(ui)
                }
                ui.spacing_mut().item_spacing.y = 0.;
                self.multi_bar(ui);
                self.strip(ui);
                ui.spacing_mut().item_spacing.y = ctx.style().spacing.item_spacing.y;
                self.content(ui, frame, enabled)
            });
        self.typed();
        self.activity(ctx);
        if self.asker.is_none() {
            self.dialogs(ctx)
        }
        self.palette_window(ctx);
        self.tool_windows(ctx);
        if self.recovery {
            self.recover(ctx)
        }
        if !self.notice.is_empty() {
            self.toasts.push(std::mem::take(&mut self.notice), false)
        }
        if !self.error.is_empty() && !self.shows_errors() {
            self.toasts.push(std::mem::take(&mut self.error), true)
        }
        if cfg!(windows) || !matches!(self.front().map(|t| &t.term), Some(View::Desktop(_))) {
            self.toasts.show(ctx)
        }
        // After everything else is drawn, so it knows what overlaps.
        if let Some(d) = self.desktop() {
            d.cut(ctx)
        }
        // The other views report their changes. A native desktop on Linux has to be asked.
        let wait = if cfg!(windows) { 2000 } else { 500 };
        if self
            .tabs
            .iter()
            .any(|t| t.window.is_none() && matches!(t.term, View::Desktop(_)))
        {
            ctx.request_repaint_after(Duration::from_millis(wait))
        }
        ctx.input(|i| {
            let v = i.viewport();
            self.local.maximized = v.maximized.unwrap_or(self.local.maximized);
            let full = v.fullscreen.unwrap_or(false) || v.minimized.unwrap_or(false);
            if let (Some(r), false) = (v.inner_rect, self.local.maximized || full) {
                // The window size is stored without the zoom of the workspace.
                let zoom = i.pixels_per_point / v.native_pixels_per_point.unwrap_or(1.);
                self.local.width = r.width() * zoom;
                self.local.height = r.height() * zoom
            }
        });
        self.show_windows(ctx)
    }
    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.servers.stop_all();
        self.agent.hang_up();
        for i in self.apart() {
            self.keep_spot(i)
        }
        if self.capture.is_none() && self.local != appearance::Local::read() {
            // There is no window left to report a read-only folder.
            let _ = self.local.save();
        }
    }
}
