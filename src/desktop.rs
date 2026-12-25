//! Session recovery.
use super::*;
use sha2::{Digest, Sha256};

/// Fields added after 0.7, 0.8 and 0.11 count only when they are used, so tabs remembered by those
/// versions still match.
pub fn fingerprint(p: &Profile) -> String {
    let text = |p: &Profile| serde_json::to_string(p).expect("serializable profile");
    let usual = text(&Profile::default());
    let mut s = text(p);
    let after = |last: &str| usual.find(last).map(|n| n + last.len());
    let added = [
        usual.find(",\"startup\":"),
        after("\"s3_endpoint\":\"\""),
        after("\"rdp_folder\":\"\""),
    ];
    if let Some(n) = added
        .into_iter()
        .flatten()
        .find_map(|at| s.strip_suffix(&usual[at..]).map(str::len))
    {
        s.truncate(n);
        s.push('}')
    }
    format!("{:x}", Sha256::digest(s))
}
fn path() -> std::path::PathBuf {
    store::file("workspace.json")
}
pub fn previous() -> Vec<String> {
    std::fs::read(path())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}
impl App {
    pub fn remember_tabs(&mut self) {
        if self.capture.is_some() || !self.display.remember {
            return;
        }
        let mut ids = Vec::new();
        for t in self.tabs.iter().filter(|t| t.owner.is_none()) {
            let id = fingerprint(&t.profile);
            if t.profile.kind == Kind::Local
                && id
                    == fingerprint(&Profile {
                        kind: Kind::Local,
                        ..Default::default()
                    })
            {
                ids.push("local".to_string())
            } else if self
                .profiles
                .iter()
                .any(|p| p.name == t.profile.name && fingerprint(p) == id)
            {
                ids.push(id)
            }
        }
        if let Err(e) = store::atomic(&path(), &serde_json::to_vec(&ids).unwrap()) {
            self.error = format!("Could not save session recovery: {e}")
        }
    }
    pub fn forget_tabs(&mut self) {
        self.previous.clear();
        if self.capture.is_none() && path().exists() {
            if let Err(e) = store::atomic(&path(), b"[]") {
                self.error = format!("Could not clear session recovery: {e}")
            }
        }
    }
    pub fn recover(&mut self, ctx: &egui::Context) {
        let mut open = !dialogs::escape(ctx);
        let mut selected = None;
        dialogs::window("Recover previous sessions", 430.)
            .open(&mut open)
            .show(ctx, |ui| {
                dialogs::scroll(ui, 0., |ui| {
                    if !self.display.remember {
                        ui.label("Remember saved sessions and local terminal tabs on this device?");
                        ui.weak(
                        "Signalmast stores profile fingerprints beside the program. It never saves \
                         terminal contents. You choose which connections to start again.",
                    );
                        if appearance::primary(ui, "Enable session recovery").clicked() {
                            let mut next = self.display.clone();
                            next.remember = true;
                            match next.save() {
                                Ok(()) => {
                                    self.display = next;
                                    self.remember_tabs();
                                    self.recovery = false
                                }
                                Err(e) => self.error = format!("Could not save settings: {e}"),
                            }
                        }
                        return;
                    }
                    ui.label(
                    "Reopen a tab from the previous run. Changed and missing profiles are skipped.",
                );
                    let mut n = 0;
                    let available: std::collections::HashMap<_, _> =
                        self.profiles.iter().map(|p| (fingerprint(p), p)).collect();
                    let local = Profile {
                        kind: Kind::Local,
                        ..Default::default()
                    };
                    for (i, key) in self.previous.iter().enumerate() {
                        let p = if key == "local" {
                            &local
                        } else if let Some(p) = available.get(key) {
                            *p
                        } else {
                            continue;
                        };
                        n += 1;
                        ui.horizontal(|ui| {
                            if ui.button("Reopen").clicked() {
                                selected = Some((i, p.clone()))
                            }
                            ui.strong(title(p));
                            ui.label(&p.host);
                        });
                    }
                    if n == 0 {
                        ui.weak("No matching tabs from a previous run.");
                    }
                    ui.separator();
                    if ui.button("Clear history").clicked() {
                        self.forget_tabs()
                    }
                })
            });
        if !open {
            self.recovery = false
        }
        if let Some((i, p)) = selected {
            self.recovery = false;
            self.previous.remove(i);
            self.launch(p)
        }
    }
}
#[test]
fn tabs_remembered_by_0_7_are_found() {
    // Written by 0.7, which had no fields after serial_flow.
    let old = r##"{"name":"Lab/Web","color":"","kind":"Ssh","host":"web.invalid","port":0,"user":"","identity":"","jump":"","bind_port":0,"target_host":"","target_port":0,"fullscreen":false,"x11":false,"login":"","terminal_font":0.0,"rdp_width":0,"rdp_height":0,"rdp_admin":false,"rdp_clipboard":false,"rdp_drives":false,"rdp_audio":false,"shell":"","keepalive":0,"compression":false,"agent":false,"baud":0,"notes":"","connect_timeout":0,"ipv4_only":false,"identities_only":false,"serial_parity":"","serial_stop_bits":0,"serial_data_bits":0,"serial_flow":""}"##;
    let mut p: Profile = serde_json::from_str(old).unwrap();
    assert_eq!(fingerprint(&p), format!("{:x}", Sha256::digest(old)));
    // Written by 0.8, which ended at s3_endpoint.
    p.rdp_printers = true;
    let newer = format!(
        "{},{}}}",
        old.trim_end_matches('}'),
        r#""startup":"","startup_exit":false,"rdp_printers":true,"rdp_smartcards":false,"rdp_gateway":"","vnc_view_only":false,"ftp_tls":false,"s3_region":"","s3_endpoint":"""#
    );
    assert_eq!(fingerprint(&p), format!("{:x}", Sha256::digest(newer)));
    p.rdp_printers = false;
    p.startup = "htop".into();
    let one = fingerprint(&p);
    p.startup = "top".into();
    assert_ne!(one, fingerprint(&p));
}
#[test]
fn recovery_excludes_modified_targets() {
    let p = Profile {
        host: "one.invalid".into(),
        ..Default::default()
    };
    let mut q = p.clone();
    q.host = "two.invalid".into();
    assert_ne!(fingerprint(&p), fingerprint(&q));
    assert!(!fingerprint(&p).contains("one.invalid"));
}

/// Remembered tabs are found by this value. A new field in `Profile` must not change it for
/// sessions that do not use the field, or updating Signalmast forgets the open tabs.
#[test]
fn fingerprints_stay_the_same_in_every_version() {
    let p = |edit: fn(&mut Profile)| {
        let mut p = Profile {
            name: "Office/Web".into(),
            host: "web.example.org".into(),
            user: "alex".into(),
            ..Default::default()
        };
        edit(&mut p);
        fingerprint(&p)[..16].to_owned()
    };
    let now = [
        p(|_| {}),
        p(|p| p.startup = "top".into()),
        p(|p| p.s3_endpoint = "https://s3.example.org".into()),
        p(|p| p.ftp_implicit = true),
    ];
    assert_eq!(
        now,
        [
            "39b99d9370b3372b",
            "60f5a4c2dc1dfff8",
            "60161fa520116244",
            "e820cbdf9a8493e6"
        ]
    );
}
