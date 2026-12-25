//! Microsoft's control against the independent server in tests/lab/rdp. Ignored in a normal run,
//! see tests/lab/rdp/README.md.
use super::*;
use std::{io::Write, path::PathBuf, process::*, sync::atomic::*};
use windows::Win32::Foundation::{BOOL, LPARAM, WPARAM};

struct Lab {
    server: Child,
    log: PathBuf,
    port: u16,
    _dir: tempfile::TempDir,
}
impl Lab {
    fn start() -> Self {
        let exe =
            std::env::var_os("SIGNALMAST_RDP_LAB").expect("SIGNALMAST_RDP_LAB names the server");
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log.jsonl");
        let server = Command::new(exe)
            .arg(&log)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lab = Self {
            server,
            log,
            port: 0,
            _dir: dir,
        };
        let end = Instant::now() + Duration::from_secs(10);
        while lab.port == 0 {
            assert!(Instant::now() < end, "The server did not start");
            std::thread::sleep(Duration::from_millis(20));
            if let Some(e) = lab.events("ready").first() {
                lab.port = e["port"].as_u64().unwrap() as u16
            }
        }
        lab
    }
    fn events(&self, name: &str) -> Vec<serde_json::Value> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .filter(|v| v["event"] == name)
            .collect()
    }
    fn tell(&mut self, command: &str) {
        writeln!(self.server.stdin.as_mut().unwrap(), "{command}").unwrap()
    }
    fn profile(&self) -> Profile {
        Profile {
            host: "127.0.0.1".into(),
            port: self.port,
            user: "lab".into(),
            ..Default::default()
        }
    }
}
impl Drop for Lab {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}
static WARNINGS: AtomicU32 = AtomicU32::new(0);
/// The certificate warning runs its own message loop, so another thread answers Yes. It never
/// ticks "Don't ask me again".
fn accept_certificates() {
    unsafe extern "system" fn look(w: HWND, _: LPARAM) -> BOOL {
        let mut process = 0;
        GetWindowThreadProcessId(w, Some(&mut process));
        if process == std::process::id() && IsWindowVisible(w).as_bool() {
            if let Ok(yes) = GetDlgItem(w, 14004) {
                WARNINGS.fetch_add(1, Ordering::SeqCst);
                let _ = PostMessageW(yes, BM_CLICK, WPARAM(0), LPARAM(0));
            }
        }
        true.into()
    }
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        std::thread::spawn(|| loop {
            std::thread::sleep(Duration::from_millis(300));
            let _ = unsafe { EnumWindows(Some(look), LPARAM(0)) };
        });
    });
}
fn until(h: &mut Host, what: &str, mut done: impl FnMut(&mut Host) -> bool) {
    let end = Instant::now() + Duration::from_secs(40);
    while !done(h) {
        assert!(Instant::now() < end, "No {what}. State: {:?}", h.state());
        pump(20);
        h.settle();
    }
}
fn pump(ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        unsafe {
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}
fn connect(parent: &Window, p: &Profile, password: &str) -> Result<Host> {
    let h = Host::create(
        parent.0,
        p,
        [0, 0, 800, 600],
        Some(password),
        &Default::default(),
    )?;
    invoke(&h.control, "Connect", DISPATCH_METHOD, &mut [])?;
    Ok(h)
}

#[test]
#[ignore = "requires SIGNALMAST_RDP_LAB"]
fn live_rdp_session() -> Result<()> {
    accept_certificates();
    let mut lab = Lab::start();
    let parent = parent_window()?;
    let mut h = connect(&parent, &lab.profile(), "not-this-one")?;
    let mut reason = String::new();
    until(&mut h, "failed login", |h| match h.state() {
        State::Ended(r) => {
            reason = r;
            true
        }
        _ => false,
    });
    println!("wrong password: {reason}");
    assert!(reason.contains("password is not correct"), "{reason}");
    drop(h);

    let p = Profile {
        rdp_simple: true,
        rdp_program: "example.exe".into(),
        rdp_folder: r"C:\Example".into(),
        ..lab.profile()
    };
    let mut h = connect(&parent, &p, "signalmast-lab")?;
    until(&mut h, "login", |h| {
        h.events.login.get() && h.state() == State::Connected
    });
    // The server accepts the password hash first. Then Windows asks about the certificate, and
    // only after a Yes it sends the password.
    let warned = WARNINGS.load(Ordering::SeqCst) > 0;
    assert!(warned, "No certificate warning");
    let client = lab.events("client").pop().context("No client data")?;
    assert_eq!(client["shell"], "example.exe");
    assert_eq!(client["work_dir"], r"C:\Example");
    let effects = client["performance"].as_str().unwrap();
    assert!(effects.contains("WALLPAPER") && !effects.contains("COMPOSITION"));

    h.place([0, 0, 1003, 701]);
    until(&mut h, "resize", |_| !lab.events("layout").is_empty());
    let layout = lab.events("layout").pop().unwrap();
    assert_eq!(layout["size"], serde_json::json!([1000, 701]));

    // The scales of monitors at 100, 150 and 200 percent, as the server receives them.
    for (dpi, desktop, device) in [(96, 100, 100), (144, 150, 140), (192, 200, 180)] {
        let n = lab.events("layout").len();
        let size = Size::new(1200, 900, dpi);
        until(&mut h, "scale", |h| {
            // The control can refuse a change that follows another one closely.
            pump(300);
            let _ = h.resize(size);
            lab.events("layout").len() > n
        });
        let l = lab.events("layout").pop().unwrap();
        assert_eq!(l["size"], serde_json::json!([1200, 900]));
        assert_eq!(
            (&l["desktop_scale"], &l["device_scale"]),
            (&desktop.into(), &device.into())
        );
        h.size = size;
        h.wanted = size;
    }

    // Full screen uses the whole monitor and returns to the tab.
    h.full_screen()?;
    until(&mut h, "full screen", |h| h.events.full.get());
    let screen = h.target(0, 0);
    let last = |lab: &Lab| lab.events("layout").pop().unwrap()["size"].clone();
    let full = serde_json::json!([screen.width, screen.height]);
    until(&mut h, "full size", |_| last(&lab) == full);
    h.full_screen()?;
    until(&mut h, "tab", |h| !h.events.full.get());
    until(&mut h, "tab size", |_| {
        last(&lab) == serde_json::json!([1000, 701])
    });

    // Another window can take over the running session.
    let logins = lab.events("client").len();
    let other = parent_window()?;
    let raw = std::num::NonZeroIsize::new(other.0 .0 as isize).unwrap();
    assert!(h.attach(RawWindowHandle::Win32(
        raw_window_handle::Win32WindowHandle::new(raw)
    )));
    h.place([0, 0, 900, 500]);
    until(&mut h, "size in the other window", |_| {
        last(&lab) == serde_json::json!([900, 500])
    });
    assert_eq!(lab.events("client").len(), logins, "It connected again");

    lab.tell("drop");
    until(&mut h, "lost connection", |h| h.state() == State::Retrying);
    until(&mut h, "reconnection", |h| h.state() == State::Connected);
    assert_eq!(lab.events("client").last().unwrap()["auto_reconnect"], true);

    lab.tell("end");
    until(&mut h, "end", |h| matches!(h.state(), State::Ended(_)));
    println!("server end: {:?}", h.state());
    Ok(())
}

#[test]
#[ignore = "requires SIGNALMAST_RDP_LAB"]
fn live_rdp_closes_completely() -> Result<()> {
    accept_certificates();
    let lab = Lab::start();
    let parent = parent_window()?;
    let count = || {
        let mut n = 0;
        unsafe {
            extern "system" {
                fn GetProcessHandleCount(p: *mut c_void, n: *mut u32) -> i32;
                fn GetCurrentProcess() -> *mut c_void;
            }
            GetProcessHandleCount(GetCurrentProcess(), &mut n);
        }
        n
    };
    let mut seen = Vec::new();
    for _ in 0..10 {
        let logins = lab.events("picture").len();
        let mut h = connect(&parent, &lab.profile(), "signalmast-lab")?;
        until(&mut h, "picture", |h| {
            h.events.login.get() && lab.events("picture").len() > logins
        });
        let events = h.events.clone();
        drop(h);
        pump(1500);
        assert_eq!(Rc::strong_count(&events), 1);
        assert!(unsafe { GetWindow(parent.0, GW_CHILD) }.is_err());
        seen.push(count());
    }
    println!("handles after each close: {seen:?}");
    assert_eq!(lab.events("gone").len(), lab.events("tcp").len());
    // Microsoft's control keeps about 65 handles for every connection, in any host program and
    // even when the server refuses. More than that would be ours.
    assert!(seen[9] < seen[1] + 8 * 100, "{seen:?}");
    Ok(())
}
