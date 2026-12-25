//! Common interface behind the graphical file browser. SFTP, FTP and S3 implement it.
//! Calls block and always run on the browser's worker thread, never on the UI thread.
use anyhow::{bail, Result};
use std::{
    io::{Read, Write},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, MutexGuard,
    },
};
use zeroize::Zeroizing;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub name: String,
    pub folder: bool,
    pub link: bool,
    pub size: Option<u64>,
    /// Unix time in seconds.
    pub modified: Option<i64>,
    /// Unix permission bits (0o7777).
    pub mode: Option<u32>,
    /// Two names of the same folder have the same value. Few servers tell it.
    pub id: Option<String>,
}
/// Whether a name is taken, as far as the server tells.
#[derive(Clone, Debug, PartialEq)]
pub enum Presence {
    Found(Entry),
    Missing,
    /// The server does not let Signalmast see it. An upload could replace a file.
    Unknown,
}
/// The answer of `Remote::enter`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Inside {
    /// A real folder. Its contents belong to it.
    Folder,
    /// It was an empty folder or a link, and it is deleted now.
    Removed,
}
/// The login of one file tab. It stays in memory while the tab is open, so that Reconnect does
/// not ask again. Only a login that the server accepted is used a second time.
#[derive(Clone, Default)]
pub struct Login(Arc<Mutex<Held>>);
#[derive(Default)]
struct Held {
    user: String,
    secret: Zeroizing<String>,
    vault: bool,
    proven: bool,
    gone: bool,
}
impl Login {
    /// `vault` tells that the secret came from the vault and must go when the vault locks.
    pub fn new(secret: Zeroizing<String>, vault: bool) -> Self {
        Self(Arc::new(Mutex::new(Held {
            secret,
            vault,
            ..Default::default()
        })))
    }
    fn held(&self) -> MutexGuard<'_, Held> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// The user name, when the user typed one, and the secret. Both can be empty.
    pub fn get(&self) -> (String, Zeroizing<String>) {
        let held = self.held();
        (held.user.clone(), held.secret.clone())
    }
    /// The user typed this. It is not proven yet.
    pub fn offer(&self, user: &str, secret: &Zeroizing<String>) {
        let mut held = self.held();
        if !held.gone {
            held.user = user.into();
            held.secret = secret.clone();
            held.proven = false
        }
    }
    /// The server accepted the login.
    pub fn prove(&self) {
        self.held().proven = true
    }
    /// Forget a login that never worked. Call this before another attempt.
    pub fn retry(&self) {
        let mut held = self.held();
        if !held.proven {
            held.user.clear();
            held.secret = Default::default()
        }
    }
    /// The vault is locked. Returns true when this login came from it.
    pub fn forget_vault(&self) -> bool {
        let mut held = self.held();
        if held.vault {
            held.gone = true;
            held.secret = Default::default()
        }
        held.vault
    }
    pub fn from_vault(&self) -> bool {
        self.held().vault
    }
    pub fn gone(&self) -> bool {
        self.held().gone
    }
    /// The next connection needs the vault again.
    pub fn needs_vault(&self) -> bool {
        let held = self.held();
        held.vault && (held.gone || !held.proven)
    }
    pub fn clear(&self) {
        let mut held = self.held();
        held.gone = true;
        held.user.clear();
        held.secret = Default::default()
    }
}
/// What the server supports. The browser hides other actions.
#[derive(Clone, Copy, Debug, Default)]
pub struct Features {
    pub mkdir: bool,
    pub rename: bool,
    pub remove: bool,
    pub chmod: bool,
}
/// Shared with the UI. Implementations call `add` per chunk and stop when it fails.
#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
    pub cancel: AtomicBool,
}
impl Progress {
    pub fn add(&self, bytes: usize) -> Result<()> {
        self.done.fetch_add(bytes as u64, Ordering::Relaxed);
        if self.cancel.load(Ordering::Relaxed) {
            bail!("Canceled")
        }
        Ok(())
    }
}
/// Ask the user a question from the worker thread. An error means the user canceled.
pub trait Ask: Send {
    fn ask(&self, question: &str, secret: bool) -> Result<Zeroizing<String>>;
}
/// Paths use `/` separators. The first `list` receives "." and returns the start directory.
pub trait Remote: Send {
    fn features(&self) -> Features;
    /// Return the canonical absolute path and its entries without "." and "..".
    fn list(&mut self, path: &str) -> Result<(String, Vec<Entry>)>;
    fn stat(&mut self, path: &str) -> Result<Entry>;
    /// Ask before an upload or rename. An error of `stat` counts as missing here, because
    /// `upload` without `overwrite` refuses to replace a file. A server without such an upload
    /// needs its own answer.
    fn presence(&mut self, path: &str) -> Result<Presence> {
        Ok(self.stat(path).map_or(Presence::Missing, Presence::Found))
    }
    /// Like `list`, for recursive work: links to folders must be marked when the server can
    /// tell them apart at all.
    fn walk(&mut self, path: &str) -> Result<(String, Vec<Entry>)> {
        self.list(path)
    }
    /// The user chose this folder. Is it known to be a link?
    fn is_link(&mut self, _path: &str) -> Result<bool> {
        Ok(false)
    }
    /// Called before the contents of a folder are deleted. Fails when it may be a link, because
    /// the contents of another folder would go.
    fn enter(&mut self, _path: &str) -> Result<Inside> {
        Ok(Inside::Folder)
    }
    /// A more exact modification time than the listing has.
    fn modified(&mut self, _path: &str) -> Option<i64> {
        None
    }
    fn set_modified(&mut self, _path: &str, _time: i64) -> Result<()> {
        bail!("This server cannot change the modification time")
    }
    fn download(&mut self, path: &str, to: &mut dyn Write, progress: &Progress) -> Result<u64>;
    /// `size` is the exact source length. Without `overwrite`, an existing file is an error.
    fn upload(
        &mut self,
        path: &str,
        from: &mut dyn Read,
        size: u64,
        overwrite: bool,
        progress: &Progress,
    ) -> Result<u64>;
    fn mkdir(&mut self, _path: &str) -> Result<()> {
        bail!("Creating folders is not supported here")
    }
    /// Whether `rename` also takes folders. Object stores have none that they could rename.
    fn renames_folders(&self) -> bool {
        true
    }
    fn rename(&mut self, _from: &str, _to: &str) -> Result<()> {
        bail!("Renaming is not supported here")
    }
    /// Remove one file or one empty folder. The browser handles recursion.
    fn remove(&mut self, _path: &str, _folder: bool) -> Result<()> {
        bail!("Deleting is not supported here")
    }
    fn chmod(&mut self, _path: &str, _mode: u32) -> Result<()> {
        bail!("Permissions are not supported here")
    }
}
/// Runs on the worker thread and may ask for credentials.
pub type Connector = Box<dyn FnOnce(&dyn Ask) -> Result<Box<dyn Remote>> + Send>;
