//! Forward and reverse name lookup through the system resolver.
use super::job::{self, Job};
use eframe::egui;
use std::{
    net::{IpAddr, ToSocketAddrs},
    time::Instant,
};

pub struct Answer {
    pub rows: Vec<(IpAddr, Option<String>)>,
    pub millis: u128,
}

pub fn resolve(host: &str) -> Result<Answer, String> {
    let started = Instant::now();
    let found = (host, 0u16)
        .to_socket_addrs()
        .map_err(|e| format!("Cannot find {host}. Check the name and your network. {e}"))?;
    let mut addresses: Vec<IpAddr> = Vec::new();
    for a in found.take(32) {
        if !addresses.contains(&a.ip()) {
            addresses.push(a.ip());
        }
    }
    let millis = started.elapsed().as_millis();
    let rows = addresses.into_iter().map(|a| (a, reverse(a))).collect();
    Ok(Answer { rows, millis })
}

#[cfg(windows)]
fn reverse(address: IpAddr) -> Option<String> {
    use windows::Win32::Networking::WinSock::*;
    // std starts Winsock on first use; a literal address does not trigger that.
    let _socket = std::net::UdpSocket::bind(("127.0.0.1", 0)).ok()?;
    let mut name = [0u16; 1025];
    let status = match address {
        IpAddr::V4(ip) => {
            let mut raw = SOCKADDR_IN {
                sin_family: AF_INET,
                ..Default::default()
            };
            raw.sin_addr.S_un.S_addr = u32::from_ne_bytes(ip.octets());
            unsafe {
                GetNameInfoW(
                    (&raw as *const SOCKADDR_IN).cast(),
                    socklen_t(std::mem::size_of_val(&raw) as i32),
                    Some(&mut name),
                    None,
                    NI_NAMEREQD as i32,
                )
            }
        }
        IpAddr::V6(ip) => {
            let mut raw = SOCKADDR_IN6 {
                sin6_family: AF_INET6,
                ..Default::default()
            };
            raw.sin6_addr.u.Byte = ip.octets();
            unsafe {
                GetNameInfoW(
                    (&raw as *const SOCKADDR_IN6).cast(),
                    socklen_t(std::mem::size_of_val(&raw) as i32),
                    Some(&mut name),
                    None,
                    NI_NAMEREQD as i32,
                )
            }
        }
    };
    let end = name.iter().position(|&c| c == 0)?;
    (status == 0 && end > 0).then(|| String::from_utf16_lossy(&name[..end]))
}
#[cfg(not(windows))]
fn reverse(_: IpAddr) -> Option<String> {
    None
}

#[derive(Default)]
pub struct Lookup {
    pub host: String,
    job: Option<Job<Result<Answer, String>>>,
    answer: Option<Answer>,
    error: String,
}
impl Lookup {
    pub fn cancel(&mut self) {
        self.job = None;
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        if let Some(job) = &mut self.job {
            for result in job.poll() {
                match result {
                    Ok(a) => self.answer = Some(a),
                    Err(e) => self.error = e,
                }
            }
            if job.done() {
                self.job = None;
            }
        }
        ui.weak("Turn a name into addresses, or an address into a name.");
        let go = job::field(ui, "Host", &mut self.host, "example.org or 192.0.2.1");
        if self.job.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                if ui.button("Cancel").clicked() {
                    self.job = None;
                }
            });
        } else if crate::ui::primary(ui, "Look up").clicked() || go {
            self.answer = None;
            self.error.clear();
            match job::host(&self.host) {
                Ok(host) => {
                    self.job = Some(Job::spawn(ui.ctx(), move |sink| {
                        sink.send(resolve(&host));
                    }))
                }
                Err(e) => self.error = e.to_string(),
            }
        }
        job::error(ui, &self.error);
        let Some(answer) = &self.answer else { return };
        ui.label(format!("Answered in {} ms", answer.millis));
        egui::Grid::new("addresses").striped(true).show(ui, |ui| {
            for (address, name) in &answer.rows {
                ui.monospace(address.to_string());
                ui.label(match name {
                    Some(n) => n,
                    None if cfg!(windows) => "no reverse name",
                    None => "reverse lookup not available here",
                });
                if ui
                    .button("Copy")
                    .on_hover_text("Copy this address")
                    .clicked()
                {
                    ui.ctx().copy_text(address.to_string());
                }
                ui.end_row();
            }
        });
    }
}
