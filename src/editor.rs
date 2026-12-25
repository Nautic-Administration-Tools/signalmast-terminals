use crate::protocol::{self, Field, Kind, Profile};
use eframe::egui::{self, vec2, Align2, Color32, FontId, Id, Rect, RichText, Stroke, Ui};
use signalmast_plugins::Type;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

const CYAN: Color32 = Color32::from_rgb(86, 218, 207);
/// Width of the label column, so that all pages line up.
const LABEL: f32 = 104.;
const NAVY: Color32 = Color32::from_rgb(25, 35, 52);

fn accent(ui: &Ui) -> Color32 {
    if ui.visuals().dark_mode {
        CYAN
    } else {
        Color32::from_rgb(0, 93, 163)
    }
}

/// The session types in the order that people look for them.
const GROUPS: [(&str, &[Kind]); 5] = [
    (
        "Remote shell",
        &[Kind::Ssh, Kind::Mosh, Kind::Telnet, Kind::Rsh, Kind::Serial],
    ),
    ("Desktop", &[Kind::Rdp, Kind::Vnc, Kind::Xdmcp]),
    ("Files", &[Kind::Sftp, Kind::Ftp, Kind::AwsS3, Kind::File]),
    ("Local", &[Kind::Local, Kind::Wsl, Kind::Browser]),
    (
        "SSH tunnels",
        &[
            Kind::LocalForward,
            Kind::RemoteForward,
            Kind::DynamicForward,
        ],
    ),
];

fn about(kind: Kind) -> &'static str {
    use Kind::*;
    match kind {
        Ssh => "Encrypted terminal on a server",
        Mosh => "Terminal that survives roaming and bad networks",
        Telnet => "Unencrypted terminal for old devices",
        Rsh => "Unencrypted remote shell for old Unix systems",
        Serial => "Console on a COM port or USB adapter",
        Rdp => "Windows Remote Desktop",
        Vnc => "Screen sharing with a VNC server",
        Xdmcp => "Unix desktop with its login screen",
        Sftp => "Browse and transfer files over SSH",
        Ftp => "Browse and transfer files over FTP",
        AwsS3 => "Browse S3 buckets",
        File => "Open a folder in the file manager",
        Local => "Terminal on this computer",
        Wsl => "Linux terminal on this computer",
        Browser => "Open a web page in your browser",
        LocalForward => "Reach a remote service through a port on this computer",
        RemoteForward => "Let the server reach a service on your side",
        DynamicForward => "SOCKS proxy through the server",
        Plugin => "Session of a plugin",
    }
}

fn chip(ui: &mut Ui, p: &mut Profile, kind: Kind) {
    let short = match kind {
        Kind::LocalForward => "Local",
        Kind::RemoteForward => "Remote",
        Kind::DynamicForward => "SOCKS",
        Kind::AwsS3 => "S3",
        Kind::File => "Folder",
        Kind::Browser => "Web",
        kind => kind.label(),
    };
    if button(ui, kind, p.kind == kind, short, kind.label(), about(kind)) && p.kind != kind {
        p.kind = kind;
        p.port = 0;
        p.login.clear();
        p.plugin.clear();
    }
}
/// A type of session that a plugin adds.
fn plugin_chip(ui: &mut Ui, p: &mut Profile, t: &Type) {
    let active = p.kind == Kind::Plugin && p.plugin == t.key;
    let short: String = match t
        .name
        .char_indices()
        .nth(6)
        .filter(|_| t.name.chars().count() > 7)
    {
        Some((at, _)) => format!("{}…", t.name[..at].trim_end()),
        None => t.name.clone(),
    };
    let about = format!("{}\nFrom the plugin {}", t.name, t.key);
    if button(ui, Kind::Plugin, active, &short, &t.name, &about) && !active {
        p.kind = Kind::Plugin;
        // Stored with the session, because a login belongs to one port.
        p.port = t.port.unwrap_or(0);
        p.login.clear();
        p.plugin = t.key.clone();
    }
}
/// `short` is on the button, and `label` is its name for screen readers.
fn button(ui: &mut Ui, kind: Kind, active: bool, short: &str, label: &str, about: &str) -> bool {
    let dark = ui.visuals().dark_mode;
    let (r, response) = ui.allocate_exact_size(vec2(46., 46.), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, active, label)
    });
    let clicked = response.clicked();
    let fill = match (active, response.hovered() || response.has_focus(), dark) {
        (true, _, true) => Color32::from_rgb(32, 66, 79),
        (true, _, false) => Color32::from_rgb(218, 237, 254),
        (false, true, true) => Color32::from_rgb(43, 60, 82),
        (false, true, false) => Color32::from_rgb(234, 243, 250),
        _ => Color32::TRANSPARENT,
    };
    let painter = ui.painter();
    painter.rect_filled(r, 5, fill);
    if active {
        painter.rect_stroke(
            r,
            5,
            Stroke::new(1.5_f32, accent(ui)),
            egui::StrokeKind::Inside,
        );
    }
    crate::icons::kind(painter, r.center_top() + vec2(0., 16.), kind, dark);
    painter.text(
        r.center_bottom() - vec2(0., 9.),
        Align2::CENTER_CENTER,
        short,
        FontId::proportional(11.),
        if active {
            accent(ui)
        } else {
            ui.visuals().text_color()
        },
    );
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(about);
    clicked
}

fn protocols(ui: &mut Ui, p: &mut Profile, types: &[Type]) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(9., 5.);
        for (title, kinds) in GROUPS {
            // A fixed size keeps a group together when the row wraps.
            let size = vec2(kinds.len() as f32 * 47. - 1., 63.);
            ui.allocate_ui_with_layout(size, egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_min_size(size);
                ui.spacing_mut().item_spacing = vec2(1., 1.);
                ui.label(RichText::new(title).size(11.).weak());
                ui.horizontal(|ui| {
                    for &kind in kinds {
                        chip(ui, p, kind);
                    }
                });
            });
        }
        // A long list wraps by itself, so every type is a group of its own.
        for (i, t) in types.iter().enumerate() {
            let size = vec2(46., 63.);
            ui.allocate_ui_with_layout(size, egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_min_size(size);
                ui.spacing_mut().item_spacing = vec2(1., 1.);
                ui.label(
                    RichText::new(if i == 0 { "Plugins" } else { "" })
                        .size(11.)
                        .weak(),
                );
                plugin_chip(ui, p, t)
            });
        }
    });
}

fn route(ui: &mut Ui, p: &Profile) {
    let display = |s: &str, hint: &str| {
        if s.trim().is_empty() {
            hint.to_owned()
        } else {
            s.chars().take(22).collect()
        }
    };
    let port = |n: u16| {
        if n == 0 {
            "?".to_string()
        } else {
            n.to_string()
        }
    };
    let remote = p.kind == Kind::RemoteForward;
    let dynamic = p.kind == Kind::DynamicForward;
    let nodes = [
        (
            if remote {
                "Remote listener"
            } else {
                "Local listener"
            },
            format!("127.0.0.1:{}", port(p.bind_port)),
        ),
        (
            if remote { "SSH client" } else { "SSH server" },
            if remote {
                "This computer".into()
            } else {
                format!(
                    "{}:{}",
                    display(&p.host, "host"),
                    if p.port == 0 { 22 } else { p.port }
                )
            },
        ),
        (
            if dynamic { "SOCKS5" } else { "Destination" },
            if dynamic {
                "Chosen by client".into()
            } else {
                format!(
                    "{}:{}",
                    display(&p.target_host, "target"),
                    port(p.target_port)
                )
            },
        ),
    ];
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 51.), egui::Sense::hover());
    let w = (r.width() - 56.) / 3.;
    for (i, (label, value)) in nodes.iter().enumerate() {
        let node = Rect::from_min_size(r.min + vec2(i as f32 * (w + 28.), 0.), vec2(w, 51.));
        let painter = ui.painter().with_clip_rect(node.intersect(ui.clip_rect()));
        painter.rect_filled(
            node,
            5,
            if ui.visuals().dark_mode {
                NAVY
            } else {
                Color32::from_rgb(232, 243, 255)
            },
        );
        painter.text(
            node.center_top() + vec2(0., 14.),
            Align2::CENTER_CENTER,
            *label,
            FontId::proportional(12.),
            accent(ui),
        );
        painter.text(
            node.center_bottom() - vec2(0., 15.),
            Align2::CENTER_CENTER,
            value,
            FontId::monospace(12.),
            ui.visuals().text_color(),
        );
        if i < 2 {
            ui.painter().arrow(
                node.right_center() + vec2(5., 0.),
                vec2(18., 0.),
                Stroke::new(1.6_f32, accent(ui)),
            );
        }
    }
}

type Problems = [(Field, String)];

/// Explain what is wrong right under a field. An empty field only shows its hint.
fn problem(ui: &mut Ui, problems: &Problems, field: Field, value: &str) {
    if value.trim().is_empty() {
        return;
    }
    if let Some((_, message)) = problems.iter().find(|(f, _)| *f == field) {
        ui.label(
            RichText::new(message)
                .size(12.)
                .color(if ui.visuals().dark_mode {
                    Color32::from_rgb(255, 138, 128)
                } else {
                    Color32::from_rgb(190, 30, 30)
                }),
        );
    }
}

fn row(ui: &mut Ui, label: &str, body: impl FnOnce(&mut Ui)) {
    ui.label(label);
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.;
        body(ui)
    });
    ui.end_row();
}

fn text(ui: &mut Ui, value: &mut String, width: f32, hint: &str, name: &str) -> egui::Response {
    let response = ui.add(
        egui::TextEdit::singleline(value)
            .desired_width(width)
            .hint_text(hint),
    );
    let content = value.clone();
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::WidgetType::TextEdit, true, name);
        info.current_text_value = Some(content.clone());
        info
    });
    response
}

/// Zero selects the default, which the field shows.
fn port(ui: &mut Ui, label: &str, value: &mut u16, default: u16) {
    let name = ui.label(label).id;
    let mut actual = if *value == 0 { default } else { *value };
    if ui
        .add(
            egui::DragValue::new(&mut actual)
                .range(0..=u16::MAX)
                .speed(1),
        )
        .labelled_by(name)
        .changed()
    {
        *value = if actual == default { 0 } else { actual };
    }
}

/// Run slow work once on another thread. Returns None until it has an answer.
fn lookup<T: Clone + Send + 'static>(
    ui: &Ui,
    key: impl std::hash::Hash,
    reload: bool,
    run: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let id = Id::new("session_lookup").with(key);
    let slot = ui.data(|d| d.get_temp::<Arc<Mutex<Option<T>>>>(id));
    if let Some(slot) = slot.filter(|_| !reload) {
        return slot.lock().ok()?.clone();
    }
    let slot = Arc::new(Mutex::new(None));
    ui.data_mut(|d| d.insert_temp(id, slot.clone()));
    let ctx = ui.ctx().clone();
    std::thread::spawn(move || {
        let answer = run();
        if let Ok(mut slot) = slot.lock() {
            *slot = Some(answer);
        }
        ctx.request_repaint_after(Duration::from_millis(20));
    });
    None
}

/// Values found on this computer, or why there are none.
type Choices = Result<Vec<(String, String)>, String>;

/// A list beside a text field. Returns true when the user wants to search again.
fn picker(ui: &mut Ui, id: &str, value: &mut String, choices: &Option<Choices>) -> bool {
    let title = match choices {
        None => "Searching…".to_owned(),
        Some(Err(_)) => "None found".into(),
        Some(Ok(list)) if list.is_empty() => "None found".into(),
        Some(Ok(list)) => list
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(value.trim()))
            .map_or(format!("{} found", list.len()), |(name, about)| {
                if about.is_empty() {
                    name.clone()
                } else {
                    about.clone()
                }
            }),
    };
    let mut again = false;
    egui::ComboBox::from_id_salt(id)
        .width(210.)
        .selected_text(title)
        .truncate()
        .show_ui(ui, |ui| {
            match choices {
                None => {
                    ui.weak("Searching…");
                }
                Some(Err(e)) => {
                    ui.label(e);
                }
                Some(Ok(list)) => {
                    for (name, about) in list {
                        ui.selectable_value(value, name.clone(), format!("{name}   {about}"));
                    }
                }
            }
            ui.separator();
            if ui.button("Search again").clicked() {
                again = true;
                ui.close_menu();
            }
        });
    again
}

#[derive(Debug, Default, PartialEq)]
struct Address {
    kind: Option<Kind>,
    user: String,
    host: String,
    port: u16,
}

/// Split `ssh://user@host:port`, `user@host:port`, `user@host` or `host:port`.
/// Returns None for plain names and for anything that is not clearly an address.
fn split_address(value: &str) -> Option<Address> {
    let value = value.trim();
    let (kind, rest) = match value.split_once("://") {
        None => (None, value),
        Some((scheme, rest)) => {
            let kind = match scheme.to_ascii_lowercase().as_str() {
                "ssh" => Kind::Ssh,
                "sftp" => Kind::Sftp,
                "telnet" => Kind::Telnet,
                "rdp" => Kind::Rdp,
                "vnc" => Kind::Vnc,
                "ftp" => Kind::Ftp,
                "mosh" => Kind::Mosh,
                _ => return None,
            };
            (Some(kind), rest.split(['/', '?', '#']).next()?)
        }
    };
    let (user, address) = rest.rsplit_once('@').unwrap_or(("", rest));
    // A password in the address must not end up in the profile.
    let user = user.split(':').next()?;
    let (host, port) = if let Some(end) = address.strip_prefix('[').and_then(|s| s.find(']')) {
        let port = &address[end + 2..];
        (&address[..end + 2], port.strip_prefix(':').unwrap_or(port))
    } else if address.matches(':').count() == 1 {
        address.split_once(':')?
    } else {
        (address, "")
    };
    let port = if port.is_empty() {
        0
    } else {
        port.parse().ok().filter(|&n| n > 0)?
    };
    if kind.is_none() && user.is_empty() && port == 0 {
        return None;
    }
    let found = Address {
        kind,
        user: user.into(),
        host: host.into(),
        port,
    };
    let test = Profile {
        host: found.host.clone(),
        user: found.user.clone(),
        ..Default::default()
    };
    protocol::validate(&test).is_ok().then_some(found)
}

fn apply_address(p: &mut Profile, found: Address) {
    if let Some(kind) = found.kind {
        // ssh:// also describes the server of a tunnel or an SFTP session.
        if kind != p.kind && !(kind == Kind::Ssh && p.kind.ssh()) {
            p.kind = kind;
            p.port = 0;
            p.login.clear();
        }
    }
    p.host = found.host;
    if !found.user.is_empty() {
        p.user = found.user;
    }
    if found.port != 0 {
        p.port = if found.port == p.default_port() {
            0
        } else {
            found.port
        };
    }
}

/// A name for sessions that the user does not name.
fn suggestion(p: &Profile) -> String {
    let host = p.host.trim();
    let target = p.target_host.trim();
    if p.kind == Kind::DynamicForward && !host.is_empty() {
        return format!("SOCKS via {host}");
    }
    if p.kind.tunnel() && !host.is_empty() && !target.is_empty() {
        return format!("{target}:{} via {host}", p.target_port).replace('/', "∕");
    }
    let name = match p.kind {
        Kind::Local => protocol::shell_label(&p.shell),
        Kind::Wsl if host.is_empty() => "WSL",
        Kind::AwsS3 if host.is_empty() => "S3",
        Kind::AwsS3 => host.strip_prefix("s3://").unwrap_or(host),
        Kind::Browser => {
            let address = host.split_once("://").map_or(host, |(_, rest)| rest);
            address.split(['/', '?', '#']).next().unwrap_or("")
        }
        Kind::File => host
            .trim_end_matches(['/', '\\'])
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(""),
        Kind::Plugin if host.is_empty() => p.plugin.rsplit('/').next().unwrap_or(""),
        Kind::Plugin => host,
        _ => host.trim_matches(['[', ']']),
    };
    if p.kind == Kind::Local && p.shell.is_empty() {
        "Shell".into()
    } else {
        name.trim_end_matches('/').replace('/', "∕")
    }
}

/// What the editor remembers between frames. Nothing here is saved.
#[derive(Clone, Default)]
struct Draft {
    pass: u64,
    /// The profile name that `folder` and `name` belong to.
    full: String,
    folder: String,
    name: String,
}

impl Draft {
    fn open(p: &Profile) -> Self {
        let (folder, name) = p.name.rsplit_once('/').unwrap_or(("", &p.name));
        Self {
            pass: 0,
            full: p.name.clone(),
            folder: folder.into(),
            // An automatic name keeps following the host.
            name: if name == suggestion(p) { "" } else { name }.into(),
        }
    }
    fn full_name(&self, p: &Profile) -> String {
        let folder = self
            .folder
            .split(['/', '\\'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("/");
        let name = match self.name.trim() {
            "" => suggestion(p),
            name => name.replace('/', "∕"),
        };
        match (folder.is_empty(), name.is_empty()) {
            (true, _) => name,
            (false, true) => format!("{folder}/{}", p.kind.label()),
            (false, false) => format!("{folder}/{name}"),
        }
    }
}

fn login(
    ui: &mut Ui,
    p: &mut Profile,
    vault: &crate::vault::Vault,
    manager: &mut bool,
    prompt: &mut bool,
    plugin: Option<&Type>,
) {
    let saved = crate::auth::supports(p.kind) && plugin.is_none_or(|t| t.login);
    if p.login.is_empty() || !saved {
        text(ui, &mut p.user, 150., "Optional", "Username");
    }
    if !saved {
        return;
    }
    egui::ComboBox::from_id_salt("credential_selector")
        .width(150.)
        .selected_text(if p.login.is_empty() {
            "Saved login…"
        } else {
            &p.login
        })
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut p.login, String::new(), "No saved login");
            if vault.is_unlocked() {
                let choices = vault.choices(p);
                if choices.is_empty() {
                    ui.weak("No logins fit this session.");
                }
                for (name, description) in choices {
                    ui.selectable_value(
                        &mut p.login,
                        name.clone(),
                        format!("{name}    {description}"),
                    );
                }
            } else if ui.button("Unlock vault…").clicked() {
                *manager = true;
                ui.close_menu()
            }
            if ui.button("Manage credentials…").clicked() {
                *manager = true;
                ui.close_menu()
            }
        })
        .response
        .on_hover_text("Reuse a username, password or key from the encrypted vault");
    if p.login.is_empty()
        && ui
            .button(if p.kind == Kind::AwsS3 {
                "Connect with secret key…"
            } else if p.identity.is_empty() || !(p.kind.ssh() || p.kind == Kind::Mosh) {
                "Connect with password…"
            } else {
                "Connect with key passphrase…"
            })
            .on_hover_text("Enter it now, then connect")
            .clicked()
    {
        *prompt = true
    }
}

fn address(ui: &mut Ui, p: &mut Profile, focus: bool, plugin: Option<&Type>) {
    use Kind::*;
    if let Some(t) = plugin {
        if t.address.is_none() && t.port.is_none() {
            // It connects to one place, or asks by itself.
            return;
        }
    }
    let named = plugin.and_then(|t| t.address.as_deref());
    let (label, hint) = match p.kind {
        Plugin => (named.unwrap_or("Address"), ""),
        Wsl => ("Distribution", "Default distribution"),
        Browser => ("Address", "https://example.org"),
        File => ("Folder path", "Absolute folder path"),
        Serial if cfg!(windows) => ("Port", "COM3"),
        Serial => ("Port", "/dev/ttyUSB0"),
        AwsS3 => ("Bucket", "All buckets, or s3://bucket/prefix"),
        kind if kind.tunnel() => ("SSH server", "Hostname or IP address"),
        _ => ("Host", "Hostname or IP address"),
    };
    let listed = matches!(p.kind, Wsl | Serial);
    let problems = protocol::problems(p);
    row(ui, label, |ui| {
        ui.horizontal(|ui| {
            if let (Some(t), None) = (plugin, named) {
                debug_assert!(t.port.is_some());
                return port(ui, "Port", &mut p.port, 0);
            }
            let width = match p.kind {
                _ if listed => 150.,
                Browser | File | AwsS3 => 420.,
                _ => 300.,
            };
            let field = text(ui, &mut p.host, width, hint, label);
            if focus && p.host.is_empty() {
                field.request_focus();
            }
            let network = p.default_port() > 0;
            let pasted = field.has_focus()
                && ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Paste(_))));
            if network && (field.lost_focus() || (field.changed() && pasted)) {
                if let Some(found) = split_address(&p.host) {
                    apply_address(p, found);
                }
            }
            match p.kind {
                Wsl => {
                    let id = "wsl_reload";
                    let reload = ui.data_mut(|d| d.remove_temp::<bool>(id.into())).is_some();
                    let found: Option<Choices> = lookup(ui, "wsl", reload, || {
                        protocol::wsl_distributions()
                            .map(|names| names.into_iter().map(|n| (n, String::new())).collect())
                            .map_err(|e| format!("{e:#}"))
                    });
                    if picker(ui, "wsl", &mut p.host, &found) {
                        ui.data_mut(|d| d.insert_temp(id.into(), true));
                    }
                }
                Serial => {
                    let id = "serial_reload";
                    let reload =
                        ui.data_mut(|d| d.remove_temp::<bool>(id.into())).is_some() || focus;
                    let found: Option<Choices> =
                        lookup(ui, "serial", reload, || Ok(crate::serial::ports()));
                    if picker(ui, "serial", &mut p.host, &found) {
                        ui.data_mut(|d| d.insert_temp(id.into(), true));
                    }
                }
                Rsh => {}
                Plugin => {
                    if plugin.is_some_and(|t| t.port.is_some()) {
                        port(ui, "Port", &mut p.port, 0)
                    }
                }
                _ if network => {
                    let usual = p.default_port();
                    port(ui, "Port", &mut p.port, usual)
                }
                _ => {}
            }
        });
        problem(ui, &problems, Field::Host, &p.host);
    });
}

fn basic(
    ui: &mut Ui,
    p: &mut Profile,
    draft: &mut Draft,
    focus: bool,
    vault: &crate::vault::Vault,
    manager: &mut bool,
    prompt: &mut bool,
    plugin: Option<&Type>,
) {
    use Kind::*;
    egui::Grid::new("session_basic")
        .num_columns(2)
        .min_col_width(LABEL)
        .spacing(vec2(10., 7.))
        .show(ui, |ui| {
            if p.kind == Local {
                let shells = lookup(ui, "shells", false, protocol::shells);
                row(ui, "Shell", |ui| {
                    egui::ComboBox::from_id_salt("shell")
                        .width(210.)
                        .selected_text(protocol::shell_label(&p.shell))
                        .show_ui(ui, |ui| match shells {
                            None => {
                                ui.weak("Searching…");
                            }
                            Some(shells) => {
                                for name in shells {
                                    ui.selectable_value(
                                        &mut p.shell,
                                        name.to_owned(),
                                        protocol::shell_label(name),
                                    );
                                }
                            }
                        });
                });
            } else {
                address(ui, p, focus, plugin);
            }
            if p.kind == Serial {
                row(ui, "Speed", |ui| {
                    let mut baud = if p.baud == 0 { 115_200 } else { p.baud };
                    egui::ComboBox::from_id_salt("baud")
                        .width(110.)
                        .selected_text(format!("{baud} baud"))
                        .show_ui(ui, |ui| {
                            for speed in [
                                1200, 2400, 4800, 9600, 19_200, 38_400, 57_600, 115_200, 230_400,
                                460_800, 921_600,
                            ] {
                                ui.selectable_value(&mut baud, speed, speed.to_string());
                            }
                            ui.horizontal(|ui| {
                                ui.label("Other");
                                ui.add(egui::DragValue::new(&mut baud).range(1..=4_000_000));
                            });
                        });
                    p.baud = if baud == 115_200 { 0 } else { baud };
                });
            }
            // After the address, because a pasted address can change it.
            let problems = protocol::problems(p);
            let plugin_user = plugin.is_some_and(|t| t.user || t.login);
            if p.kind.ssh()
                || matches!(p.kind, Rdp | Vnc | Ftp | Telnet | Rsh | Mosh | Wsl | AwsS3)
                || plugin_user
            {
                let label = if p.kind == AwsS3 {
                    "Access key"
                } else {
                    "Username"
                };
                row(ui, label, |ui| {
                    ui.horizontal(|ui| login(ui, p, vault, manager, prompt, plugin));
                    problem(ui, &problems, Field::User, &p.user);
                });
            }
            if p.kind.tunnel() {
                let remote = p.kind == RemoteForward;
                row(ui, "Listen on", |ui| {
                    ui.horizontal(|ui| {
                        port(
                            ui,
                            if remote {
                                "Server port"
                            } else {
                                "Port on this computer"
                            },
                            &mut p.bind_port,
                            0,
                        )
                    });
                });
                if p.kind != DynamicForward {
                    row(ui, "Destination", |ui| {
                        ui.horizontal(|ui| {
                            text(
                                ui,
                                &mut p.target_host,
                                220.,
                                if remote {
                                    "Host seen from this computer"
                                } else {
                                    "Host seen from the server"
                                },
                                "Destination",
                            );
                            port(ui, "Port", &mut p.target_port, 0);
                        });
                        problem(ui, &problems, Field::Target, &p.target_host);
                    });
                }
            }
            row(ui, "Name", |ui| {
                ui.horizontal(|ui| {
                    let hint = match suggestion(p) {
                        s if s.is_empty() => "Uses the address".to_owned(),
                        s => s,
                    };
                    text(ui, &mut draft.name, 200., &hint, "Name");
                    ui.label("Folder");
                    text(
                        ui,
                        &mut draft.folder,
                        200.,
                        "Optional, e.g. Work/Databases",
                        "Folder",
                    );
                });
            });
        });
    if p.kind.tunnel() {
        ui.add_space(4.);
        route(ui, p);
    }
}

fn group(ui: &mut Ui, title: &str, body: impl FnOnce(&mut Ui)) {
    ui.vertical(|ui| {
        ui.label(RichText::new(title).strong().color(accent(ui)));
        body(ui);
    });
}

fn key_file(ui: &mut Ui, p: &mut Profile, problems: &Problems, opened: bool) {
    row(ui, "Private key", |ui| {
        ui.horizontal(|ui| {
            text(
                ui,
                &mut p.identity,
                360.,
                "Optional. Uses your SSH agent and default keys",
                "Private key",
            );
            type Slot = Arc<Mutex<Option<Option<String>>>>;
            let id = Id::new("session_key_file");
            if opened {
                // A dialog from an earlier session must not change this one.
                ui.data_mut(|d| d.remove::<Slot>(id));
            }
            let open: Option<Slot> = ui.data(|d| d.get_temp(id));
            let answer = open.as_ref().and_then(|slot| slot.lock().ok()?.take());
            if let Some(answer) = answer {
                ui.data_mut(|d| d.remove::<Slot>(id));
                if let Some(path) = answer {
                    p.identity = path;
                }
            } else if ui
                .add_enabled(open.is_none(), egui::Button::new("Browse…"))
                .clicked()
            {
                let mut dialog = rfd::AsyncFileDialog::new().set_title("Select a private key");
                if let Some(folder) = crate::import::ssh_config_path()
                    .ok()
                    .and_then(|path| path.parent().map(|p| p.to_owned()))
                {
                    dialog = dialog.set_directory(folder);
                }
                // The dialog must be created on this thread, but it can be awaited elsewhere.
                let choice = dialog.pick_file();
                let slot = Slot::default();
                ui.data_mut(|d| d.insert_temp(id, slot.clone()));
                let ctx = ui.ctx().clone();
                std::thread::spawn(move || {
                    let path = crate::block_on::block_on(choice)
                        .map(|f| f.path().to_string_lossy().into_owned());
                    if let Ok(mut slot) = slot.lock() {
                        *slot = Some(path);
                    }
                    crate::wake::main(&ctx);
                });
            }
        });
        problem(ui, problems, Field::Identity, &p.identity);
        if p.identity.trim().to_ascii_lowercase().ends_with(".ppk") {
            ui.label(
                RichText::new(
                    "OpenSSH cannot read .ppk files. In PuTTYgen, choose Conversions, Export OpenSSH key.",
                )
                .size(12.)
                .color(ui.visuals().warn_fg_color),
            );
        }
        if !p.identity.trim().is_empty() || p.identities_only {
            ui.checkbox(&mut p.identities_only, "Use only this key")
                .on_hover_text("Helps when a server rejects you after too many attempts");
        }
    });
}

fn startup(ui: &mut Ui, p: &mut Profile, problems: &Problems) {
    row(ui, "Run at login", |ui| {
        text(
            ui,
            &mut p.startup,
            360.,
            if p.kind == Kind::Rsh {
                "Optional command. Empty opens a login shell"
            } else {
                "Optional command, e.g. cd /srv && tmux attach"
            },
            "Run at login",
        );
        problem(ui, problems, Field::Startup, &p.startup);
        if p.kind != Kind::Rsh && !p.startup.trim().is_empty() {
            ui.checkbox(
                &mut p.startup_exit,
                "Close the session when the command ends",
            );
        }
    });
}

fn desktop(ui: &mut Ui, p: &mut Profile, problems: &Problems) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 28.;
        group(ui, "Share with the server", |ui| {
            ui.checkbox(&mut p.rdp_clipboard, "Clipboard");
            ui.checkbox(
                &mut p.rdp_drives,
                if cfg!(windows) {
                    "Local drives"
                } else {
                    "Home folder"
                },
            )
            .on_hover_text("The server can read and change these files during the session");
            ui.checkbox(&mut p.rdp_printers, "Printers");
            ui.checkbox(&mut p.rdp_smartcards, "Smart cards");
            ui.checkbox(&mut p.rdp_ports, "Serial and parallel ports");
            ui.checkbox(&mut p.rdp_audio, "Play sound here");
            ui.checkbox(&mut p.rdp_microphone, "Microphone");
        });
        group(ui, "Connection", |ui| {
            ui.checkbox(&mut p.rdp_admin, "Administrative session");
            ui.checkbox(&mut p.rdp_simple, "Slow connection")
                .on_hover_text("Leave out wallpaper, animation and window contents while dragging");
            ui.checkbox(&mut p.rdp_local_keys, "Keep Windows shortcuts here")
                .on_hover_text("Alt+Tab, the Windows key and similar keys work on this computer");
            ui.label("Start a program");
            text(
                ui,
                &mut p.rdp_program,
                210.,
                "Optional, instead of the desktop",
                "Program to start",
            )
            .on_hover_text("The server must allow this");
            text(
                ui,
                &mut p.rdp_folder,
                210.,
                "Optional folder on the server",
                "Program folder",
            );
            ui.label("Remote Desktop Gateway");
            text(
                ui,
                &mut p.rdp_gateway,
                210.,
                "Optional gateway host",
                "Remote Desktop Gateway",
            );
            problem(ui, problems, Field::Gateway, &p.rdp_gateway);
            if !p.rdp_gateway.trim().is_empty() {
                ui.weak("Windows asks for the gateway login.");
            }
        });
        group(ui, "Display", |ui| {
            ui.checkbox(&mut p.fullscreen, "Start in full screen");
            ui.checkbox(&mut p.rdp_all_monitors, "Use all monitors in full screen");
            let colors = |n: u8| match n {
                15 | 16 | 24 => format!("{n}-bit color"),
                _ => "32-bit color".to_owned(),
            };
            egui::ComboBox::from_id_salt("colors")
                .selected_text(colors(p.rdp_colors))
                .show_ui(ui, |ui| {
                    for n in [0, 24, 16, 15] {
                        ui.selectable_value(&mut p.rdp_colors, n, colors(n));
                    }
                });
            ui.add_enabled_ui(!p.fullscreen && !p.rdp_all_monitors, |ui| {
                let mut size = (p.rdp_width, p.rdp_height);
                let label = match size {
                    (0, 0) => "Follows the tab".to_owned(),
                    (w, h) => format!("{w} × {h}"),
                };
                egui::ComboBox::from_id_salt("resolution")
                    .selected_text(label)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut size, (0, 0), "Follows the tab");
                        for (w, h) in [
                            (1024, 768),
                            (1280, 720),
                            (1366, 768),
                            (1600, 900),
                            (1920, 1080),
                            (2560, 1440),
                            (3840, 2160),
                        ] {
                            ui.selectable_value(&mut size, (w, h), format!("{w} × {h}"));
                        }
                        ui.horizontal(|ui| {
                            ui.add(egui::DragValue::new(&mut size.0).range(0..=8192));
                            ui.label("×");
                            ui.add(egui::DragValue::new(&mut size.1).range(0..=8192));
                        });
                    });
                (p.rdp_width, p.rdp_height) = size;
            });
            problem(ui, problems, Field::Display, "set");
        });
    });
}

fn serial_settings(ui: &mut Ui, p: &mut Profile) {
    ui.horizontal_wrapped(|ui| {
        let mut data = if p.serial_data_bits == 0 {
            8
        } else {
            p.serial_data_bits
        };
        let name = ui.label("Data bits").id;
        if ui
            .add(egui::DragValue::new(&mut data).range(5..=8))
            .labelled_by(name)
            .changed()
        {
            p.serial_data_bits = data;
        }
        let mut stop = p.serial_stop_bits.max(1);
        let name = ui.label("Stop bits").id;
        if ui
            .add(egui::DragValue::new(&mut stop).range(1..=2))
            .labelled_by(name)
            .changed()
        {
            p.serial_stop_bits = stop;
        }
        for (label, value, choices) in [
            (
                "Parity",
                &mut p.serial_parity,
                [("", "None"), ("even", "Even"), ("odd", "Odd")],
            ),
            (
                "Flow control",
                &mut p.serial_flow,
                [("", "None"), ("hard", "RTS/CTS"), ("soft", "XON/XOFF")],
            ),
        ] {
            ui.label(label);
            let text = choices
                .iter()
                .find(|(k, _)| *k == value.as_str())
                .map_or("None", |(_, t)| *t);
            egui::ComboBox::from_id_salt(label)
                .selected_text(text)
                .show_ui(ui, |ui| {
                    for (key, title) in choices {
                        ui.selectable_value(value, key.into(), title);
                    }
                });
        }
    });
    ui.weak("Most devices use 8 data bits, 1 stop bit, no parity and no flow control.");
}

fn options(ui: &mut Ui, p: &mut Profile, opened: bool) {
    let problems = protocol::problems(p);
    let grid = || {
        egui::Grid::new("session_options")
            .num_columns(2)
            .min_col_width(LABEL)
            .spacing(vec2(10., 7.))
    };
    match p.kind {
        Kind::Rdp => desktop(ui, p, &problems),
        Kind::Serial => serial_settings(ui, p),
        Kind::Vnc => {
            ui.checkbox(&mut p.vnc_view_only, "View only")
                .on_hover_text("Watch the screen without sending keys or mouse clicks");
        }
        Kind::Ftp => {
            const CHOICES: [&str; 3] = [
                "None",
                "TLS, explicit (usual, port 21)",
                "TLS, implicit (port 990)",
            ];
            let old = match (p.ftp_implicit, p.ftp_tls) {
                (true, _) => 2,
                (false, true) => 1,
                _ => 0,
            };
            let mut new = old;
            grid().show(ui, |ui| {
                row(ui, "Encryption", |ui| {
                    egui::ComboBox::from_id_salt("FTP encryption")
                        .width(260.)
                        .selected_text(CHOICES[old])
                        .show_ui(ui, |ui| {
                            for (i, text) in CHOICES.iter().enumerate() {
                                ui.selectable_value(&mut new, i, *text);
                            }
                        });
                });
            });
            if new != old {
                (p.ftp_tls, p.ftp_implicit) = (new > 0, new == 2);
                // Follow the usual port, but keep a port of the user.
                if matches!(p.port, 21 | crate::ftp::IMPLICIT_PORT) {
                    p.port = 0
                }
            }
            if new == 0 {
                ui.weak(
                    "Without encryption, others on the network can read your password and files.",
                );
            }
        }
        Kind::AwsS3 => {
            grid().show(ui, |ui| {
                row(ui, "Region", |ui| {
                    text(ui, &mut p.s3_region, 210., "e.g. eu-west-1", "Region");
                    problem(ui, &problems, Field::Region, &p.s3_region);
                });
                row(ui, "Endpoint", |ui| {
                    text(
                        ui,
                        &mut p.s3_endpoint,
                        360.,
                        "Amazon S3, or https:// address of a compatible service",
                        "Endpoint",
                    );
                    problem(ui, &problems, Field::Endpoint, &p.s3_endpoint);
                });
            });
        }
        Kind::Rsh => {
            grid().show(ui, |ui| startup(ui, p, &problems));
        }
        Kind::Mosh => {
            grid().show(ui, |ui| {
                key_file(ui, p, &problems, opened);
                startup(ui, p, &problems);
            });
        }
        _ => {
            grid().show(ui, |ui| {
                key_file(ui, p, &problems, opened);
                if p.kind == Kind::Ssh {
                    startup(ui, p, &problems);
                }
                row(ui, "Options", |ui| {
                    ui.horizontal(|ui| {
                        if p.kind == Kind::Ssh {
                            ui.checkbox(&mut p.agent, "Forward SSH agent").on_hover_text(
                                "The server can use your keys during the session. Only for servers you trust.",
                            );
                            ui.checkbox(&mut p.x11, "Forward X11")
                                .on_hover_text("Show graphical programs of the server on this computer. Programs in the same session can see each other's windows and keys, so use it with servers you trust.");
                        }
                        ui.checkbox(&mut p.compression, "Compression")
                            .on_hover_text("Helps on slow connections only");
                    });
                });
            });
        }
    }
}

fn network(ui: &mut Ui, p: &mut Profile) {
    let problems = protocol::problems(p);
    egui::Grid::new("session_network")
        .num_columns(2)
        .min_col_width(LABEL)
        .spacing(vec2(10., 7.))
        .show(ui, |ui| {
            row(ui, "Jump host", |ui| {
                text(
                    ui,
                    &mut p.jump,
                    360.,
                    "Optional [user@]host[:port], separate several with commas",
                    "Jump host",
                );
                problem(ui, &problems, Field::Jump, &p.jump);
            });
            if p.kind == Kind::Mosh {
                row(ui, "UDP port", |ui| {
                    text(
                        ui,
                        &mut p.mosh_port,
                        210.,
                        "Automatic, 60000 to 61000",
                        "UDP port",
                    )
                    .on_hover_text(
                        "One port or a range such as 60000:60010, when a firewall allows only those",
                    );
                    problem(ui, &problems, Field::UdpPort, &p.mosh_port);
                });
            }
            for (label, value, default) in [
                (
                    "Keepalive",
                    &mut p.keepalive,
                    format!("Default: every {} s", protocol::DEFAULT_KEEPALIVE),
                ),
                (
                    "Connect timeout",
                    &mut p.connect_timeout,
                    "Default of OpenSSH".into(),
                ),
            ] {
                row(ui, label, |ui| {
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(value).suffix(" s"));
                        if *value == 0 {
                            ui.weak(default);
                        }
                    });
                });
            }
            row(ui, "Protocol", |ui| {
                ui.checkbox(&mut p.ipv4_only, "Use IPv4 only");
            });
        });
}

fn details(ui: &mut Ui, p: &mut Profile, terminal: bool, saved: bool) {
    egui::Grid::new("session_details")
        .num_columns(2)
        .min_col_width(LABEL)
        .spacing(vec2(10., 7.))
        .show(ui, |ui| {
            if terminal {
                row(ui, "Text size", |ui| {
                    ui.horizontal(|ui| {
                        let mut size = if p.terminal_font > 0. {
                            p.terminal_font
                        } else {
                            14.
                        };
                        if ui
                            .add(
                                egui::DragValue::new(&mut size)
                                    .range(8.0..=36.0)
                                    .suffix(" pt"),
                            )
                            .changed()
                        {
                            p.terminal_font = size;
                        }
                        if p.terminal_font == 0. {
                            ui.weak("Same as Settings");
                        } else if ui.small_button("Reset").clicked() {
                            p.terminal_font = 0.;
                        }
                    });
                });
            }
            row(ui, "Color", |ui| {
                ui.horizontal(|ui| {
                    let mut rgb = p
                        .color
                        .strip_prefix('#')
                        .filter(|s| s.len() == 6)
                        .and_then(|s| u32::from_str_radix(s, 16).ok())
                        .map(|n| [(n >> 16) as u8, (n >> 8) as u8, n as u8])
                        .unwrap_or([30, 130, 200]);
                    if ui.color_edit_button_srgb(&mut rgb).changed() {
                        p.color = format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]);
                    }
                    if p.color.is_empty() {
                        ui.weak("No marker");
                    } else {
                        ui.monospace(&p.color);
                        if ui.small_button("Reset").clicked() {
                            p.color.clear();
                        }
                    }
                });
            });
            row(ui, "Notes", |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut p.notes)
                        .desired_width(420.)
                        .desired_rows(2)
                        .hint_text("Visible to everyone who can read the catalog. No passwords"),
                );
            });
            if saved {
                row(ui, "Saved login name", |ui| {
                    text(
                        ui,
                        &mut p.login,
                        210.,
                        "Optional, as named in the vault",
                        "Saved login name",
                    );
                });
            }
        });
}

fn tip(kind: Kind) -> &'static str {
    use Kind::*;
    match kind {
        Ssh => "SSH asks for a password in the terminal when it needs one.",
        Sftp => "Built-in file browser over SSH.",
        LocalForward => {
            "The server connects to the destination. Only this computer can use the port."
        }
        RemoteForward => "This computer connects to the destination.",
        DynamicForward => {
            "Set the SOCKS5 proxy of your browser to 127.0.0.1 and the port on this computer."
        }
        Rdp if cfg!(windows) => "Opens in a tab with the Remote Desktop control of Windows.",
        Rdp => "Opens in a tab with FreeRDP. Linux needs X11 for this.",
        Vnc => "Built in. Enter the TCP port, for example 5901 for display :1.",
        Telnet => "Built in. Telnet is not encrypted. Prefer SSH when the device supports it.",
        Rsh => "Built in. Rsh and rlogin are not encrypted. Prefer SSH.",
        Ftp => "Built-in file browser.",
        Serial if cfg!(windows) => "Built in. The adapter may need a driver from its maker.",
        Serial => "Built in. Your user needs access to the device.",
        AwsS3 => "Built-in file browser for Amazon S3 and compatible services.",
        Mosh => "Built in. Logs in over SSH, then uses UDP. The server needs the mosh package.",
        Xdmcp => "Built in. XDMCP is not encrypted: others on the network can read what you type. The server must reach this computer on TCP port 6001 or higher, so Windows Firewall may ask for permission.",
        Wsl => "Uses Windows Subsystem for Linux.",
        Local => "Opens a terminal on this computer.",
        File => "Opens in the file manager.",
        Browser => "Opens in your web browser.",
        Plugin => "A plugin on this computer opens this session. Everyone who uses it needs the plugin.",
    }
}

pub fn fields(
    ui: &mut Ui,
    p: &mut Profile,
    vault: &crate::vault::Vault,
    manager: &mut bool,
    prompt: &mut bool,
    types: &[Type],
) {
    use Kind::*;
    ui.spacing_mut().item_spacing.y = 6.;
    ui.spacing_mut().interact_size.y = 23.;
    let id = Id::new("session_draft");
    let pass = ui.ctx().cumulative_pass_nr();
    let old = ui
        .data(|d| d.get_temp::<Draft>(id))
        .filter(|d| d.pass + 1 >= pass && d.full == p.name);
    // The caller keeps no state for the editor, so a gap means that it was closed.
    let opened = old.is_none();
    let mut draft = old.unwrap_or_else(|| Draft::open(p));
    let stored = draft.full_name(p);
    let before = (p.kind, p.plugin.clone());
    protocols(ui, p, types);
    let own = p.kind == Plugin;
    let plugin = types.iter().find(|t| own && t.key == p.plugin);
    ui.separator();
    basic(
        ui,
        p,
        &mut draft,
        opened || (p.kind, &p.plugin) != (before.0, &before.1),
        vault,
        manager,
        prompt,
        plugin,
    );
    if own && plugin.is_none() {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            format!(
                "The plugin of this session is not here or is off: {}. See Tools, Plugins.",
                p.plugin
            ),
        );
    }
    let name = draft.full_name(p);
    // Leave a stored name alone until the user changes something that it depends on.
    if name != stored || p.name.is_empty() {
        p.name = name;
    }
    ui.add_space(6.);

    let terminal = !p.kind.external()
        && !matches!(p.kind, Sftp | Rdp | Vnc | Ftp | AwsS3 | Xdmcp)
        && plugin.is_none_or(Type::terminal);
    let saved = crate::auth::supports(p.kind) && plugin.is_none_or(|t| t.login);
    let options_page =
        p.kind.ssh() || matches!(p.kind, Rdp | Serial | Vnc | Ftp | AwsS3 | Rsh | Mosh);
    let pages = [
        ("Options", options_page),
        ("Network", p.kind.ssh() || p.kind == Mosh),
        (
            if terminal {
                "Appearance and notes"
            } else {
                "Color and notes"
            },
            true,
        ),
    ];
    let page_id = Id::new("session_page").with(p.kind.label());
    let mut page = ui.data(|d| d.get_temp::<usize>(page_id)).unwrap_or(0);
    if !pages[page].1 {
        page = 2;
    }
    ui.horizontal(|ui| {
        for (index, (title, visible)) in pages.into_iter().enumerate() {
            if !visible {
                continue;
            }
            let active = page == index;
            let response = ui.selectable_label(active, title);
            if active {
                ui.painter().line_segment(
                    [response.rect.left_bottom(), response.rect.right_bottom()],
                    Stroke::new(2_f32, accent(ui)),
                );
            }
            if response.clicked() {
                page = index;
            }
        }
    });
    ui.data_mut(|d| d.insert_temp(page_id, page));
    egui::Frame::group(ui.style())
        .inner_margin(12)
        .corner_radius(4)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.set_min_height(112.);
            match page {
                0 => options(ui, p, opened),
                1 => network(ui, p),
                _ => details(ui, p, terminal, saved),
            }
        });
    ui.add(egui::Label::new(RichText::new(tip(p.kind)).weak()).wrap());
    if protocol::requirement(p.kind).is_some() {
        let kind = p.kind;
        let missing = lookup(ui, ("missing", kind.label()), opened, move || {
            protocol::missing(kind)
        });
        if let Some(Some(message)) = missing {
            ui.colored_label(ui.visuals().warn_fg_color, message);
        }
    }
    draft.pass = pass;
    draft.full = p.name.clone();
    ui.data_mut(|d| d.insert_temp(id, draft));
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{kittest::Queryable, Harness};

    fn harness(p: Profile) -> Harness<'static, Profile> {
        let mut h = Harness::builder().with_size([900., 640.]).build_ui_state(
            |ui, p: &mut Profile| {
                let vault = crate::vault::Vault::default();
                fields(ui, p, &vault, &mut false, &mut false, &[]);
            },
            p,
        );
        h.run();
        h
    }
    fn ssh(host: &str) -> Profile {
        Profile {
            host: host.into(),
            ..Default::default()
        }
    }

    #[test]
    fn addresses_are_split() {
        let split = |s: &str| split_address(s).map(|a| (a.kind, a.user, a.host, a.port));
        let some = |kind, user: &str, host: &str, port| {
            Some((kind, user.to_owned(), host.to_owned(), port))
        };
        assert_eq!(split("ann@web:2222"), some(None, "ann", "web", 2222));
        assert_eq!(split(" web:22 "), some(None, "", "web", 22));
        assert_eq!(split("ann@[::1]:22"), some(None, "ann", "[::1]", 22));
        assert_eq!(
            split("ssh://ann:secret@web.example.org:2200/path"),
            some(Some(Kind::Ssh), "ann", "web.example.org", 2200)
        );
        assert_eq!(split("VNC://web"), some(Some(Kind::Vnc), "", "web", 0));
        for text in [
            "",
            "web",
            "::1",
            "fe80::1",
            "[::1]",
            "web:",
            "web:0",
            "web:99999",
            "web:x",
            "a b@web",
            "@",
            "ssh://",
            "https://web",
            "-oProxyCommand=x@web",
            "ann@-V",
            "[é]é:1",
            "[",
            "]:2",
        ] {
            assert_eq!(split(text), None, "{text}");
        }
    }

    #[test]
    fn an_address_changes_only_what_it_names() {
        let mut p = Profile {
            kind: Kind::LocalForward,
            user: "bob".into(),
            port: 7,
            ..Default::default()
        };
        apply_address(&mut p, split_address("ssh://web").unwrap());
        assert_eq!(
            (p.kind, p.port, p.user.as_str()),
            (Kind::LocalForward, 7, "bob")
        );
        apply_address(&mut p, split_address("rdp://ann@pc:3389").unwrap());
        assert_eq!((p.kind, p.port, p.user.as_str()), (Kind::Rdp, 0, "ann"));
    }

    #[test]
    fn typing_in_a_new_session_fills_host_and_name() {
        let mut h = harness(Profile::default());
        // The host field has the focus without a click.
        h.input_mut()
            .events
            .push(egui::Event::Text("web.example.org".into()));
        h.run();
        assert_eq!(h.state().host, "web.example.org");
        assert_eq!(h.state().name, "web.example.org");
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Folder")
            .focus();
        h.run();
        h.input_mut().events.push(egui::Event::Text("Lab/".into()));
        h.run();
        assert_eq!(h.state().name, "Lab/web.example.org");
    }

    #[test]
    fn pasting_an_address_fills_the_fields() {
        let mut h = harness(Profile::default());
        h.input_mut()
            .events
            .push(egui::Event::Paste("ssh://ann@web:2222".into()));
        h.run();
        let p = h.state();
        assert_eq!(
            (p.host.as_str(), p.user.as_str(), p.port),
            ("web", "ann", 2222)
        );
    }

    #[test]
    fn opening_the_editor_does_not_change_a_session() {
        for name in ["Lab/ spaced ", "a//b", "", "web", "Lab/web"] {
            let mut p = ssh("web");
            p.name = name.into();
            p.port = 22;
            let before = serde_json::to_string(&p).unwrap();
            let h = harness(p);
            if name.is_empty() {
                assert_eq!(h.state().name, "web");
            } else {
                assert_eq!(serde_json::to_string(h.state()).unwrap(), before);
            }
        }
    }

    #[test]
    fn mistakes_are_explained_beside_the_field() {
        let mut h = harness(ssh("bad host"));
        assert!(h.query_by_label_contains("without a port").is_some());
        h.state_mut().host = "good".into();
        h.run();
        assert!(h.query_by_label_contains("without a port").is_none());
        // An empty new session shows no errors.
        let h = harness(Profile::default());
        assert!(h.query_by_label_contains("Enter a").is_none());
    }

    #[test]
    fn every_session_type_is_one_click_away() {
        let mut h = harness(Profile::default());
        for kind in Kind::ALL {
            // WSL and dialogs would start programs on this computer.
            if kind == Kind::Wsl {
                continue;
            }
            h.get_by_label(kind.label()).click();
            h.run();
            assert_eq!(h.state().kind, kind);
        }
        let shown: usize = GROUPS.iter().map(|(_, kinds)| kinds.len()).sum();
        assert_eq!(shown, Kind::ALL.len());
    }
}
