//! Network and key tools in one window.
pub mod job;
mod keys;
mod listen;
mod lookup;
pub mod password;
mod ping;
mod ports;
#[cfg(test)]
mod tests;
mod wol;
use eframe::egui;

#[derive(Clone, Copy, Default, PartialEq)]
enum Tool {
    #[default]
    Ports,
    Lookup,
    Ping,
    Listening,
    Keys,
    Wake,
    Password,
}
/// In the order of `Tool::ALL`.
pub const NAMES: [&str; 7] = [
    "Port check",
    "Name lookup",
    "Ping",
    "Listening ports",
    "SSH keys",
    "Wake on LAN",
    "Password generator",
];
impl Tool {
    const ALL: [Self; 7] = [
        Self::Ports,
        Self::Lookup,
        Self::Ping,
        Self::Listening,
        Self::Keys,
        Self::Wake,
        Self::Password,
    ];
}

#[derive(Default)]
pub struct Toolbox {
    pub open: bool,
    tool: Tool,
    ports: ports::PortCheck,
    lookup: lookup::Lookup,
    ping: ping::Ping,
    listening: listen::Listening,
    keys: keys::Keys,
    wake: wol::Wake,
    password: password::Generator,
}
impl Toolbox {
    /// Open the window on the tool with this position in `NAMES`.
    pub fn choose(&mut self, i: usize) {
        self.tool = Tool::ALL.get(i).copied().unwrap_or_default()
    }
    /// Fill in the server that the user works with, unless a field has something already.
    pub fn suggest(&mut self, host: &str) {
        if job::host(host).is_ok() {
            for field in [
                &mut self.ports.host,
                &mut self.lookup.host,
                &mut self.ping.host,
            ] {
                if field.trim().is_empty() {
                    *field = host.trim().into()
                }
            }
        }
    }
    /// See whether one saved server answers.
    pub fn check(&mut self, host: &str, port: u16) {
        self.open = true;
        self.tool = Tool::Ports;
        self.ports.cancel();
        self.ports.error.clear();
        self.ports.open.clear();
        self.ports.host = host.trim().into();
        self.lookup.host = self.ports.host.clone();
        self.ping.host = self.ports.host.clone();
        if port > 0 {
            self.ports.ports = port.to_string()
        }
    }
    pub fn show(&mut self, ctx: &egui::Context) {
        let mut open = self.open;
        egui::Window::new("Tools")
            .open(&mut open)
            .default_size([660., 420.])
            .max_height(crate::ui::room(ctx))
            .max_width(crate::ui::breadth(ctx))
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(ctx.screen_rect().center())
            .collapsible(false)
            .show(ctx, |ui| {
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(150.);
                        for (tool, name) in Tool::ALL.into_iter().zip(NAMES) {
                            // Rows of one width, with their text at the left.
                            let down = egui::Layout::top_down_justified(egui::Align::Min);
                            ui.with_layout(down, |ui| {
                                ui.selectable_value(&mut self.tool, tool, name)
                            });
                        }
                    });
                    ui.separator();
                    ui.vertical(|ui| {
                        egui::ScrollArea::vertical()
                            .auto_shrink(false)
                            .show(ui, |ui| {
                                let name = Tool::ALL.iter().position(|&t| t == self.tool);
                                ui.label(crate::ui::bold(NAMES[name.unwrap_or(0)]).size(15.));
                                match self.tool {
                                    Tool::Ports => self.ports.show(ui),
                                    Tool::Lookup => self.lookup.show(ui),
                                    Tool::Ping => self.ping.show(ui),
                                    Tool::Listening => self.listening.show(ui),
                                    Tool::Keys => self.keys.show(ui),
                                    Tool::Wake => self.wake.show(ui),
                                    Tool::Password => self.password.show(ui),
                                }
                            });
                    });
                });
            });
        self.open = open;
        if !open {
            self.close();
        }
    }

    /// Ends all workers and forgets generated or typed secrets.
    fn close(&mut self) {
        self.ports.cancel();
        self.lookup.cancel();
        self.ping.stop();
        self.listening = Default::default();
        self.keys.close();
        self.password.clear();
    }
}
