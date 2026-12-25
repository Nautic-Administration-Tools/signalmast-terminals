//! The contents of a plugin folder as one hash, and the private copy that runs.
use super::*;
use std::{io, io::Write};

const MAX_FILES: usize = 2000;
const MAX_BYTES: u64 = 256 * 1024 * 1024;
const MAX_DEPTH: usize = 12;

/// Hash every file of `folder` with its path. Links are refused, because what they point to is
/// not part of the folder. `stop` ends the work early.
pub fn digest(folder: &Path, stop: &dyn Fn() -> bool) -> Result<String> {
    walk(folder, None, stop)
}
/// A copy of a plugin folder. Its files are the ones that were hashed, whatever happens to the
/// original meanwhile. It goes away with this value.
pub struct Snapshot {
    pub digest: String,
    folder: Option<tempfile::TempDir>,
}
impl Snapshot {
    pub fn new(from: &Path, stop: &dyn Fn() -> bool) -> Result<Self> {
        let folder = tempfile::Builder::new()
            .prefix("signalmast-plugin-")
            .tempdir()?;
        Ok(Self {
            digest: walk(from, Some(folder.path()), stop)?,
            folder: Some(folder),
        })
    }
    pub fn path(&self) -> &Path {
        self.folder.as_ref().expect("Only drop takes it").path()
    }
}
impl Drop for Snapshot {
    fn drop(&mut self) {
        let Some(folder) = self.folder.take() else {
            return;
        };
        // Windows keeps the files of a program for a moment after its end.
        let path = folder.keep();
        for _ in 0..40 {
            if fs::remove_dir_all(&path).is_ok() || !path.exists() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50))
        }
    }
}

fn walk(folder: &Path, to: Option<&Path>, stop: &dyn Fn() -> bool) -> Result<String> {
    real(folder)?;
    let mut found = vec![];
    list(folder, String::new(), 0, &mut found)?;
    found.sort();
    let (mut hash, mut left) = (Sha256::new(), MAX_BYTES);
    let mut buffer = vec![0; 256 * 1024];
    for name in found {
        let from = folder.join(&name);
        let mut file = fs::File::open(&from).with_context(|| format!("Cannot read {name}"))?;
        let mut copy = match to {
            Some(to) => {
                let path = to.join(&name);
                fs::create_dir_all(path.parent().context("No folder")?)?;
                Some(fs::File::create_new(path)?)
            }
            None => None,
        };
        hash.update((name.len() as u64).to_be_bytes());
        hash.update(&name);
        let mut one = Sha256::new();
        loop {
            ensure!(!stop(), "Stopped");
            let n = match file.read(&mut buffer) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                n => n.with_context(|| format!("Cannot read {name}"))?,
            };
            if n == 0 {
                break;
            }
            left = left
                .checked_sub(n as u64)
                .context("The folder is larger than 256 MiB")?;
            one.update(&buffer[..n]);
            if let Some(copy) = &mut copy {
                copy.write_all(&buffer[..n])?
            }
        }
        hash.update(one.finalize());
        #[cfg(unix)]
        if let Some(copy) = &copy {
            copy.set_permissions(file.metadata()?.permissions())?
        }
    }
    Ok(format!("{:x}", hash.finalize()))
}
/// A folder that is not a link to another one.
pub(crate) fn real(folder: &Path) -> Result<()> {
    let kind = fs::symlink_metadata(folder).context("Cannot read the folder")?;
    ensure!(
        kind.is_dir(),
        "The folder is a link. A plugin cannot have links"
    );
    Ok(())
}
fn list(folder: &Path, prefix: String, depth: usize, found: &mut Vec<String>) -> Result<()> {
    ensure!(depth < MAX_DEPTH, "The folder has too many levels");
    for entry in fs::read_dir(folder).context("Cannot read the folder")? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name
            .to_str()
            .context("A file has a name that is not valid text")?;
        let name = format!("{prefix}{name}");
        let kind = entry.file_type()?;
        if kind.is_dir() {
            list(&entry.path(), format!("{name}/"), depth + 1, found)?
        } else {
            ensure!(
                kind.is_file(),
                "{name} is a link. A plugin cannot have links"
            );
            ensure!(
                found.len() < MAX_FILES,
                "The folder has more than {MAX_FILES} files"
            );
            found.push(name)
        }
    }
    Ok(())
}
