//! Files beside the program: safe replacement, and locks shared by all Signalmast programs.
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// A file beside the program.
pub fn base(name: &str) -> PathBuf {
    std::env::current_exe()
        .expect("Executable location")
        .with_file_name(name)
}
/// A setting from the environment. Before 0.15 the names started with `HARBOR_`.
pub fn setting(name: &str) -> Option<String> {
    let var = |start: &str| std::env::var(format!("{start}_{name}")).ok();
    var("SIGNALMAST").or_else(|| var("HARBOR"))
}
/// Settings live beside the program. Tests get a temporary folder per thread.
pub fn file(name: &str) -> PathBuf {
    #[cfg(any(test, feature = "testing"))]
    if crate::testing::on() {
        thread_local!(static DIR: tempfile::TempDir = tempfile::tempdir().unwrap());
        return DIR.with(|d| d.path().join(name));
    }
    base(name)
}
pub fn atomic(path: &Path, b: &[u8]) -> Result<()> {
    let mut f = tempfile::NamedTempFile::new_in(path.parent().context("Missing directory")?)?;
    f.write_all(b)?;
    f.as_file().sync_all()?;
    replace(f, path)
}
/// Windows refuses to replace a file while another program has it open, such as a second Signalmast,
/// a virus scanner or OneDrive. They need only a moment.
pub fn replace(mut f: tempfile::NamedTempFile, path: &Path) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(1);
    loop {
        match f.persist(path) {
            Ok(_) => return Ok(()),
            Err(e)
                if cfg!(windows)
                    && e.error.kind() == std::io::ErrorKind::PermissionDenied
                    && Instant::now() < end =>
            {
                f = e.file;
                std::thread::sleep(Duration::from_millis(10))
            }
            Err(e) => return Err(e.error.into()),
        }
    }
}
/// Open a file that another Signalmast may be replacing. Windows refuses that for a moment.
pub fn open(path: &Path) -> std::io::Result<fs::File> {
    let end = Instant::now() + Duration::from_secs(1);
    loop {
        match fs::File::open(path) {
            Err(e)
                if cfg!(windows)
                    && e.kind() == std::io::ErrorKind::PermissionDenied
                    && Instant::now() < end =>
            {
                std::thread::sleep(Duration::from_millis(10))
            }
            other => return other,
        }
    }
}
/// Keeps other Signalmast programs of this user from changing `path` between a check and the write.
/// The lock is a file of its own, because `path` itself gets replaced.
pub fn guard(path: &Path) -> Result<fs::File> {
    let folder = path.parent().context("Missing directory")?.canonicalize()?;
    let name = path.file_name().context("Missing file name")?;
    let mut id = folder.join(name).to_string_lossy().into_owned();
    if cfg!(windows) {
        id = id.to_lowercase()
    }
    // Tests leave nothing in the temporary folder of the user.
    let place = if crate::testing::on() {
        folder
    } else {
        std::env::temp_dir()
    };
    let file = fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(place.join(format!("harbor-{:x}.lock", Sha256::digest(id.as_bytes()))))?;
    let end = Instant::now() + Duration::from_secs(10);
    while file.try_lock().is_err() {
        ensure!(
            Instant::now() < end,
            "Another Signalmast program is writing {}. Try again",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(5))
    }
    Ok(file)
}
