//! Wake on LAN magic packet.
use super::job;
use anyhow::{ensure, Context, Result};
use eframe::egui;
use std::net::{Ipv4Addr, UdpSocket};

/// Accepts 00:11:22:33:44:55, 00-11-.., 0011.2233.4455 and 001122334455.
pub fn parse_mac(text: &str) -> Result<[u8; 6]> {
    let text = text.trim();
    let separator = [':', '-', '.'].into_iter().find(|&c| text.contains(c));
    let groups: Vec<&str> = match separator {
        Some(c) => text.split(c).collect(),
        None => vec![text],
    };
    let width = match groups.len() {
        1 => 12,
        3 => 4,
        6 => 2,
        _ => 0,
    };
    ensure!(
        width != 0
            && groups
                .iter()
                .all(|g| g.len() == width && g.bytes().all(|c| c.is_ascii_hexdigit())),
        "Enter a MAC address such as 00:11:22:33:44:55"
    );
    let digits = groups.concat();
    let mut mac = [0; 6];
    for (i, byte) in mac.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&digits[i * 2..i * 2 + 2], 16)?;
    }
    Ok(mac)
}

pub fn packet(mac: [u8; 6]) -> [u8; 102] {
    let mut packet = [0xff; 102];
    for (i, byte) in packet.iter_mut().enumerate().skip(6) {
        *byte = mac[i % 6];
    }
    packet
}

pub fn send(mac: [u8; 6], broadcast: Ipv4Addr, port: u16) -> Result<()> {
    // Tests send to this computer. A public socket there could make the Windows firewall ask.
    let from = if broadcast.is_loopback() {
        Ipv4Addr::LOCALHOST
    } else {
        Ipv4Addr::UNSPECIFIED
    };
    let socket = UdpSocket::bind((from, 0))?;
    socket.set_broadcast(true)?;
    socket.set_nonblocking(true)?;
    socket.send_to(&packet(mac), (broadcast, port))?;
    Ok(())
}

pub struct Wake {
    mac: String,
    broadcast: String,
    port: u16,
    status: String,
    error: String,
}
impl Default for Wake {
    fn default() -> Self {
        Self {
            mac: String::new(),
            broadcast: "255.255.255.255".into(),
            port: 9,
            status: String::new(),
            error: String::new(),
        }
    }
}
impl Wake {
    fn wake(&mut self) -> Result<()> {
        let mac = parse_mac(&self.mac)?;
        let broadcast = self
            .broadcast
            .trim()
            .parse()
            .context("Enter an IPv4 broadcast address such as 192.168.1.255")?;
        send(mac, broadcast, self.port).context("Could not send. Check the broadcast address")
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        ui.weak("Start a sleeping computer on the local network.");
        let mut go = job::field(ui, "MAC address", &mut self.mac, "00:11:22:33:44:55");
        go |= job::field(
            ui,
            "Broadcast address",
            &mut self.broadcast,
            "192.168.1.255",
        );
        ui.horizontal(|ui| {
            let label = job::label_cell(ui, "UDP port");
            ui.add(egui::DragValue::new(&mut self.port).range(1..=65535))
                .labelled_by(label.id);
            if crate::ui::primary(ui, "Send wake packet").clicked() || go {
                self.status.clear();
                self.error.clear();
                match self.wake() {
                    Ok(()) => {
                        self.status =
                            "Packet sent. The computer does not confirm; try Ping shortly.".into()
                    }
                    Err(e) => self.error = format!("{e:#}"),
                }
            }
        });
        ui.label(&self.status);
        job::error(ui, &self.error);
        ui.weak("If nothing happens, use the subnet broadcast address and check the BIOS setting.");
    }
}
