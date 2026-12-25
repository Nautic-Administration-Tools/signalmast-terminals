//! The X server and XDMCP tabs driven through the whole app.
use super::*;
use egui::{Event, Pos2};
use egui_kittest::{kittest::Queryable, Harness};
use std::time::Instant;
use x11::Desktop;

fn open(port: u16) -> Harness<'static, App> {
    let mut h = Harness::builder()
        .with_size([1150., 745.])
        .build_eframe(|cc| {
            let app = App {
                locked: true,
                ..Default::default()
            };
            app.display.apply(&cc.egui_ctx);
            app
        });
    h.state_mut().launch(Profile {
        name: "Unix".into(),
        kind: Kind::Xdmcp,
        host: "127.0.0.1".into(),
        port,
        ..Default::default()
    });
    assert_eq!(h.state().error, "");
    h
}
fn wait(h: &mut Harness<'static, App>, seconds: u64, label: &str) {
    let end = Instant::now() + Duration::from_secs(seconds);
    while h.query_by_label_contains(label).is_none() {
        h.step();
        std::thread::sleep(Duration::from_millis(20));
        assert!(Instant::now() < end, "no {label}")
    }
}
fn desktop<'a>(h: &'a Harness<'static, App>) -> &'a Desktop {
    match &h.state().tabs[0].term {
        View::Screen(d) => d,
        _ => panic!("no XDMCP tab"),
    }
}
fn save(h: &Harness<'static, App>, name: &str) {
    let Ok(dir) = std::env::var("SIGNALMAST_X11_OUT") else {
        return;
    };
    let (rgb, w, height) = desktop(h).picture().unwrap();
    let path = std::path::Path::new(&dir).join(name);
    let kind = image::ExtendedColorType::Rgb8;
    image::save_buffer(path, &rgb, w, height, kind).unwrap()
}
fn settle(h: &mut Harness<'static, App>, ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        h.step();
        std::thread::sleep(Duration::from_millis(15))
    }
}

/// SIGNALMAST_XDMCP is the UDP port of tests/lab/xdm.py, which opens twm and xterm.
#[test]
#[ignore = "requires the display manager of the lab"]
fn x11_live_xdmcp_session() {
    let port = std::env::var("SIGNALMAST_XDMCP").unwrap().parse().unwrap();
    let mut h = open(port);
    wait(&mut h, 40, "Connected,");
    wait(&mut h, 1, "Not encrypted");
    settle(&mut h, 12_000);
    save(&h, "xdmcp-1.png");
    let area = h.get_by_label("Remote screen").raw_bounds().unwrap();
    // Over the terminal at 50,60 on the remote screen.
    let at = Pos2::new(area.x0 as f32 + 200., area.y0 as f32 + 200.);
    h.input_mut().events.push(Event::PointerMoved(at));
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        settle(&mut h, 200)
    }
    h.input_mut()
        .events
        .push(Event::Text("echo $((6*7)) > \"$XDM_OUT\"".into()));
    settle(&mut h, 500);
    h.input_mut().events.push(Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    });
    settle(&mut h, 2000);
    save(&h, "xdmcp-2.png");
    h.set_size(egui::vec2(900., 600.));
    settle(&mut h, 2000);
    save(&h, "xdmcp-3.png");
    h.input_mut().events.push(Event::Text("exit".into()));
    h.input_mut().events.push(Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    });
    wait(&mut h, 60, "The server ended the session")
}
#[test]
fn x11_xdmcp_says_when_no_server_answers() {
    // Bound, but it never answers.
    let deaf = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let mut h = open(deaf.local_addr().unwrap().port());
    wait(&mut h, 30, "does not answer on UDP port");
    assert!(desktop(&h).exited())
}

/// The smallest X client: it signs in and asks questions that need an answer.
#[cfg(windows)]
struct Client(std::net::TcpStream);
#[cfg(windows)]
impl Client {
    fn at(port: u16, cookie: &str) -> Self {
        use std::io::{Read, Write};
        let name = b"MIT-MAGIC-COOKIE-1";
        let mut m = vec![b'l', 0, 11, 0, 0, 0, name.len() as u8, 0, 16, 0, 0, 0];
        m.extend(name);
        m.extend([0, 0]);
        m.extend(
            (0..32)
                .step_by(2)
                .map(|i| u8::from_str_radix(&cookie[i..i + 2], 16).unwrap()),
        );
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        s.write_all(&m).unwrap();
        let mut head = [0; 8];
        s.read_exact(&mut head).unwrap();
        assert_eq!(head[0], 1, "the display refused the cookie");
        let mut rest = vec![0; 4 * usize::from(u16::from_le_bytes([head[6], head[7]]))];
        s.read_exact(&mut rest).unwrap();
        Self(s)
    }
    /// GetInputFocus and its answer.
    fn ask(&mut self) -> std::io::Result<()> {
        use std::io::{Read, Write};
        self.0.write_all(&[43, 0, 1, 0])?;
        let mut reply = [0; 32];
        self.0.read_exact(&mut reply)?;
        assert_eq!(reply[0], 1);
        Ok(())
    }
    fn sync(&mut self) {
        self.ask().unwrap()
    }
    fn cut(&mut self) -> bool {
        self.ask().is_err()
    }
}

/// SIGNALMAST_X11_SSH is `port;key file;command`, for a server on this computer that runs as
/// the current user. SIGNALMAST_TEST_ASKPASS is a built signalmast-term.exe.
#[cfg(windows)]
#[test]
#[ignore = "requires an SSH server with X11 forwarding"]
fn x11_live_forwarding_through_ssh() {
    let v = std::env::var("SIGNALMAST_X11_SSH").unwrap();
    let v: Vec<&str> = v.splitn(3, ';').collect();
    let mut h = Harness::builder()
        .with_size([1150., 745.])
        .build_eframe(|cc| {
            let app = App {
                locked: true,
                ..Default::default()
            };
            app.display.apply(&cc.egui_ctx);
            app
        });
    h.state_mut().launch(Profile {
        name: "Lab".into(),
        kind: Kind::Ssh,
        host: "127.0.0.1".into(),
        port: v[0].parse().unwrap(),
        user: std::env::var("USERNAME").unwrap(),
        identity: v[1].into(),
        identities_only: true,
        startup: v[2].into(),
        startup_exit: true,
        x11: true,
        ..Default::default()
    });
    assert_eq!(h.state().error, "");
    let wait = |h: &mut Harness<'static, App>, label: &str| {
        let end = Instant::now() + Duration::from_secs(60);
        while h.query_by_label(label).is_none() {
            h.step();
            std::thread::sleep(Duration::from_millis(20));
            if Instant::now() > end {
                let View::Shell(t) = &h.state().tabs[0].term else {
                    unreachable!()
                };
                panic!("no {label}: {}", t.text())
            }
        }
    };
    wait(&mut h, "X11 ready");
    wait(&mut h, "X11: 1 window");
    std::thread::sleep(Duration::from_secs(5));
    let list = x11::native::probe::windows();
    println!("{list:?}");
    assert!(list[0].1.ends_with("(Lab)"));
    let View::Shell(t) = &h.state().tabs[0].term else {
        unreachable!()
    };
    println!("{}", t.text());
    if let Ok(dir) = std::env::var("SIGNALMAST_X11_OUT") {
        for (i, w) in x11::native::probe::windows().iter().enumerate() {
            let (x, y, p) = x11::native::probe::capture(w.0);
            let rgb: Vec<u8> = p
                .iter()
                .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8])
                .collect();
            let path = std::path::Path::new(&dir).join(format!("ssh-{i}.png"));
            let kind = image::ExtendedColorType::Rgb8;
            image::save_buffer(path, &rgb, x as u32, y as u32, kind).unwrap()
        }
    }
    // The program keeps its window when the terminal gets a window of its own.
    let tab = h.state().tabs[0].id;
    h.ctx.set_embed_viewports(false);
    let ctx = h.ctx.clone();
    h.state_mut().detach(tab, None, &ctx);
    std::thread::sleep(Duration::from_secs(1));
    assert!(h.state().tabs[0].window.is_some());
    assert_eq!(h.state().tabs[0].x11.as_ref().unwrap().windows().len(), 1);
    assert_eq!(x11::native::probe::windows().len(), list.len());
    h.state_mut().close_now(&[tab]);
    std::thread::sleep(Duration::from_secs(2));
    assert!(x11::native::probe::windows().is_empty());
}

#[cfg(windows)]
#[test]
fn x11_display_follows_its_tab_and_ends_with_it() {
    let mut h = Harness::builder().build_eframe(|cc| {
        let app = App {
            locked: true,
            ..Default::default()
        };
        app.display.apply(&cc.egui_ctx);
        app
    });
    // Nothing listens there. The display belongs to the tab, also when the login fails.
    h.state_mut().launch(Profile {
        name: "Lab".into(),
        kind: Kind::Ssh,
        host: "127.0.0.1".into(),
        port: 1,
        x11: true,
        ..Default::default()
    });
    let tab = h.state().tabs[0].id;
    assert!(matches!(h.state().tabs[0].term, View::Shell(_)));
    let (port, hex) = h.state().tabs[0].x11.as_ref().unwrap().door();
    let mut c = Client::at(port, &hex);
    c.sync();
    h.ctx.set_embed_viewports(false);
    let ctx = h.ctx.clone();
    h.state_mut().detach(tab, None, &ctx);
    assert!(h.state().tabs[0].window.is_some());
    c.sync();
    h.state_mut().attach(tab);
    c.sync();
    h.state_mut().close_now(&[tab]);
    assert!(c.cut());
    let free = (0..100).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(50));
        std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
    });
    assert!(free, "the port stays open")
}
