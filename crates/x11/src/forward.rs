//! A private display for one SSH session. OpenSSH asks for its cookie by running this program
//! as `xauth`, so nothing is written to disk and no other program has to be installed.
use super::{model::Input, server::*};
use anyhow::{Context, Result};
use std::{
    env,
    net::{Ipv4Addr, TcpListener},
    path::{Path, PathBuf},
    sync::mpsc,
};
use zeroize::Zeroizing;

const ANSWER: &str = "SIGNALMAST_XAUTH";

/// Answer as `xauth`. Only OpenSSH, started with a private display, has the variable.
pub fn xauth() {
    let Ok(v) = env::var(ANSWER) else { return };
    let v = Zeroizing::new(v);
    if !env::args().skip(1).any(|a| a == "list") {
        return;
    }
    let done = v.split_once(' ').is_some_and(|(display, cookie)| {
        use std::io::Write;
        let line = Zeroizing::new(format!("{display}  MIT-MAGIC-COOKIE-1  {cookie}\n"));
        std::io::stdout().write_all(line.as_bytes()).is_ok()
    });
    std::process::exit(if done { 0 } else { 1 })
}

pub struct Display {
    run: Running,
    pub number: u16,
    cookie: Zeroizing<String>,
    /// A copy of this program that answers as `xauth`, with its folder.
    copy: Option<(tempfile::TempPath, tempfile::TempDir)>,
}
/// Whether this computer can show X windows without another program.
pub fn built_in() -> bool {
    cfg!(windows)
}
fn listener() -> Result<(TcpListener, u16)> {
    for n in 10..200 {
        if let Ok(l) = TcpListener::bind((Ipv4Addr::LOCALHOST, 6000 + n)) {
            return Ok((l, n));
        }
    }
    // The usual ports can be reserved. Every port above 6000 has a display number.
    for _ in 0..50 {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = l.local_addr()?.port();
        if port > 6000 {
            return Ok((l, port - 6000));
        }
    }
    anyhow::bail!("No free port for X11")
}
impl Display {
    /// Start a display. `primary` also copies text that is only selected.
    #[cfg(windows)]
    pub fn open(name: &str, primary: bool) -> Result<Self> {
        let (listener, number) = listener()?;
        let cookie = super::cookie()?;
        let hex = cookie.iter().map(|b| format!("{b:02x}")).collect();
        let screen = super::native::screen();
        let channel = mpsc::channel();
        let to = channel.0.clone();
        let (name, origin) = (name.to_owned(), screen.origin);
        let run = start(
            listener,
            Config {
                cookie: cookie.to_vec(),
                peer: Ipv4Addr::LOCALHOST.into(),
                rooted: false,
                size: screen.size,
                dpi: screen.dpi,
                monitors: screen.monitors,
                primary,
            },
            channel,
            move || Box::new(super::native::open(to, name, origin)),
        )?;
        Ok(Self {
            run,
            number,
            cookie: Zeroizing::new(hex),
            copy: None,
        })
    }
    #[cfg(not(windows))]
    pub fn open(_: &str, _: bool) -> Result<Self> {
        let _ = (listener, mpsc::channel::<Msg>, super::cookie);
        anyhow::bail!("Use the X server of this computer")
    }
    fn name(&self) -> String {
        format!("127.0.0.1:{}.0", self.number)
    }
    /// Variables for the SSH client. No other program gets the cookie.
    pub fn env(&self) -> Vec<(String, String)> {
        let name = self.name();
        let answer = format!("{name} {}", self.cookie.as_str());
        vec![("DISPLAY".into(), name), (ANSWER.into(), answer)]
    }
    /// Let OpenSSH use this display. Programs are trusted (`-Y`): the limits of untrusted
    /// forwarding stop after 20 minutes and break many programs. A display that no other
    /// session can reach keeps servers apart instead.
    ///
    /// Returns the folder in which OpenSSH has to start, when that matters.
    pub fn options(&mut self, args: &mut Vec<String>) -> Result<Option<PathBuf>> {
        let program = crate::askpass::program().context("Finding Signalmast Terminals")?;
        let (program, folder) = self.answerer(Path::new(&program))?;
        let at = args
            .iter()
            .position(|a| a == "-X")
            .context("No X11 option")?;
        args[at] = "-Y".into();
        // In an option a backslash can start an escape, and quotes keep spaces.
        let option = format!("XAuthLocation=\"{}\"", program.replace('\\', "\\\\"));
        args.splice(at..at, ["-o".to_owned(), option]);
        if folder.is_some() {
            // Without this a key file is relative to the folder of the user, where programs start.
            let key = args.iter().position(|a| a == "-i").map(|i| i + 1);
            if let Some(key) = key.and_then(|i| args.get_mut(i)) {
                let home = env::var_os("USERPROFILE").unwrap_or_default();
                let path = Path::new(&home).join(&*key);
                if path.is_absolute() && path.exists() {
                    *key = path.to_string_lossy().into_owned()
                }
            }
        }
        Ok(folder)
    }
    /// How OpenSSH can start `program` as `xauth`. It passes the path to the command shell in
    /// quotes, but the shell still gives some characters a meaning, and other alphabets get
    /// lost. A path relative to the folder has neither problem.
    fn answerer(&mut self, program: &Path) -> Result<(String, Option<PathBuf>)> {
        let text = program.to_string_lossy();
        if plain(&text) {
            return Ok((text.into_owned(), None));
        }
        let name = program.file_name().unwrap_or_default().to_string_lossy();
        if let Some(folder) = program.parent().filter(|_| !text.starts_with(r"\\")) {
            if plain(&name) && program.is_absolute() {
                return Ok((format!(r".\{name}"), Some(folder.into())));
            }
        }
        // The shell cannot work in a network folder, and the file can have any name.
        let folder = tempfile::Builder::new()
            .prefix("signalmast-x11-")
            .tempdir()?;
        let mut copy = crate::private::file_in(folder.path(), "xauth", ".exe")?;
        std::io::copy(&mut std::fs::File::open(program)?, &mut copy)?;
        // Windows does not start a program that is open for writing.
        let copy = copy.into_temp_path();
        let name = copy.file_name().unwrap_or_default().to_string_lossy();
        let found = (format!(r".\{name}"), Some(folder.path().to_owned()));
        self.copy = Some((copy, folder));
        Ok(found)
    }
    pub fn windows(&self) -> Vec<(u32, String)> {
        lock(&self.run.status).windows.clone()
    }
    pub fn ended(&self) -> bool {
        lock(&self.run.status).ended
    }
    pub fn activate(&self, id: u32) {
        self.run.send(Input::Activate(id))
    }
    pub fn close(&self, id: u32) {
        self.run.send(Input::Close(id))
    }
}
/// Characters that the command shell takes as they are.
fn plain(path: &str) -> bool {
    path.chars()
        .all(|c| c.is_ascii_alphanumeric() || r"\/:._- ".contains(c))
}

#[cfg(any(test, feature = "testing"))]
impl Display {
    /// The port and the cookie, for tests that connect without `ssh`.
    pub fn door(&self) -> (u16, String) {
        (6000 + self.number, self.cookie.to_string())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    #[test]
    fn x11_forwarding_gives_the_cookie_only_in_the_environment() {
        let mut a = Display::open("A", false).unwrap();
        let b = Display::open("B", false).unwrap();
        assert_ne!(a.number, b.number);
        assert_ne!(*a.cookie, *b.cookie);
        assert_eq!(a.cookie.len(), 32);
        let mut args: Vec<String> = ["-p", "22", "-X", "host"].map(String::from).to_vec();
        a.options(&mut args).unwrap();
        assert!(args[3].starts_with("XAuthLocation=\""));
        assert_eq!((&args[4][..], &args[5][..]), ("-Y", "host"));
        assert!(!args.iter().any(|s| s.contains(a.cookie.as_str())));
        assert!(a.env()[1].1.ends_with(a.cookie.as_str()));
    }

    #[test]
    fn x11_answers_from_a_folder_with_any_name() {
        let mut d = Display::open("A", false).unwrap();
        let mut at = |p: &str| d.answerer(Path::new(p));
        let plain = r"C:\Program Files\Signalmast\signalmast-term.exe";
        assert_eq!(at(plain).unwrap(), (plain.into(), None));
        for folder in [r"C:\R&D", r"D:\a^ (b), %PATH%=; @", r"C:\Users\Ren\u{e9}"] {
            let (program, start) = at(&format!(r"{folder}\signalmast-term.exe")).unwrap();
            assert_eq!(program, r".\signalmast-term.exe");
            assert_eq!(start, Some(folder.into()));
        }
        // A strange name of the program needs a copy, which goes away with the display.
        let dir = tempfile::tempdir().unwrap();
        let odd = dir.path().join("R&D (1).exe");
        std::fs::write(&odd, b"program").unwrap();
        let (program, start) = d.answerer(&odd).unwrap();
        let copy = start.unwrap().join(program.trim_start_matches(r".\"));
        assert_eq!(std::fs::read(&copy).unwrap(), b"program");
        assert!(self::plain(&program));
        drop(d);
        assert!(!copy.exists() && !copy.parent().unwrap().exists());
    }
}
