//! Drive the whole app against independent servers. Start tests/lab/lab.py first, see
//! docs/development.md. These tests are ignored in a normal run.
use super::*;
use egui_kittest::{kittest::Queryable, Harness};
use std::time::Instant;

const PASSWORD: &str = "correct horse";

struct Lab {
    h: Harness<'static, App>,
    ports: serde_json::Value,
    dir: PathBuf,
}
fn lab() -> Lab {
    let dir = PathBuf::from(
        std::env::var("SIGNALMAST_LAB").expect("SIGNALMAST_LAB names the lab folder"),
    );
    let ports = serde_json::from_slice(&std::fs::read(dir.join("lab.json")).unwrap()).unwrap();
    let h = Harness::builder()
        .with_size([1150., 745.])
        .build_eframe(|cc| {
            let app = App {
                locked: true,
                ..Default::default()
            };
            app.display.apply(&cc.egui_ctx);
            app
        });
    Lab { h, ports, dir }
}
impl Lab {
    fn open(&mut self, kind: Kind, service: &str, edit: impl FnOnce(&mut Profile)) {
        let mut p = Profile {
            name: "Lab".into(),
            kind,
            host: "127.0.0.1".into(),
            port: self.ports[service].as_u64().unwrap_or(0) as u16,
            user: "lab".into(),
            ..Default::default()
        };
        edit(&mut p);
        self.h.state_mut().launch(p);
        assert_eq!(self.h.state().error, "");
    }
    fn until(&mut self, what: &str, mut done: impl FnMut(&mut Harness<'static, App>) -> bool) {
        let end = Instant::now() + Duration::from_secs(120);
        loop {
            self.h.step();
            if done(&mut self.h) {
                return;
            }
            if Instant::now() >= end {
                let state = match self.h.state_mut().tabs.last_mut().map(|t| &mut t.term) {
                    Some(View::Shell(t)) => t.text(),
                    _ => format!("{:?}", self.h.kittest_state().root()),
                };
                panic!("no {what}\n{state}")
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    fn shows(&mut self, text: &'static str) {
        self.until(text, |h| shell(h).text().contains(text))
    }
    fn label(&mut self, text: &'static str) {
        self.until(text, |h| {
            h.query_all_by_label_contains(text).next().is_some()
        })
    }
    fn send(&mut self, text: &str) {
        shell(&mut self.h).send(text)
    }
    /// Answer the host key and password questions of a file tab.
    fn sign_in(&mut self) {
        self.label("Trust");
        self.h.get_by_label("Trust").click();
        self.until("password field", |h| {
            h.query_by_role(egui::accesskit::Role::PasswordInput)
                .is_some()
        });
        self.password()
    }
    fn password(&mut self) {
        let field = self.h.get_by_role(egui::accesskit::Role::PasswordInput);
        field.focus();
        self.h.step();
        self.h
            .get_by_role(egui::accesskit::Role::PasswordInput)
            .type_text(PASSWORD);
        self.h.step();
        self.h.press_key(egui::Key::Enter);
        self.h.step();
    }
    fn drop_file(&mut self, name: &str, size: usize) -> PathBuf {
        let local = self.dir.join(name);
        std::fs::write(&local, vec![7u8; size]).unwrap();
        let input = self.h.input_mut();
        input
            .events
            .push(egui::Event::PointerMoved(egui::pos2(700., 400.)));
        input.dropped_files.push(egui::DroppedFile {
            path: Some(local.clone()),
            ..Default::default()
        });
        self.h.step();
        self.h.input_mut().dropped_files.clear();
        local
    }
}
fn shell<'a>(h: &'a mut Harness<'static, App>) -> &'a mut Terminal {
    match &mut h.state_mut().tabs.last_mut().unwrap().term {
        View::Shell(t) => t,
        _ => panic!("not a terminal"),
    }
}

#[test]
#[ignore = "requires tests/lab/lab.py"]
fn live_ssh_terminal() {
    let mut lab = lab();
    lab.open(Kind::Ssh, "ssh", |_| {});
    lab.shows("continue connecting");
    lab.send("yes\r");
    lab.shows("assword:");
    lab.send(&format!("{PASSWORD}\r"));
    lab.shows("Welcome");
    lab.send("hello\r");
    lab.shows("you said hello");
    assert_eq!(shell(&mut lab.h).folder().as_deref(), Some("/docs"));
    let start = Instant::now();
    lab.send("flood\r");
    // Reading the whole history at every step would take longer than the output itself.
    lab.until("flood done", |h| shell(h).visible().contains("flood done"));
    println!("200,000 lines over SSH: {:?}", start.elapsed());
    let start = Instant::now();
    let size = shell(&mut lab.h).text().len();
    println!("history of {size} bytes copied in {:?}", start.elapsed());
    lab.send("exit\r");
    lab.until("ended session", |h| shell(h).exited());
    lab.label("Reconnect");
}
#[test]
#[ignore = "requires tests/lab/lab.py"]
fn live_ssh_startup_command() {
    let mut lab = lab();
    lab.open(Kind::Ssh, "ssh", |p| {
        p.startup = "echo it's \"quoted\"".into();
        p.startup_exit = true
    });
    lab.shows("continue connecting");
    lab.send("yes\r");
    lab.shows("assword:");
    lab.send(&format!("{PASSWORD}\r"));
    lab.shows("ran echo it's \"quoted\"");
}
#[test]
#[ignore = "requires tests/lab/lab.py"]
fn live_tunnel_carries_data() {
    use std::io::{Read, Write};
    let mut lab = lab();
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    let target = lab.ports["telnet"].as_u64().unwrap() as u16;
    lab.open(Kind::LocalForward, "ssh", |p| {
        p.bind_port = port;
        p.target_host = "127.0.0.1".into();
        p.target_port = target
    });
    lab.shows("continue connecting");
    lab.send("yes\r");
    lab.shows("assword:");
    lab.send(&format!("{PASSWORD}\r"));
    let mut socket = None;
    lab.until("tunnel", |_| {
        socket = std::net::TcpStream::connect(("127.0.0.1", port)).ok();
        socket.is_some()
    });
    let mut socket = socket.unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    socket.write_all(b"x").unwrap();
    let mut b = [0; 19];
    socket.read_exact(&mut b).unwrap();
    assert!(b.ends_with(b"login: "));
}
#[test]
#[ignore = "requires tests/lab/lab.py"]
fn live_telnet() {
    let mut lab = lab();
    lab.open(Kind::Telnet, "telnet", |_| {});
    lab.shows("login:");
    lab.send("abc\r");
    lab.shows("telnet says hi abc");
}
#[test]
#[ignore = "requires tests/lab/lab.py"]
fn live_sftp() {
    let mut lab = lab();
    lab.open(Kind::Sftp, "ssh", |_| {});
    let start = Instant::now();
    lab.sign_in();
    println!("signed in over SSH: {:?}", start.elapsed());
    lab.label("readme.txt");
    println!("listed over SSH: {:?}", start.elapsed());
    let local = lab.drop_file("sftp drop.bin", 3_000_001);
    let there = lab.dir.join("files").join("sftp drop.bin");
    lab.until("uploaded file", |_| {
        std::fs::metadata(&there).is_ok_and(|m| m.len() == 3_000_001)
    });
    println!("uploaded over SSH: {:?}", start.elapsed());
    lab.label("sftp drop.bin");
    assert_eq!(std::fs::read(local).unwrap(), std::fs::read(there).unwrap());
}
#[test]
#[ignore = "requires tests/lab/lab.py"]
fn live_ftp() {
    let mut lab = lab();
    lab.open(Kind::Ftp, "ftp", |_| {});
    lab.until("password field", |h| {
        h.query_by_role(egui::accesskit::Role::PasswordInput)
            .is_some()
    });
    lab.password();
    lab.label("readme.txt");
    lab.drop_file("ftp drop.bin", 700_001);
    let there = lab.dir.join("files").join("ftp drop.bin");
    lab.until("uploaded file", |_| {
        std::fs::metadata(&there).is_ok_and(|m| m.len() == 700_001)
    });
    lab.label("ftp drop.bin");
}
#[test]
#[ignore = "requires tests/lab/lab.py"]
fn live_s3() {
    let mut lab = lab();
    let endpoint = format!("http://127.0.0.1:{}", lab.ports["s3"]);
    lab.open(Kind::AwsS3, "none", |p| {
        p.host = "s3://lab-bucket/docs".into();
        p.user.clear();
        p.s3_endpoint = endpoint
    });
    lab.label("a file+é.txt");
    lab.drop_file("s3 drop+1.bin", 400_001);
    lab.label("s3 drop+1.bin");
}
#[test]
#[ignore = "requires tests/lab/lab.py"]
fn live_vnc() {
    let mut lab = lab();
    lab.open(Kind::Vnc, "vnc", |_| {});
    lab.label("Connected, 320 x 200");
}
/// A saved login to a server that is not trusted yet: the user confirms the host key in the
/// terminal and the vault answers the password.
#[test]
#[ignore = "requires tests/lab/lab.py"]
fn live_ssh_saved_password() {
    let mut lab = lab();
    let p = Profile {
        name: "Lab".into(),
        kind: Kind::Ssh,
        host: "127.0.0.1".into(),
        port: lab.ports["ssh"].as_u64().unwrap() as u16,
        ..Default::default()
    };
    let login = |password: &str| {
        let mut c = vault::Credential::default();
        c.username = "lab".into();
        c.password = password.into();
        c
    };
    lab.h.state_mut().connect(p.clone(), Some(login(PASSWORD)));
    assert_eq!(lab.h.state().error, "");
    lab.shows("continue connecting");
    lab.send("yes\r");
    lab.shows("Welcome");
    assert!(!shell(&mut lab.h).text().contains(PASSWORD));
    // An outdated password: the user can type the right one.
    lab.h.state_mut().connect(p, Some(login("old")));
    lab.shows("assword:");
    lab.send(&format!("{PASSWORD}\r"));
    lab.shows("Welcome");
    assert!(!shell(&mut lab.h).text().contains(PASSWORD));
}

/// Mosh with a private key from the vault. Run the live tests of `signalmast-mosh` first, with the same
/// variables, because they answer the question about the host key.
#[test]
#[ignore = "requires sshd and mosh-server"]
fn mosh_real_server_with_a_saved_login() {
    let var = |name| std::env::var(name).unwrap_or_else(|_| panic!("Set {name}"));
    let mut p = Profile {
        kind: Kind::Mosh,
        host: "127.0.0.1".into(),
        port: var("SIGNALMAST_MOSH_PORT").parse().unwrap(),
        user: var("SIGNALMAST_MOSH_USER"),
        identity: var("SIGNALMAST_MOSH_KEY"),
        identities_only: true,
        ..Default::default()
    };
    let mut login = vault::Credential::default();
    login.username = std::mem::take(&mut p.user);
    login.private_key = std::fs::read_to_string(std::mem::take(&mut p.identity)).unwrap();
    let mut app = App::default();
    app.connect(p, Some(login));
    assert_eq!(app.error, "");
    let end = Instant::now() + Duration::from_secs(40);
    loop {
        let View::Shell(term) = &mut app.tabs[0].term else {
            panic!("not a terminal")
        };
        let text = term.text();
        if text.trim_end().ends_with('$') && !text.contains("MOSH") {
            break;
        }
        assert!(Instant::now() < end && !term.exited(), "no prompt\n{text}");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(app);
    mosh::finish();
}
