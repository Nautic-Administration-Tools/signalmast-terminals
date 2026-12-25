//! Which plugins the current user turned on. The file is in the profile of that user, because
//! other people may be able to change the files beside the program.
use super::*;
use signalmast_core::store;
use std::collections::BTreeMap;

/// The approved contents of each plugin folder.
#[derive(Default, Clone, PartialEq, Debug)]
pub struct Approvals(BTreeMap<String, String>);

fn path() -> Result<PathBuf> {
    if signalmast_core::testing::on() {
        return Ok(store::file("plugins.json"));
    }
    let var = |name| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let base = if cfg!(windows) {
        var("APPDATA")
    } else {
        var("XDG_CONFIG_HOME").or_else(|| Some(var("HOME")?.join(".config")))
    };
    let base = base.context("Signalmast cannot find the settings folder of your account")?;
    Ok(base.join("Signalmast Terminals").join("plugins.json"))
}
/// The file from before 0.15, for approvals that were not saved since.
fn read_file() -> Option<Vec<u8>> {
    let path = path().ok()?;
    if path.exists() {
        return fs::read(path).ok();
    }
    let old = path.parent()?.with_file_name("Harbor Terminal");
    fs::read(old.join("plugins.json")).ok()
}
/// An approval belongs to one place. A copy elsewhere needs its own.
fn key(folder: &Path) -> Result<String> {
    let path = folder.canonicalize()?.to_string_lossy().into_owned();
    Ok(if cfg!(windows) {
        path.to_lowercase()
    } else {
        path
    })
}
impl Approvals {
    /// For screenshots. Nothing can run with it.
    pub fn example(folders: &[&Path]) -> Self {
        let on = |f: &&Path| (f.to_string_lossy().into_owned(), String::new());
        Self(folders.iter().map(on).collect())
    }
    /// Nothing is approved while the file cannot be read.
    pub fn read() -> Self {
        let read = || Some(serde_json::from_slice(&read_file()?).ok()?);
        Self(read().unwrap_or_default())
    }
    pub fn get(&self, folder: &Path) -> Option<&str> {
        let key = key(folder).unwrap_or_else(|_| folder.to_string_lossy().into_owned());
        self.0.get(&key).map(String::as_str)
    }
    /// Keep or remove an approval. Another running Signalmast may have changed others.
    pub fn set(folder: &Path, digest: Option<&str>) -> Result<Self> {
        let path = path()?;
        fs::create_dir_all(path.parent().context("No folder")?)?;
        let _guard = store::guard(&path)?;
        let mut all = Self::read();
        let key = key(folder)?;
        match digest {
            Some(digest) => all.0.insert(key, digest.into()),
            None => all.0.remove(&key),
        };
        store::atomic(&path, &serde_json::to_vec_pretty(&all.0)?)?;
        Ok(all)
    }
}
