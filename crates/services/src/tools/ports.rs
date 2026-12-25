//! TCP connect check of chosen ports on one host.
use super::job::{self, Job};
use anyhow::{ensure, Context, Result};
use eframe::egui;
use std::{
    net::{SocketAddr, TcpStream, ToSocketAddrs},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};

const LIMIT: usize = 4096;
const WORKERS: usize = 64;

/// "22,80,8000-8100" as a sorted list without duplicates.
pub fn parse_ports(text: &str) -> Result<Vec<u16>> {
    let port = |s: &str| -> Result<u16> {
        s.trim()
            .parse::<u16>()
            .ok()
            .filter(|&p| p > 0)
            .with_context(|| format!("\"{}\" is not a port from 1 to 65535", s.trim()))
    };
    let mut seen = std::collections::BTreeSet::new();
    for part in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (first, last) = match part.split_once('-') {
            Some((a, b)) => (port(a)?, port(b)?),
            None => (port(part)?, port(part)?),
        };
        ensure!(first <= last, "Range {part} runs backwards");
        ensure!(
            usize::from(last - first) < LIMIT,
            "Check at most {LIMIT} ports at once"
        );
        seen.extend(first..=last);
        ensure!(seen.len() <= LIMIT, "Check at most {LIMIT} ports at once");
    }
    ensure!(!seen.is_empty(), "Enter ports, for example 22,80,443");
    Ok(seen.into_iter().collect())
}

pub fn service(port: u16) -> &'static str {
    match port {
        21 => "FTP",
        22 => "SSH / SFTP",
        23 => "Telnet",
        25 => "SMTP",
        53 => "DNS",
        80 => "HTTP",
        88 => "Kerberos",
        110 => "POP3",
        111 => "RPC",
        135 => "Windows RPC",
        139 => "NetBIOS",
        143 => "IMAP",
        389 => "LDAP",
        443 => "HTTPS",
        445 => "SMB file sharing",
        465 => "SMTPS",
        514 => "Rsh / syslog",
        587 => "Mail submission",
        636 => "LDAPS",
        993 => "IMAPS",
        995 => "POP3S",
        1433 => "SQL Server",
        1521 => "Oracle",
        2049 => "NFS",
        2375 | 2376 => "Docker",
        3128 => "HTTP proxy",
        3306 => "MySQL",
        3389 => "Remote Desktop",
        5432 => "PostgreSQL",
        5672 => "AMQP",
        5900..=5909 => "VNC",
        5985 | 5986 => "WinRM",
        6379 => "Redis",
        6443 => "Kubernetes API",
        8000 | 8080 => "HTTP alternate",
        8443 => "HTTPS alternate",
        9200 => "Elasticsearch",
        27017 => "MongoDB",
        _ => "",
    }
}

pub enum Update {
    Open(u16),
    Failed(String),
}

pub struct Scan {
    job: Job<Update>,
    pub checked: Arc<AtomicUsize>,
    pub total: usize,
    host: String,
}

/// One address of each family, so a listener on 127.0.0.1 is found for "localhost".
fn resolve(host: &str) -> Result<Vec<SocketAddr>> {
    let all: Vec<_> = (host, 0u16).to_socket_addrs()?.collect();
    let picked: Vec<_> = [true, false]
        .iter()
        .filter_map(|&v4| all.iter().find(|a| a.is_ipv4() == v4).copied())
        .collect();
    ensure!(!picked.is_empty(), "The name has no addresses");
    Ok(picked)
}

pub fn scan(ctx: &egui::Context, host: String, ports: Vec<u16>, timeout: Duration) -> Scan {
    let checked = Arc::new(AtomicUsize::new(0));
    let total = ports.len();
    let (count, name) = (checked.clone(), host.clone());
    let job = Job::spawn(ctx, move |sink| {
        let addresses = match resolve(&name) {
            Ok(a) => a,
            Err(e) => {
                sink.send(Update::Failed(format!(
                    "Cannot find {name}. Check the name and your network. {e}"
                )));
                return;
            }
        };
        let next = AtomicUsize::new(0);
        thread::scope(|scope| {
            for _ in 0..WORKERS.min(ports.len()) {
                scope.spawn(|| {
                    while !sink.stopped() {
                        let Some(&port) = ports.get(next.fetch_add(1, Ordering::Relaxed)) else {
                            break;
                        };
                        let open = addresses.iter().any(|a| {
                            let mut a = *a;
                            a.set_port(port);
                            !sink.stopped() && TcpStream::connect_timeout(&a, timeout).is_ok()
                        });
                        count.fetch_add(1, Ordering::Relaxed);
                        if open {
                            sink.send(Update::Open(port));
                        } else {
                            sink.repaint();
                        }
                    }
                });
            }
        });
    });
    Scan {
        job,
        checked,
        total,
        host,
    }
}

pub struct PortCheck {
    pub host: String,
    pub ports: String,
    pub timeout_ms: u32,
    pub run: Option<Scan>,
    pub open: Vec<u16>,
    pub error: String,
}
impl Default for PortCheck {
    fn default() -> Self {
        Self {
            host: String::new(),
            ports: "22,80,443,3389".into(),
            timeout_ms: 1500,
            run: None,
            open: Vec::new(),
            error: String::new(),
        }
    }
}
impl PortCheck {
    pub fn start(&mut self, ctx: &egui::Context) {
        self.run = None;
        self.open.clear();
        self.error.clear();
        match job::host(&self.host).and_then(|h| Ok((h, parse_ports(&self.ports)?))) {
            Ok((host, ports)) => {
                let timeout = Duration::from_millis(self.timeout_ms.clamp(100, 10_000).into());
                self.run = Some(scan(ctx, host, ports, timeout));
            }
            Err(e) => self.error = e.to_string(),
        }
    }

    pub fn poll(&mut self) {
        let Some(run) = &mut self.run else { return };
        for update in run.job.poll() {
            match update {
                Update::Open(port) => {
                    if let Err(at) = self.open.binary_search(&port) {
                        self.open.insert(at, port);
                    }
                }
                Update::Failed(e) => self.error = e,
            }
        }
    }

    pub fn running(&self) -> bool {
        self.run.as_ref().is_some_and(|r| !r.job.done())
    }

    pub fn cancel(&mut self) {
        if self.running() {
            self.run = None;
            self.error = "Canceled. The list is incomplete.".into();
        }
    }

    fn report(&self, host: &str) -> String {
        self.open
            .iter()
            .map(|&p| {
                format!("{host} {p} open {}", service(p))
                    .trim_end()
                    .to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        self.poll();
        ui.weak("See which TCP ports answer on one server.");
        let mut go = job::field(ui, "Host", &mut self.host, "server or IP address");
        go |= job::field(ui, "Ports", &mut self.ports, "22,80,443,8000-8100");
        ui.horizontal(|ui| {
            let label = job::label_cell(ui, "Timeout");
            ui.add(
                egui::DragValue::new(&mut self.timeout_ms)
                    .range(100..=10_000)
                    .suffix(" ms"),
            )
            .labelled_by(label.id);
            if self.running() {
                if ui.button("Cancel").clicked() {
                    self.cancel();
                }
            } else if crate::ui::primary(ui, "Check ports").clicked() || go {
                self.start(ui.ctx());
            }
        });
        job::error(ui, &self.error);
        let Some(run) = &self.run else {
            if !self.open.is_empty() {
                self.results(ui, &self.host.clone());
            }
            return;
        };
        let checked = run.checked.load(Ordering::Relaxed);
        let host = run.host.clone();
        ui.label(format!(
            "{} {checked} of {} · {} open",
            if run.job.done() {
                "Checked"
            } else {
                "Checking"
            },
            run.total,
            self.open.len()
        ));
        if run.job.done() && self.open.is_empty() && self.error.is_empty() {
            ui.label("No port answered. A firewall may be blocking, or nothing listens there.");
        }
        self.results(ui, &host);
    }

    fn results(&self, ui: &mut egui::Ui, host: &str) {
        if self.open.is_empty() {
            return;
        }
        if ui.button("Copy results").clicked() {
            ui.ctx().copy_text(self.report(host));
        }
        egui::ScrollArea::vertical()
            .max_height(220.)
            .show(ui, |ui| {
                egui::Grid::new("open ports").striped(true).show(ui, |ui| {
                    for &port in &self.open {
                        ui.monospace(port.to_string());
                        ui.label("open");
                        ui.label(service(port));
                        ui.end_row();
                    }
                });
            });
    }
}
