//! Edit a server file through a temporary local copy.
use super::{
    names, transfer,
    worker::{Out, Update},
};
use crate::remote::{Progress, Remote};
use anyhow::{bail, ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, SystemTime},
};

/// Text editors get slow with larger files, and every save uploads the whole file.
const LIMIT: u64 = 256 * 1024 * 1024;

/// Why a file was not opened.
#[derive(Clone, Debug)]
pub struct Refused {
    pub text: String,
    /// Downloading the file is the way out.
    pub download: bool,
}
impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}
impl std::error::Error for Refused {}
fn refused(text: impl Into<String>) -> anyhow::Error {
    let text = text.into();
    Refused {
        text,
        download: true,
    }
    .into()
}

/// The server file at the last download or upload.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Base {
    size: Option<u64>,
    modified: Option<i64>,
    /// The bytes that arrived. A server can tell another size.
    len: u64,
    hash: [u8; 32],
}
/// Hashes what passes. As a writer it also stops after `left` bytes.
struct Hashed<T> {
    inner: T,
    hash: Sha256,
    left: u64,
    over: bool,
}
impl<T> Hashed<T> {
    fn new(inner: T, limit: u64) -> Self {
        Self {
            inner,
            hash: Sha256::new(),
            left: limit,
            over: false,
        }
    }
    fn sum(self) -> [u8; 32] {
        self.hash.finalize().into()
    }
}
impl<T: Write> Write for Hashed<T> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() as u64 > self.left {
            self.over = true;
            return Err(io::Error::other("The file is too large"));
        }
        let n = self.inner.write(data)?;
        self.hash.update(&data[..n]);
        self.left -= n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}
impl<T: Read> Read for Hashed<T> {
    fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(data)?;
        self.hash.update(&data[..n]);
        Ok(n)
    }
}
/// Size and time of the local copy.
pub type Sig = (u64, SystemTime);
pub enum Saved {
    Done {
        base: Option<Base>,
        sig: Sig,
    },
    Copied {
        name: String,
        sig: Sig,
    },
    /// The server file changed or disappeared since the download. Nothing was written.
    Changed {
        gone: bool,
    },
}
pub enum State {
    Opening,
    Watching,
    Uploading,
    Clash { gone: bool },
    Failed(String),
}
pub struct Edit {
    pub id: u64,
    pub remote: String,
    pub local: PathBuf,
    pub state: State,
    pub base: Option<Base>,
    /// Local version that the server has.
    pub synced: Option<Sig>,
    pub again: bool,
    /// A save waits for the next connection.
    pub offline: bool,
    pub progress: Arc<Progress>,
    pub stop: Arc<AtomicBool>,
    pub dir: Option<tempfile::TempDir>,
}
impl Edit {
    pub fn new(id: u64, remote: String) -> Result<Self> {
        let dir = tempfile::Builder::new()
            .prefix("signalmast-edit-")
            .tempdir()?;
        let local = dir
            .path()
            .join(names::safe(names::base(&remote), cfg!(windows)));
        Ok(Self {
            id,
            remote,
            local,
            state: State::Opening,
            base: None,
            synced: None,
            again: false,
            offline: false,
            progress: Default::default(),
            stop: Default::default(),
            dir: Some(dir),
        })
    }
    pub fn unsaved(&self) -> bool {
        self.synced.is_some() && sig(&self.local).is_some_and(|s| Some(s) != self.synced)
    }
}
impl Drop for Edit {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if self.unsaved() {
            if let Some(dir) = self.dir.take() {
                let _ = dir.keep();
            }
        }
    }
}
pub fn sig(path: &Path) -> Option<Sig> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}
fn base(remote: &mut dyn Remote, path: &str) -> Result<Base> {
    let e = remote.stat(path)?;
    ensure!(!e.folder, "This is a folder");
    Ok(Base {
        size: e.size,
        modified: e.modified,
        len: 0,
        hash: [0; 32],
    })
}
fn too_large(limit: u64) -> anyhow::Error {
    refused(format!(
        "This file is larger than {}. Download it to edit it",
        names::size(limit)
    ))
}
/// Download to a new file. The size that the server told before is not a promise.
pub(super) fn fetch(
    remote: &mut dyn Remote,
    path: &str,
    local: &Path,
    progress: &Progress,
    limit: u64,
) -> Result<[u8; 32]> {
    let mut to = Hashed::new(File::create_new(local)?, limit);
    let result = remote.download(path, &mut to, progress);
    if let Err(e) = result {
        let over = to.over;
        drop(to);
        let _ = fs::remove_file(local);
        return Err(if over { too_large(limit) } else { e });
    }
    Ok(to.sum())
}
/// Whether the server file still has the contents of `known`.
fn same(remote: &mut dyn Remote, path: &str, known: &Base) -> Result<bool> {
    let mut to = Hashed::new(io::sink(), known.len);
    match remote.download(path, &mut to, &Progress::default()) {
        Ok(_) => Ok(to.sum() == known.hash),
        Err(_) if to.over => Ok(false),
        Err(e) => Err(e).context("Could not compare the file with the one on the server"),
    }
}

pub fn open(
    remote: &mut dyn Remote,
    path: &str,
    local: &Path,
    progress: &Progress,
) -> Result<(Base, Sig)> {
    // Take the version before the download. A change in between then counts as a conflict.
    let mut base = base(remote, path)?;
    if base.size.unwrap_or(0) > LIMIT {
        return Err(too_large(LIMIT));
    }
    base.hash = fetch(remote, path, local, progress, LIMIT)?;
    base.len = fs::metadata(local)?.len();
    let mut head = Vec::new();
    File::open(local)?.take(8192).read_to_end(&mut head)?;
    // UTF-16 text contains zero bytes and starts with a byte order mark.
    let wide = head.starts_with(&[0xff, 0xfe]) || head.starts_with(&[0xfe, 0xff]);
    if !wide && head.contains(&0) {
        return Err(refused("This is not a text file. Download it to open it"));
    }
    let sig = sig(local).context("Could not read the local copy")?;
    launch(local)?;
    Ok((base, sig))
}
pub fn save(
    remote: &mut dyn Remote,
    path: &str,
    local: &Path,
    known: Option<Base>,
    copy: bool,
) -> Result<Saved> {
    let sig = sig(local).context("The local copy is missing")?;
    let mut file = File::open(local)?;
    let progress = Progress::default();
    if copy {
        let target = transfer::free_name(remote, path, |_| true)?;
        remote.upload(&target, &mut file, sig.0, false, &progress)?;
        return Ok(Saved::Copied {
            name: names::shown(names::base(&target)),
            sig,
        });
    }
    if let Some(known) = known {
        match remote.stat(path) {
            Ok(e) if (e.size, e.modified) == (known.size, known.modified) => {
                // Another file can have the same size and time, for example after a copy that
                // keeps times.
                if !same(remote, path, &known)? {
                    return Ok(Saved::Changed { gone: false });
                }
            }
            Ok(_) => return Ok(Saved::Changed { gone: false }),
            Err(e) => {
                // Tell a missing file from a lost connection.
                if remote.list(&names::parent(path)).is_err() {
                    return Err(e);
                }
                return Ok(Saved::Changed { gone: true });
            }
        }
    }
    let mut from = Hashed::new(file, LIMIT);
    remote.upload(path, &mut from, sig.0, true, &progress)?;
    let hash = from.sum();
    let base = base(remote, path).ok().map(|b| Base {
        hash,
        len: sig.0,
        ..b
    });
    Ok(Saved::Done { base, sig })
}
pub fn watch(id: u64, path: PathBuf, first: Sig, stop: Arc<AtomicBool>, out: Out) {
    thread::spawn(move || {
        let (mut sent, mut last) = (first, first);
        while !stop.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(400));
            // Editors may replace the file, so it can be missing for a moment.
            let Some(now) = sig(&path) else { continue };
            // Wait until the size and time settle.
            if now == last && now != sent {
                sent = now;
                if !out.send(Update::EditChanged(id, now)) {
                    break;
                }
            }
            last = now
        }
    });
}

/// Open a file in a text editor. The file is always an argument, never the program, because
/// opening a downloaded script through the desktop could run it.
pub fn launch(path: &Path) -> Result<()> {
    if signalmast_core::testing::on() {
        return Ok(());
    }
    let mut failure = None;
    for mut cmd in editors(path) {
        match cmd.spawn() {
            Ok(mut child) => {
                thread::spawn(move || child.wait());
                return Ok(());
            }
            Err(e) => failure = Some(e),
        }
    }
    match failure {
        Some(e) => bail!("Could not start a text editor. {e}"),
        None => bail!("No text editor found"),
    }
}
#[cfg(windows)]
fn editors(path: &Path) -> Vec<Command> {
    use std::os::windows::process::CommandExt;
    let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or(r"C:\Windows".into()));
    let query = |args: &[&str]| -> Option<String> {
        let out = Command::new(system.join(r"System32\reg.exe"))
            .arg("query")
            .args(args)
            .creation_flags(0x08000000)
            .output()
            .ok()?;
        registry_value(&String::from_utf8_lossy(&out.stdout))
    };
    // The program that the user chose for .txt files edits every file.
    let chosen = query(&[
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\.txt\UserChoice",
        "/v",
        "ProgId",
    ])
    .filter(|id| !id.contains(['\\', '"']))
    .and_then(|id| query(&[&format!(r"HKCR\{id}\shell\open\command"), "/ve"]))
    .and_then(|line| editor_program(&line.replace("%SystemRoot%", &system.to_string_lossy())));
    chosen
        .into_iter()
        .chain([system.join("System32").join("notepad.exe")])
        .map(|exe| {
            let mut cmd = Command::new(exe);
            cmd.arg(path);
            cmd
        })
        .collect()
}
#[cfg(any(windows, test))]
fn registry_value(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        ["REG_SZ", "REG_EXPAND_SZ"]
            .iter()
            .find_map(|kind| Some(line.split_once(kind)?.1.trim().to_owned()))
            .filter(|v| !v.is_empty())
    })
}
/// Read the program from an association such as `"C:\App\edit.exe" "%1"`.
#[cfg(any(windows, test))]
fn editor_program(line: &str) -> Option<PathBuf> {
    let line = line.trim();
    let program = match line.strip_prefix('"') {
        Some(rest) => rest.split('"').next()?,
        None => &line[..line.to_ascii_lowercase().find(".exe")? + 4],
    };
    let path = PathBuf::from(program);
    let name = path.file_stem()?.to_str()?.to_ascii_lowercase();
    // Interpreters would run the file.
    let runs = [
        "cmd",
        "powershell",
        "pwsh",
        "wscript",
        "cscript",
        "mshta",
        "rundll32",
        "explorer",
        "openwith",
    ];
    (path.is_absolute()
        && program.to_ascii_lowercase().ends_with(".exe")
        && !runs.contains(&name.as_str())
        && path.is_file())
    .then_some(path)
}
#[cfg(target_os = "macos")]
fn editors(path: &Path) -> Vec<Command> {
    // -t selects the default text editor for every file type.
    let mut cmd = Command::new("/usr/bin/open");
    cmd.arg("-t").arg(path);
    vec![cmd]
}
#[cfg(not(any(windows, target_os = "macos")))]
fn editors(path: &Path) -> Vec<Command> {
    let mut list = Vec::new();
    let on_path = |name: &str| {
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .any(|d| d.is_absolute() && d.join(name).is_file())
    };
    let chosen = Command::new("xdg-mime")
        .args(["query", "default", "text/plain"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .filter(|s| s.ends_with(".desktop") && !s.starts_with('-') && on_path("gtk-launch"));
    if let Some(app) = chosen {
        let mut cmd = Command::new("gtk-launch");
        cmd.arg(app).arg(path);
        list.push(cmd);
    }
    for name in [
        "gnome-text-editor",
        "gedit",
        "kate",
        "kwrite",
        "mousepad",
        "xed",
        "pluma",
        "featherpad",
    ] {
        if on_path(name) {
            let mut cmd = Command::new(name);
            cmd.arg(path);
            list.push(cmd);
        }
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finds_the_text_editor_but_no_interpreter() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let exe = |name: &str| -> Result<String> {
            let path = dir.path().join(name);
            File::create(&path)?;
            Ok(path.to_string_lossy().into_owned())
        };
        let edit = exe("My Editor.exe")?;
        let script = exe("wscript.exe")?;
        let output = format!("\r\nHKEY\r\n    (Default)    REG_SZ    \"{edit}\" \"%1\"\r\n\r\n");
        let line = registry_value(&output).unwrap();
        assert_eq!(editor_program(&line), Some(PathBuf::from(&edit)));
        assert_eq!(editor_program(&format!("{edit} %1")), Some(edit.into()));
        assert_eq!(editor_program(&format!("\"{script}\" \"%1\"")), None);
        assert_eq!(editor_program("notepad.exe %1"), None);
        assert_eq!(editor_program(""), None);
        Ok(())
    }
}
