//! TFTP, FTP and HTTP servers that hand out one chosen folder. Off until the user starts one.
mod folder;
mod ftp;
mod http;
#[cfg(test)]
mod live;
mod net;
#[cfg(test)]
mod tests;
mod tftp;
use crate::{
    tools::{job::Job, password},
    ui,
};
use eframe::egui;
use folder::{Folder, Rules};
use net::{Interface, Running, Shared};
use std::{
    io,
    net::{IpAddr, SocketAddr, TcpListener, UdpSocket},
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering::Relaxed},
        Arc,
    },
    time::Duration,
};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Service {
    #[default]
    Tftp,
    Ftp,
    Http,
}
impl Service {
    const ALL: [Self; 3] = [Self::Tftp, Self::Ftp, Self::Http];
    fn name(self) -> &'static str {
        match self {
            Self::Tftp => "TFTP",
            Self::Ftp => "FTP",
            Self::Http => "HTTP",
        }
    }
    /// The usual port, then the ones to suggest when it is not available.
    fn ports(self) -> [u16; 4] {
        match self {
            Self::Tftp => [69, 6969, 1069, 10069],
            Self::Ftp => [21, 2121, 8021, 10021],
            Self::Http => [8080, 8000, 8888, 10080],
        }
    }
    fn about(self) -> &'static str {
        match self {
            Self::Tftp => "For firmware and settings of switches, routers and phones. TFTP has no password: every device that can connect can read the folder.",
            Self::Ftp => "For devices and programs that ask for an FTP server.",
            Self::Http => "For browsers, curl and devices that download from a web address.",
        }
    }
}

/// Made up by Signalmast for each run and never saved.
#[derive(Clone)]
pub struct Login {
    user: String,
    password: Zeroizing<String>,
}
impl Login {
    fn new() -> anyhow::Result<Self> {
        let digits = password::generate(8, [false, false, true, false], true)?;
        Ok(Self {
            user: format!("signalmast{}", &digits[..4]),
            password: password::generate(14, [true, true, true, false], true)?,
        })
    }
    pub fn matches(&self, user: &str, password: &str) -> bool {
        let user = self.user.as_bytes().ct_eq(user.as_bytes());
        bool::from(user & self.password.as_bytes().ct_eq(password.as_bytes()))
    }
    /// "user:password"
    pub fn matches_pair(&self, pair: &[u8]) -> bool {
        let own = Zeroizing::new(format!("{}:{}", self.user, *self.password));
        own.as_bytes().ct_eq(pair).into()
    }
}

/// Everything a worker needs to start one server.
#[derive(Clone)]
struct Plan {
    service: Service,
    folder: PathBuf,
    rules: Rules,
    address: IpAddr,
    port: u16,
    login: Option<Login>,
    anonymous: bool,
}

struct Failure {
    text: String,
    /// A port that is free now.
    suggestion: Option<u16>,
}
impl From<anyhow::Error> for Failure {
    fn from(e: anyhow::Error) -> Self {
        Self {
            text: format!("{e:#}"),
            suggestion: None,
        }
    }
}

enum Socket {
    Tcp(TcpListener),
    Udp(UdpSocket),
}
/// Always the exact address that the user chose, never all networks at once.
fn bind(service: Service, address: IpAddr, port: u16) -> io::Result<Socket> {
    let at = SocketAddr::from((address, port));
    match service {
        Service::Tftp => UdpSocket::bind(at).map(Socket::Udp),
        _ => TcpListener::bind(at).map(Socket::Tcp),
    }
}
/// Bind without listening, so that looking for a port never opens one.
fn available(service: Service, address: IpAddr, port: u16) -> bool {
    use socket2::{Domain, Socket, Type};
    let at = SocketAddr::from((address, port));
    let kind = if service == Service::Tftp {
        Type::DGRAM
    } else {
        Type::STREAM
    };
    Socket::new(Domain::for_address(at), kind, None).is_ok_and(|s| s.bind(&at.into()).is_ok())
}

fn start(plan: Plan, ctx: &egui::Context) -> Result<Running, Failure> {
    let folder = Arc::new(Folder::new(&plan.folder, plan.rules)?);
    let socket = bind(plan.service, plan.address, plan.port).map_err(|e| {
        let why = match e.kind() {
            io::ErrorKind::AddrInUse => "is used by another program",
            io::ErrorKind::PermissionDenied => "is reserved or not allowed on this computer",
            io::ErrorKind::AddrNotAvailable => {
                return Failure {
                    text: format!(
                        "This computer no longer has the address {}. Choose the network again.",
                        plan.address
                    ),
                    suggestion: None,
                }
            }
            _ => "cannot be opened",
        };
        let suggestion = plan
            .service
            .ports()
            .into_iter()
            .find(|&p| p != plan.port && available(plan.service, plan.address, p));
        Failure {
            text: format!("Port {} {why}.", plan.port),
            suggestion,
        }
    })?;
    let shared = Shared::new(ctx);
    let log = shared.clone();
    let running = match (socket, plan.service) {
        (Socket::Udp(socket), _) => tftp::start(socket, folder, shared),
        (Socket::Tcp(listener), Service::Http) => http::start(
            listener,
            folder,
            http::Options { login: plan.login },
            shared,
        ),
        (Socket::Tcp(listener), _) => {
            let Some(login) = plan.login else {
                return Err(anyhow::anyhow!("Create a password first").into());
            };
            let options = ftp::Options {
                login,
                anonymous: plan.anonymous,
            };
            ftp::start(listener, folder, options, shared)
        }
    }
    .map_err(|e| anyhow::anyhow!("The server did not start: {e}"))?;
    log.log(format!("Started on {}", running.address));
    Ok(running)
}

#[derive(Default)]
struct Server {
    port: u16,
    starting: Option<Job<Result<Running, Failure>>>,
    running: Option<Running>,
    /// Counters and log of the last run stay visible after a stop.
    last: Option<Arc<Shared>>,
    failure: Option<Failure>,
}

pub struct Servers {
    pub open: bool,
    pub folder: String,
    service: Service,
    tftp: Server,
    ftp: Server,
    http: Server,
    interfaces: Option<Job<Vec<Interface>>>,
    networks: Vec<Interface>,
    chosen: Interface,
    uploads: bool,
    replace: bool,
    largest_mb: u64,
    login: Option<Login>,
    anonymous: bool,
    http_password: bool,
    problem: String,
}
impl Default for Servers {
    fn default() -> Self {
        let server = |s: Service| Server {
            port: s.ports()[0],
            ..Default::default()
        };
        Self {
            open: false,
            folder: String::new(),
            service: Service::default(),
            tftp: server(Service::Tftp),
            ftp: server(Service::Ftp),
            http: server(Service::Http),
            interfaces: None,
            networks: Vec::new(),
            chosen: Interface::local(),
            uploads: false,
            replace: false,
            largest_mb: 2048,
            login: None,
            anonymous: false,
            http_password: true,
            problem: String::new(),
        }
    }
}

fn bytes(n: &AtomicU64) -> String {
    let n = n.load(Relaxed);
    match n {
        0..=9999 => format!("{n} bytes"),
        10_000..=9_999_999 => format!("{:.1} kB", n as f64 / 1e3),
        10_000_000..=9_999_999_999 => format!("{:.1} MB", n as f64 / 1e6),
        _ => format!("{:.2} GB", n as f64 / 1e9),
    }
}

impl Servers {
    fn server(&mut self, s: Service) -> &mut Server {
        match s {
            Service::Tftp => &mut self.tftp,
            Service::Ftp => &mut self.ftp,
            Service::Http => &mut self.http,
        }
    }
    fn all(&self) -> [(Service, &Server); 3] {
        [
            (Service::Tftp, &self.tftp),
            (Service::Ftp, &self.ftp),
            (Service::Http, &self.http),
        ]
    }
    /// Names of the servers that run now, for the status bar.
    pub fn active(&self) -> String {
        let names: Vec<_> = self
            .all()
            .into_iter()
            .filter(|(_, s)| s.running.is_some())
            .map(|(s, _)| s.name())
            .collect();
        names.join(", ")
    }
    pub fn stop_all(&mut self) {
        for s in Service::ALL {
            self.stop(s)
        }
    }
    fn stop(&mut self, s: Service) {
        let server = self.server(s);
        server.starting = None;
        if let Some(running) = server.running.take() {
            let shared = running.shared.clone();
            drop(running);
            shared.log("Stopped");
        }
    }
    /// Collect results of workers. Call it also while the window is closed.
    pub fn poll(&mut self) {
        for s in Service::ALL {
            let server = self.server(s);
            let Some(job) = &mut server.starting else {
                continue;
            };
            for result in job.poll() {
                match result {
                    Ok(running) => {
                        server.last = Some(running.shared.clone());
                        server.running = Some(running)
                    }
                    Err(f) => server.failure = Some(f),
                }
            }
            if job.done() || server.running.is_some() || server.failure.is_some() {
                server.starting = None
            }
        }
        if let Some(job) = &mut self.interfaces {
            if let Some(found) = job.poll().pop() {
                self.networks = found
            }
            if job.done() {
                self.interfaces = None
            }
        }
    }
    fn start(&mut self, s: Service, ctx: &egui::Context) {
        self.problem.clear();
        if self.login.is_none() {
            match Login::new() {
                Ok(login) => self.login = Some(login),
                Err(e) => return self.problem = e.to_string(),
            }
        }
        let plan = Plan {
            service: s,
            folder: self.folder.trim().trim_matches('"').into(),
            rules: Rules {
                uploads: self.uploads,
                replace: self.uploads && self.replace,
                largest: self.largest_mb.saturating_mul(1_000_000),
            },
            address: self.chosen.address,
            port: self.server(s).port,
            login: self
                .login
                .clone()
                .filter(|_| s == Service::Ftp || self.http_password),
            anonymous: self.anonymous,
        };
        let server = self.server(s);
        server.failure = None;
        let context = ctx.clone();
        server.starting = Some(Job::spawn(ctx, move |sink| {
            sink.send(start(plan, &context));
        }));
    }
    fn url(&self, s: Service, at: SocketAddr) -> String {
        // The usual port of each protocol is left out.
        let (scheme, usual) = match s {
            Service::Tftp => ("tftp", 69),
            Service::Ftp => ("ftp", 21),
            Service::Http => ("http", 80),
        };
        let host = match at.ip() {
            IpAddr::V4(ip) => ip.to_string(),
            IpAddr::V6(ip) => format!("[{ip}]"),
        };
        if at.port() == usual {
            format!("{scheme}://{host}/")
        } else {
            format!("{scheme}://{host}:{}/", at.port())
        }
    }

    /// Returns true when the user wants to choose a folder.
    pub fn show(&mut self, ctx: &egui::Context) -> bool {
        self.poll();
        if self.networks.is_empty() {
            self.networks.push(self.chosen.clone());
            self.interfaces = Some(Job::spawn(ctx, |sink| {
                sink.send(net::interfaces());
            }));
        }
        let mut open = self.open;
        let mut choose = false;
        egui::Window::new("Servers")
            .open(&mut open)
            .default_size([660., 470.])
            .max_height(crate::ui::room(ctx))
            .max_width(crate::ui::breadth(ctx))
            .vscroll(true)
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(ctx.screen_rect().center())
            .collapsible(false)
            .show(ctx, |ui| {
                choose = self.common(ui);
                ui.separator();
                ui.horizontal(|ui| {
                    for s in Service::ALL {
                        let on = self.server(s).running.is_some();
                        let name = format!("{}{}", s.name(), if on { " (on)" } else { "" });
                        ui.selectable_value(&mut self.service, s, name);
                    }
                });
                ui.add_space(4.);
                self.details(ui, self.service);
            });
        self.open = open;
        if !open {
            // The list can be different next time.
            self.networks.clear();
        } else if self.all().iter().any(|(_, s)| {
            s.running
                .as_ref()
                .is_some_and(|r| r.shared.active.load(Relaxed) > 0)
        }) {
            // The counters move while data flows.
            ctx.request_repaint_after(Duration::from_millis(300));
        }
        choose
    }

    /// The folder and the network, which all three servers share.
    fn common(&mut self, ui: &mut egui::Ui) -> bool {
        let mut choose = false;
        let idle = self
            .all()
            .iter()
            .all(|(_, s)| s.running.is_none() && s.starting.is_none());
        if !idle {
            ui.weak("Stop all servers to change the folder, the network or uploads.");
        }
        ui.add_enabled_ui(idle, |ui| {
            egui::Grid::new("servers")
                .num_columns(2)
                .spacing([12., 6.])
                .show(ui, |ui| {
                    let label = ui.label("Folder to share");
                    ui.horizontal(|ui| {
                        choose = ui.button("Choose…").clicked();
                        ui.add(
                            egui::TextEdit::singleline(&mut self.folder)
                                .hint_text("Full path of a folder")
                                .desired_width(f32::INFINITY),
                        )
                        .labelled_by(label.id);
                    });
                    ui.end_row();
                    ui.label("Reachable from");
                    ui.horizontal(|ui| {
                        egui::ComboBox::from_id_salt("network")
                            .selected_text(self.chosen.label())
                            .width(320.)
                            .show_ui(ui, |ui| {
                                for i in &self.networks {
                                    ui.selectable_value(&mut self.chosen, i.clone(), i.label());
                                }
                            });
                        if ui
                            .button("Refresh")
                            .on_hover_text("Look for networks again")
                            .clicked()
                        {
                            self.networks.clear();
                        }
                    });
                    ui.end_row();
                    ui.label("Uploads");
                    ui.horizontal_wrapped(|ui| {
                        ui.checkbox(&mut self.uploads, "Allow uploads");
                        if self.uploads {
                            ui.checkbox(&mut self.replace, "Replace existing files");
                            let label = ui.label("Largest file");
                            ui.add(
                                egui::DragValue::new(&mut self.largest_mb)
                                    .range(1..=1_000_000)
                                    .suffix(" MB"),
                            )
                            .labelled_by(label.id);
                        }
                    });
                    ui.end_row();
                });
        });
        if self.chosen.address.is_loopback() {
            ui.weak("Only programs on this computer can connect.");
        } else {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                format!(
                    "Every device that can reach {} can connect, also ones you do not know. These protocols are not encrypted, so others on the network can read files and passwords.",
                    self.chosen.address
                ),
            );
            ui.label("Windows may ask once for firewall permission when you start a server. Without it, the firewall blocks other devices. Signalmast does not change the firewall.");
        }
        choose
    }

    fn details(&mut self, ui: &mut egui::Ui, s: Service) {
        ui.weak(s.about());
        let ctx = ui.ctx().clone();
        let on = self.server(s).running.is_some();
        let starting = self.server(s).starting.is_some();
        ui.add_enabled_ui(!on && !starting, |ui| match s {
            Service::Tftp => {}
            Service::Ftp => {
                ui.checkbox(
                    &mut self.anonymous,
                    "Also allow anonymous sign-in, without a password",
                );
            }
            Service::Http => {
                ui.checkbox(&mut self.http_password, "Ask for the user and password");
            }
        });
        ui.horizontal(|ui| {
            let label = ui.label("Port");
            ui.add_enabled(
                !on && !starting,
                egui::DragValue::new(&mut self.server(s).port)
                    .range(1..=65535)
                    .speed(0.2),
            )
            .labelled_by(label.id);
            if on {
                if ui.button(format!("Stop {}", s.name())).clicked() {
                    self.stop(s)
                }
            } else if starting {
                ui.spinner();
            } else if ui::primary(ui, &format!("Start {}", s.name())).clicked() {
                self.start(s, &ctx)
            }
        });
        if !self.problem.is_empty() {
            ui.colored_label(ui.visuals().error_fg_color, &self.problem);
        }
        let mut again = None;
        if let Some(f) = &self.server(s).failure {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(ui.visuals().error_fg_color, &f.text);
                if let Some(port) = f.suggestion {
                    if ui.button(format!("Use port {port}")).clicked() {
                        again = Some(port)
                    }
                }
            });
        }
        if let Some(port) = again {
            self.server(s).port = port;
            self.start(s, &ctx)
        }
        if let Some(at) = self.server(s).running.as_ref().map(|r| r.address) {
            let url = self.url(s, at);
            ui.horizontal(|ui| {
                ui.label("Address");
                ui.monospace(&url);
                if ui.button("Copy address").clicked() {
                    ctx.copy_text(url)
                }
            });
            let login = self
                .login
                .as_ref()
                .filter(|_| s == Service::Ftp || s == Service::Http && self.http_password);
            if let Some(login) = login {
                ui.horizontal(|ui| {
                    ui.label("User");
                    ui.monospace(&login.user);
                    ui.label("Password");
                    ui.monospace(login.password.as_str());
                    if ui
                        .button("Copy password")
                        .on_hover_text("Other programs can read the clipboard")
                        .clicked()
                    {
                        ctx.copy_text(login.password.to_string())
                    }
                });
            }
        }
        let Some(shared) = self.server(s).last.clone() else {
            return;
        };
        ui.label(format!(
            "Sent {}   Received {}   Connections {}",
            bytes(&shared.sent),
            bytes(&shared.received),
            shared.active.load(Relaxed)
        ));
        egui::ScrollArea::both()
            .id_salt(s.name())
            .max_height(170.)
            .auto_shrink(false)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for line in shared.lines() {
                    ui.add(
                        egui::Label::new(egui::RichText::new(line).monospace())
                            .wrap_mode(egui::TextWrapMode::Extend),
                    );
                }
            });
    }
}
