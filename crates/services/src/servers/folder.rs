//! The shared folder. Names from the network never reach anything outside it.
use std::{
    fmt,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

const MAX_ITEMS: usize = 10_000;
/// Unfinished uploads. Clients can neither see nor name these files.
const UNFINISHED: &str = ".signalmast-upload-";

#[derive(Debug, PartialEq)]
pub enum Problem {
    /// Also used for links and unusual names, so a client learns nothing about them.
    Missing,
    ReadOnly,
    Exists,
    TooLarge,
    Failed(String),
}
impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Self::Missing => "Not found",
            Self::ReadOnly => "Uploads are not allowed",
            Self::Exists => "The file exists already",
            Self::TooLarge => "The file is larger than this server accepts",
            Self::Failed(text) => text,
        })
    }
}
impl From<io::Error> for Problem {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => Self::Missing,
            io::ErrorKind::AlreadyExists => Self::Exists,
            _ => Self::Failed(format!("Disk error: {}", e.kind())),
        }
    }
}
pub type Result<T> = std::result::Result<T, Problem>;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rules {
    pub uploads: bool,
    pub replace: bool,
    /// Largest upload in bytes.
    pub largest: u64,
}

pub struct Item {
    pub name: String,
    pub folder: bool,
    pub size: u64,
    pub modified: SystemTime,
}

pub struct Folder {
    /// Free of links, as reported by the system.
    root: PathBuf,
    pub rules: Rules,
}

/// Windows gives these names a special meaning in every folder and with every extension.
fn device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end();
    let stem = stem.to_uppercase();
    if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "CLOCK$"].contains(&stem.as_str()) {
        return true;
    }
    ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|n| {
            let mut chars = n.chars();
            matches!(chars.next(), Some('0'..='9' | '¹' | '²' | '³')) && chars.next().is_none()
        })
    })
}

/// One plain file name. The same rules apply on every system.
pub fn plain(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.ends_with(['.', ' '])
        && !name.starts_with(' ')
        && !name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        && !name.chars().any(char::is_control)
        && !name.starts_with(UNFINISHED)
        && !device(name)
}

/// The path of an open file as the system knows it: no links and no short 8.3 names.
#[cfg(windows)]
fn actual(file: &File, _: &Path) -> io::Result<PathBuf> {
    use std::os::windows::{ffi::OsStringExt, io::AsRawHandle};
    use windows::Win32::{
        Foundation::HANDLE,
        Storage::FileSystem::{GetFinalPathNameByHandleW, FILE_NAME_NORMALIZED},
    };
    let mut text = vec![0u16; 1024];
    loop {
        // SAFETY: the handle stays open during the call and the buffer has the given length.
        let n = unsafe {
            GetFinalPathNameByHandleW(
                HANDLE(file.as_raw_handle()),
                &mut text,
                FILE_NAME_NORMALIZED,
            )
        } as usize;
        if n == 0 {
            return Err(io::Error::last_os_error());
        }
        if n < text.len() {
            return Ok(std::ffi::OsString::from_wide(&text[..n]).into());
        }
        text.resize(n + 1, 0);
    }
}
#[cfg(unix)]
fn actual(file: &File, path: &Path) -> io::Result<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let real = fs::canonicalize(path)?;
    let (a, b) = (file.metadata()?, fs::symlink_metadata(&real)?);
    if (a.dev(), a.ino()) != (b.dev(), b.ino()) {
        return Err(io::ErrorKind::NotFound.into());
    }
    Ok(real)
}

fn same(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    } else {
        a == b
    }
}

fn open_folder(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0200_0000); // FILE_FLAG_BACKUP_SEMANTICS opens folders too.
    }
    options.open(path)
}

impl Folder {
    pub fn new(path: &Path, rules: Rules) -> anyhow::Result<Self> {
        use anyhow::{ensure, Context};
        ensure!(
            path.is_absolute(),
            "Choose the folder to share, or enter its full path"
        );
        let root = fs::canonicalize(path)
            .with_context(|| format!("Cannot open {}. Choose another folder", path.display()))?;
        ensure!(root.is_dir(), "{} is not a folder", path.display());
        // The vault, the session list and the macros are kept beside the program.
        let own = std::env::current_exe().and_then(fs::canonicalize);
        ensure!(
            !own.is_ok_and(|exe| exe.starts_with(&root)),
            "This folder contains Signalmast and its settings. Choose a folder with only the files you want to share"
        );
        Ok(Self { root, rules })
    }

    /// The path of existing or new content, after a check of every name. No part is a link.
    fn locate(&self, parts: &[String]) -> Result<PathBuf> {
        let mut path = self.root.clone();
        for (i, part) in parts.iter().enumerate() {
            if !plain(part) {
                return Err(Problem::Missing);
            }
            path.push(part);
            match fs::symlink_metadata(&path) {
                // Junctions count as links as well.
                Ok(info) if info.file_type().is_symlink() => return Err(Problem::Missing),
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound && i + 1 == parts.len() => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(path)
    }

    /// Something could have changed since the names were checked, so ask about the open file.
    fn verify(&self, file: &File, path: &Path) -> Result<()> {
        if same(&actual(file, path)?, path) {
            Ok(())
        } else {
            Err(Problem::Missing)
        }
    }

    fn folder(&self, parts: &[String]) -> Result<PathBuf> {
        let path = self.locate(parts)?;
        if !fs::symlink_metadata(&path)?.is_dir() {
            return Err(Problem::Missing);
        }
        self.verify(&open_folder(&path)?, &path)?;
        Ok(path)
    }

    pub fn list(&self, parts: &[String]) -> Result<Vec<Item>> {
        let mut items = Vec::new();
        for entry in fs::read_dir(self.folder(parts)?)?.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let Ok(info) = entry.metadata() else { continue };
            if !plain(&name) || !(info.is_dir() || info.is_file()) {
                continue;
            }
            items.push(item(name, &info));
            if items.len() == MAX_ITEMS {
                break;
            }
        }
        items.sort_by_cached_key(|i| (!i.folder, i.name.to_lowercase()));
        Ok(items)
    }

    pub fn info(&self, parts: &[String]) -> Result<Item> {
        let path = self.locate(parts)?;
        let info = fs::symlink_metadata(&path)?;
        if info.is_dir() {
            self.folder(parts)?;
        } else {
            self.open(parts)?;
        }
        Ok(item(parts.last().cloned().unwrap_or_default(), &info))
    }

    pub fn open(&self, parts: &[String]) -> Result<(File, Item)> {
        let path = self.locate(parts)?;
        if !fs::symlink_metadata(&path)?.is_file() {
            return Err(Problem::Missing);
        }
        let file = File::open(&path)?;
        self.verify(&file, &path)?;
        let info = file.metadata()?;
        Ok((file, item(parts.last().cloned().unwrap_or_default(), &info)))
    }

    /// The file appears under its name only after [`Upload::finish`].
    pub fn create(&self, parts: &[String]) -> Result<Upload> {
        if !self.rules.uploads {
            return Err(Problem::ReadOnly);
        }
        let Some((_, above)) = parts.split_last() else {
            return Err(Problem::Missing);
        };
        let target = self.locate(parts)?;
        let above = self.folder(above)?;
        match fs::symlink_metadata(&target) {
            Ok(info) if !info.is_file() || !self.rules.replace => return Err(Problem::Exists),
            // This also refuses a short name of an existing file.
            Ok(_) => drop(self.open(parts)?),
            Err(_) => {}
        }
        let temp = tempfile::Builder::new()
            .prefix(UNFINISHED)
            .tempfile_in(above)?;
        Ok(Upload {
            temp,
            target,
            written: 0,
            rules: self.rules,
        })
    }

    pub fn make_folder(&self, parts: &[String]) -> Result<()> {
        if !self.rules.uploads {
            return Err(Problem::ReadOnly);
        }
        let Some((_, above)) = parts.split_last() else {
            return Err(Problem::Exists);
        };
        let target = self.locate(parts)?;
        self.folder(above)?;
        Ok(fs::create_dir(target)?)
    }
}

fn item(name: String, info: &fs::Metadata) -> Item {
    Item {
        name,
        folder: info.is_dir(),
        size: if info.is_dir() { 0 } else { info.len() },
        modified: info.modified().unwrap_or(SystemTime::UNIX_EPOCH),
    }
}

/// An unfinished upload disappears when it is dropped.
pub struct Upload {
    temp: tempfile::NamedTempFile,
    target: PathBuf,
    written: u64,
    rules: Rules,
}
impl Upload {
    pub fn write(&mut self, data: &[u8]) -> Result<()> {
        self.written += data.len() as u64;
        if self.written > self.rules.largest {
            return Err(Problem::TooLarge);
        }
        self.temp.write_all(data).map_err(|e| match e.kind() {
            io::ErrorKind::StorageFull => Problem::Failed("The disk is full".into()),
            _ => e.into(),
        })
    }
    pub fn finish(self) -> Result<u64> {
        if self.rules.replace {
            self.temp.persist(&self.target)
        } else {
            self.temp.persist_noclobber(&self.target)
        }
        .map_err(|e| Problem::from(e.error))?;
        Ok(self.written)
    }
}
