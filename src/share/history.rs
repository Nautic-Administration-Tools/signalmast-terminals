//! Earlier versions of the shared list, so that a mistake of one person can be undone.
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

/// All versions together. A list can be 8 MiB.
const ROOM: u64 = 256 << 20;
/// Names shown for one version.
const NAMES: usize = 12;

#[derive(Deserialize, Serialize)]
pub struct Version {
    pub id: u64,
    pub time: u64,
    /// Empty for a list that was changed outside the server.
    pub by: String,
    pub sessions: usize,
    pub added: usize,
    pub changed: usize,
    pub removed: usize,
    /// Some of the names, with + for added, - for removed and ~ for changed.
    pub names: Vec<String>,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    tag: String,
}
pub struct History {
    folder: PathBuf,
    keep: usize,
}
fn rows(b: &[u8]) -> Vec<Value> {
    serde_json::from_slice(b).unwrap_or_default()
}
type Key = (String, String);
fn grouped(rows: &[Value]) -> HashMap<Key, Vec<&Value>> {
    let mut all = HashMap::<_, Vec<_>>::new();
    for r in rows {
        let text = |k: &str| r[k].as_str().unwrap_or_default().to_owned();
        all.entry((text("name"), text("kind"))).or_default().push(r)
    }
    all
}
fn compare(v: &mut Version, old: &[u8], new: &[u8]) {
    let (old, new) = (rows(old), rows(new));
    let (before, after) = (grouped(&old), grouped(&new));
    v.sessions = new.len();
    let mut names = Vec::new();
    for (key, rows) in &after {
        let was = before.get(key).map_or(&[][..], |r| &r[..]);
        let more = rows.len().saturating_sub(was.len());
        // Thousands of sessions with one name are not worth a comparison of all pairs.
        let kept = match rows.len() * was.len() {
            0..=100_000 => rows.iter().filter(|r| was.contains(r)).count(),
            _ => rows.len(),
        };
        let edited = (rows.len() - more).saturating_sub(kept);
        v.added += more;
        v.changed += edited;
        if more > 0 {
            names.push(format!("+ {}", key.0))
        } else if edited > 0 {
            names.push(format!("~ {}", key.0))
        }
    }
    for (key, rows) in &before {
        let gone = rows
            .len()
            .saturating_sub(after.get(key).map_or(0, Vec::len));
        v.removed += gone;
        if gone > 0 {
            names.push(format!("- {}", key.0))
        }
    }
    names.sort();
    names.truncate(NAMES);
    v.names = names
}
impl History {
    pub fn new(catalog: &Path, keep: usize) -> Self {
        Self {
            folder: catalog.with_extension("history"),
            keep,
        }
    }
    fn index(&self) -> PathBuf {
        self.folder.join("index.json")
    }
    fn body(&self, id: u64) -> PathBuf {
        self.folder.join(format!("{id}.json"))
    }
    /// Oldest first.
    pub fn list(&self) -> Result<Vec<Version>> {
        match fs::read(self.index()) {
            Ok(b) => serde_json::from_slice(&b).context("The history is damaged"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
            Err(e) => Err(e.into()),
        }
    }
    pub fn read(&self, id: u64) -> Result<Option<Vec<u8>>> {
        if !self.list()?.iter().any(|v| v.id == id) {
            return Ok(None);
        }
        Ok(Some(fs::read(self.body(id))?))
    }
    /// Make sure that `now` is in the history: the first version, or a list that was changed
    /// outside the server or right before a crash.
    pub fn keep(&self, now: &[u8]) -> Result<()> {
        let mut all = self.list()?;
        if self.keep == 0 || all.last().is_some_and(|v| v.tag == super::tag(now)) {
            return Ok(());
        }
        let last = all.last().and_then(|v| fs::read(self.body(v.id)).ok());
        let start = last.unwrap_or_else(|| now.to_vec());
        self.push(&mut all, &start, now, "")?;
        self.save(all)
    }
    /// Remember that `by` replaced `old` with `new`.
    pub fn add(&self, old: &[u8], new: &[u8], by: &str) -> Result<()> {
        if self.keep == 0 {
            return Ok(());
        }
        let mut all = self.list()?;
        self.push(&mut all, old, new, by)?;
        self.save(all)
    }
    fn save(&self, mut all: Vec<Version>) -> Result<()> {
        let mut gone = Vec::new();
        while all.len() > 1
            && (all.len() > self.keep || all.iter().map(|v| v.size).sum::<u64>() > ROOM)
        {
            gone.push(all.remove(0).id)
        }
        super::write(&self.index(), &serde_json::to_vec(&all)?)?;
        for id in gone {
            let _ = fs::remove_file(self.body(id));
        }
        Ok(())
    }
    fn push(&self, all: &mut Vec<Version>, old: &[u8], new: &[u8], by: &str) -> Result<()> {
        let mut v = Version {
            id: all.last().map_or(1, |v| v.id + 1),
            time: super::now(),
            by: by.into(),
            sessions: 0,
            added: 0,
            changed: 0,
            removed: 0,
            names: vec![],
            size: new.len() as u64,
            tag: super::tag(new),
        };
        compare(&mut v, old, new);
        fs::create_dir_all(&self.folder)?;
        super::write(&self.body(v.id), new)?;
        all.push(v);
        Ok(())
    }
}
