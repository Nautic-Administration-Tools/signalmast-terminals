//! Overview of saved SSH tunnels with their running state.
use crate::{protocol::Kind, protocol::Profile, title, App};
use eframe::egui;
use std::net::{Ipv4Addr, TcpListener};

const KINDS: [(Kind, &str, &str, &str); 3] = [
    (
        Kind::LocalForward,
        "New local forward",
        "Local forward: a port on this computer reaches a service behind the SSH server.",
        "this PC :8080  ==SSH==>  gateway  -->  db:5432",
    ),
    (
        Kind::RemoteForward,
        "New remote forward",
        "Remote forward: a port on the SSH server reaches a service this computer can see.",
        "gateway :8080  ==SSH==>  this PC  -->  db:5432",
    ),
    (
        Kind::DynamicForward,
        "New SOCKS proxy",
        "SOCKS proxy: programs set to this proxy browse as if they were on the SSH server.",
        "program  -->  this PC :1080  ==SSH==>  gateway  -->  any host",
    ),
];

fn forward(kind: Kind) -> bool {
    KINDS.iter().any(|k| k.0 == kind)
}

fn address(host: &str, port: u16) -> String {
    let host = host.trim().trim_start_matches('[').trim_end_matches(']');
    let host = if host.is_empty() { "?" } else { host };
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// Where the listening end is, as seen from the machine that listens.
fn listening(p: &Profile) -> String {
    format!("localhost:{}", p.bind_port)
}

pub fn route(p: &Profile) -> String {
    let server = if p.port == 0 || p.port == 22 {
        match p.host.trim() {
            "" => "?".into(),
            host => host.to_owned(),
        }
    } else {
        address(&p.host, p.port)
    };
    let via = match p.jump.trim() {
        "" => server.clone(),
        jump => format!("{} -> {server}", jump.replace(',', " -> ")),
    };
    let target = address(&p.target_host, p.target_port);
    match p.kind {
        Kind::RemoteForward => format!("{} on {via} -> this PC -> {target}", listening(p)),
        Kind::DynamicForward => format!("{} (SOCKS) -> {via} -> any host", listening(p)),
        _ => format!("{} -> {via} -> {target}", listening(p)),
    }
}

fn same(a: &Profile, b: &Profile) -> bool {
    a.kind == b.kind
        && a.name == b.name
        && a.host == b.host
        && a.port == b.port
        && a.user == b.user
        && a.jump == b.jump
        && a.login == b.login
        && a.bind_port == b.bind_port
        && a.target_host == b.target_host
        && a.target_port == b.target_port
}

/// Why a tunnel cannot listen on this port, if it cannot. Does not connect anywhere.
fn port_state(port: u16) -> String {
    if port == 0 {
        return "no port set".into();
    }
    match TcpListener::bind((Ipv4Addr::LOCALHOST, port)) {
        Ok(_) => format!("Port {port} is free"),
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => format!("Port {port} is in use"),
        Err(_) => format!("Port {port} cannot be used"),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Stopped,
    Running(usize),
    Ended(usize),
}

enum Action {
    Start,
    Stop(usize),
    Show(usize),
    Edit,
    Duplicate,
}

impl App {
    fn tunnel_state(&mut self, p: &Profile) -> State {
        let mut state = State::Stopped;
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            if same(&tab.profile, p) {
                if !tab.term.exited() {
                    return State::Running(i);
                }
                state = State::Ended(i);
            }
        }
        state
    }

    pub fn running_tunnels(&mut self) -> usize {
        let tunnels = self.tabs.iter_mut().filter(|t| forward(t.profile.kind));
        tunnels
            .filter_map(|t| (!t.term.exited()).then_some(()))
            .count()
    }
    /// Shown while `self.tunnels` is true.
    pub fn tunnel_manager(&mut self, ctx: &egui::Context) {
        let mut open = self.tunnels;
        egui::Window::new("SSH tunnels")
            .open(&mut open)
            .default_size([780., 420.])
            .max_width(crate::dialogs::breadth(ctx))
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(ctx.screen_rect().center())
            .collapsible(false)
            .show(ctx, |ui| {
                crate::dialogs::scroll(ui, 0., |ui| self.tunnel_list(ui))
            });
        self.tunnels &= open;
    }

    fn tunnel_list(&mut self, ui: &mut egui::Ui) {
        // Dialogs hold indexes into the sessions and tabs, so wait for them to close.
        let busy = self.edit.is_some()
            || self.delete.is_some()
            || !self.closing.is_empty()
            || self.pending.is_some()
            || self.manager;
        ui.horizontal(|ui| {
            for (kind, button, help, _) in KINDS {
                if ui
                    .add_enabled(!busy, egui::Button::new(button))
                    .on_hover_text(help)
                    .clicked()
                {
                    self.new_session(kind);
                }
            }
        });
        ui.collapsing("What do the tunnel types do?", |ui| {
            for (_, _, help, diagram) in KINDS {
                ui.label(help);
                ui.monospace(diagram);
                ui.add_space(4.);
            }
            ui.weak("Listening ports accept connections from the listening machine only.");
        });
        if !self.error.is_empty() {
            ui.colored_label(ui.visuals().error_fg_color, &self.error);
        }
        ui.separator();
        let saved: Vec<_> = self
            .profiles
            .iter()
            .enumerate()
            .filter(|(_, p)| forward(p.kind))
            .map(|(i, p)| (i, p.clone()))
            .collect();
        if saved.is_empty() {
            ui.label("No saved tunnels. Create one with a button above, then choose Save session.");
            return;
        }
        let checks = egui::Id::new("tunnel port check");
        let mut checked: Option<(usize, String)> = ui.data(|d| d.get_temp(checks));
        let mut chosen = None;
        egui::ScrollArea::both().max_height(300.).show(ui, |ui| {
            egui::Grid::new("tunnels")
                .striped(true)
                .spacing([14., 10.])
                .show(ui, |ui| {
                    for heading in ["Name", "Route", "State", "Actions"] {
                        ui.strong(heading);
                    }
                    ui.end_row();
                    for (index, p) in &saved {
                        let state = self.tunnel_state(p);
                        ui.add(egui::Label::new(title(p)).extend());
                        ui.add(egui::Label::new(route(p)).extend());
                        ui.horizontal(|ui| {
                            match state {
                                State::Running(_) => ui
                                    .colored_label(ui.visuals().hyperlink_color, "Running")
                                    .on_hover_text(
                                        "The SSH process is alive. Its tab shows any prompt or error.",
                                    ),
                                State::Ended(_) => ui
                                    .colored_label(ui.visuals().warn_fg_color, "Ended")
                                    .on_hover_text("Open the tab to see why it ended."),
                                State::Stopped => ui.add(egui::Label::new(egui::RichText::new("Stopped").weak()).extend()),
                            };
                            if let Some((i, text)) = &checked {
                                if i == index {
                                    ui.small(text);
                                }
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.add_enabled_ui(!busy, |ui| {
                                match state {
                                    State::Running(tab) => {
                                        if ui.button("Stop").clicked() {
                                            chosen = Some((*index, Action::Stop(tab)));
                                        }
                                    }
                                    _ => {
                                        if ui.button("Start").clicked() {
                                            chosen = Some((*index, Action::Start));
                                        }
                                    }
                                }
                                if let State::Running(tab) | State::Ended(tab) = state {
                                    if ui.button("Go to tab").clicked() {
                                        chosen = Some((*index, Action::Show(tab)));
                                    }
                                }
                                if ui.button("Edit").clicked() {
                                    chosen = Some((*index, Action::Edit));
                                }
                            });
                            ui.menu_button("More", |ui| {
                                let remote = p.kind == Kind::RemoteForward;
                                if ui
                                    .add_enabled(!busy, egui::Button::new("Duplicate"))
                                    .clicked()
                                {
                                    chosen = Some((*index, Action::Duplicate));
                                    ui.close_menu();
                                }
                                if ui
                                    .button("Copy address")
                                    .on_hover_text(if remote {
                                        format!("{}, used on the SSH server", listening(p))
                                    } else {
                                        format!("{}, used on this computer", listening(p))
                                    })
                                    .clicked()
                                {
                                    ui.ctx().copy_text(listening(p));
                                    ui.close_menu();
                                }
                                if !remote
                                    && ui
                                        .button("Check port")
                                        .on_hover_text("Is the local listening port free?")
                                        .clicked()
                                {
                                    checked = Some((*index, port_state(p.bind_port)));
                                    ui.close_menu();
                                }
                            });
                        });
                        ui.end_row();
                    }
                });
        });
        if let Some(checked) = checked {
            ui.data_mut(|d| d.insert_temp(checks, checked));
        }
        let Some((index, action)) = chosen else {
            return;
        };
        let Some(profile) = self.profiles.get(index).cloned() else {
            return;
        };
        match action {
            Action::Start => self.launch(profile),
            Action::Stop(tab) => {
                if let Some(id) = self.tabs.get(tab).map(|t| t.id) {
                    self.close(vec![id])
                }
            }
            Action::Show(tab) => {
                if tab < self.tabs.len() {
                    self.activate(tab)
                }
            }
            Action::Edit => {
                self.error.clear();
                self.edit = Some((Some(index), profile));
            }
            Action::Duplicate => {
                let mut copy = profile;
                copy.name = format!("{} copy", title(&copy));
                let mut all = self.profiles.clone();
                all.push(copy);
                if self.save(all) {
                    self.error.clear();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{kittest::Queryable, Harness};

    fn tunnel(name: &str, kind: Kind) -> Profile {
        Profile {
            name: name.into(),
            kind,
            host: "gateway".into(),
            bind_port: 8080,
            target_host: "db".into(),
            target_port: 5432,
            ..Default::default()
        }
    }

    #[test]
    fn routes_read_in_the_direction_of_traffic() {
        assert_eq!(
            route(&tunnel("a", Kind::LocalForward)),
            "localhost:8080 -> gateway -> db:5432"
        );
        assert_eq!(
            route(&tunnel("a", Kind::RemoteForward)),
            "localhost:8080 on gateway -> this PC -> db:5432"
        );
        assert_eq!(
            route(&tunnel("a", Kind::DynamicForward)),
            "localhost:8080 (SOCKS) -> gateway -> any host"
        );
        let p = Profile {
            jump: "one,two".into(),
            port: 2222,
            target_host: "::1".into(),
            ..tunnel("a", Kind::LocalForward)
        };
        assert_eq!(
            route(&p),
            "localhost:8080 -> one -> two -> gateway:2222 -> [::1]:5432"
        );
    }

    #[test]
    fn port_state_sees_a_local_listener() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        assert_eq!(port_state(port), format!("Port {port} is in use"));
        drop(listener);
        assert_eq!(port_state(port), format!("Port {port} is free"));
    }

    #[test]
    fn manager_lists_tunnels_and_edits_the_saved_one() {
        let mut h = Harness::builder().with_size([1150., 745.]).build_state(
            |ctx, app: &mut App| app.tunnel_manager(ctx),
            App {
                tunnels: true,
                locked: true,
                profiles: vec![
                    Profile {
                        name: "Web".into(),
                        kind: Kind::Ssh,
                        ..Default::default()
                    },
                    tunnel("Database", Kind::LocalForward),
                ],
                ..Default::default()
            },
        );
        h.run();
        assert!(h.query_by_label("Database").is_some());
        assert!(h.query_by_label("Web").is_none());
        assert!(h
            .query_by_label("localhost:8080 -> gateway -> db:5432")
            .is_some());
        assert!(h.query_by_label("Stopped").is_some());
        let middle = |name| {
            let r = h.get_by_label(name).raw_bounds().unwrap();
            (r.y0 + r.y1) / 2.
        };
        for name in ["Database", "Stopped"] {
            let off = middle(name) - middle("Start");
            assert!(off.abs() < 1.5, "{name} is {off} points off the row");
        }
        h.get_by_label("More").click();
        h.run();
        h.get_by_label("Duplicate").click();
        h.run();
        // A locked catalog must not change.
        assert_eq!(h.state().profiles.len(), 2);
        assert!(h.state().error.contains("Refresh the catalog"));
        h.get_by_label("Edit").click();
        h.run();
        let edit = h.state().edit.as_ref().unwrap();
        assert_eq!(edit.0, Some(1));
        assert_eq!(edit.1.name, "Database");
    }
}
