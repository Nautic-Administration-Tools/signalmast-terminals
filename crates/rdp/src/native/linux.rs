//! FreeRDP in an X11 window.
use super::*;
use crate::terminal::Terminal;
use anyhow::Context;
use x11_dl::xlib::{Display, Window, Xlib};
#[test]
#[ignore = "requires Xvfb and xfreerdp"]
fn x11_lifecycle() -> Result<()> {
    let lib = Xlib::open()?;
    let display = unsafe { (lib.XOpenDisplay)(std::ptr::null()) };
    assert!(!display.is_null());
    let root = unsafe { (lib.XDefaultRootWindow)(display) };
    let parent = RawWindowHandle::Xlib(raw_window_handle::XlibWindowHandle::new(root));
    let p = Profile {
        kind: crate::protocol::Kind::Rdp,
        host: "127.0.0.1".into(),
        port: 1,
        ..Default::default()
    };
    let mut host = Host::new(parent, &p, [0, 0, 800, 600], None, &Default::default())?;
    host.place([12, 20, 700, 500]);
    let s = &host.surface;
    let mut attrs: x11_dl::xlib::XWindowAttributes = unsafe { std::mem::zeroed() };
    unsafe {
        (lib.XGetWindowAttributes)(s.display, s.id, &mut attrs);
    }
    assert_eq!((attrs.width, attrs.height, attrs.map_state), (700, 500, 2));
    host.hide();
    let s = &host.surface;
    unsafe {
        (lib.XGetWindowAttributes)(s.display, s.id, &mut attrs);
    }
    assert_eq!(attrs.map_state, 0);
    drop(host);
    unsafe {
        (lib.XCloseDisplay)(display);
    }
    Ok(())
}
struct Surface {
    lib: Xlib,
    display: *mut Display,
    id: Window,
}
impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            (self.lib.XDestroyWindow)(self.display, self.id);
            (self.lib.XCloseDisplay)(self.display);
        }
    }
}
struct VaultClient(std::process::Child);
impl Drop for VaultClient {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
pub struct Host {
    pub console: Option<Terminal>,
    client: Option<VaultClient>,
    surface: Surface,
}
impl Host {
    pub fn state(&mut self) -> State {
        let ended = self
            .client
            .as_mut()
            .is_some_and(|c| matches!(c.0.try_wait(), Ok(Some(_))));
        if ended {
            State::Ended("FreeRDP exited. Reconnect without a saved password to see its messages or to review a server certificate.".into())
        } else {
            State::Connected
        }
    }
    /// FreeRDP follows the window size itself. Its output and exit are polled.
    pub fn settle(&mut self) -> bool {
        true
    }
    /// An X11 surface stays with its first window.
    pub fn attach(&mut self, _: RawWindowHandle) -> bool {
        false
    }
    pub fn park(&mut self) -> Result<()> {
        self.hide();
        Ok(())
    }
    pub fn focused(&self) -> bool {
        false
    }
    pub fn released(&self) -> bool {
        false
    }
    pub fn release(&self) {}
    pub fn focus(&self) {}
    pub fn enable(&self, _: bool) {}
    pub fn cut(&self, _: &[[i32; 4]]) {}
    pub fn new(
        parent: RawWindowHandle,
        p: &Profile,
        [x, y, w, h]: [i32; 4],
        password: Option<&str>,
        _: &egui::Context,
    ) -> Result<Self> {
        let id = match parent {
            RawWindowHandle::Xlib(v) => v.window,
            RawWindowHandle::Xcb(v) => v.window.get() as _,
            _ => bail!(
                "Embedded RDP requires X11. Start Signalmast under X11 or use External client."
            ),
        };
        let (_, mut args) = command(p)?;
        let exe = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .filter(|p| p.is_absolute())
            .flat_map(|d| ["xfreerdp3", "xfreerdp"].map(|n| d.join(n)))
            .find(|p| p.is_file())
            .context("Install xfreerdp3 or xfreerdp to embed RDP.")?;
        let lib = Xlib::open()?;
        let surface = unsafe {
            let display = (lib.XOpenDisplay)(std::ptr::null());
            if display.is_null() {
                bail!("Cannot open the X11 display")
            }
            let child = (lib.XCreateSimpleWindow)(display, id, x, y, w as _, h as _, 0, 0, 0);
            (lib.XSync)(display, 0);
            Surface {
                lib,
                display,
                id: child,
            }
        };
        args.retain(|a| a != "/f" && !a.starts_with("/size:"));
        args.extend([
            format!("/parent-window:{}", surface.id),
            format!("/size:{}x{}", w.max(640), h.max(480)),
            "/dynamic-resolution".into(),
        ]);
        if let Some(secret) = password {
            use std::io::Write;
            use std::process::{Command, Stdio};
            anyhow::ensure!(
                !p.user.trim().is_empty(),
                "Enter the RDP username to use a vault password"
            );
            anyhow::ensure!(
                !secret.contains(['\r', '\n', '\0']) && secret.len() <= 510,
                "This password cannot be passed to FreeRDP through stdin"
            );
            // Force the password read before any interactive prompts. No PTY echo,
            // inherited output, command-line password or certificate auto-acceptance.
            let mut client = VaultClient(
                Command::new(exe)
                    .args(args)
                    .arg("/from-stdin:force")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()?,
            );
            let mut stdin = client
                .0
                .stdin
                .take()
                .context("Missing private FreeRDP pipe")?;
            stdin.write_all(secret.as_bytes())?;
            stdin.write_all(b"\n")?;
            drop(stdin);
            Ok(Self {
                console: None,
                client: Some(client),
                surface,
            })
        } else {
            args.push("/from-stdin".into());
            let console =
                Terminal::spawn(exe.to_str().context("Unsupported FreeRDP path")?, &args)?;
            Ok(Self {
                console: Some(console),
                client: None,
                surface,
            })
        }
    }
    pub fn place(&mut self, [x, y, w, h]: [i32; 4]) {
        let s = &self.surface;
        unsafe {
            (s.lib.XMoveResizeWindow)(s.display, s.id, x, y, w as _, h as _);
            (s.lib.XMapRaised)(s.display, s.id);
            (s.lib.XFlush)(s.display);
        }
    }
    pub fn hide(&mut self) {
        let s = &self.surface;
        unsafe {
            (s.lib.XUnmapWindow)(s.display, s.id);
            (s.lib.XFlush)(s.display);
        }
    }
}
