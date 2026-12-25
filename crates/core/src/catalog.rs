use crate::{
    protocol::{Kind, Profile},
    store::{atomic, base, file, guard, open, setting},
    team::{self, Role},
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    fs,
    io::Read,
    path::Path,
    time::Duration,
};
const NAME: &str = "signalmast.json";
/// The name before 0.15. It is read until the settings are saved again.
const OLD_NAME: &str = "harbor.json";
#[derive(Clone, Serialize, Deserialize, Default)]
pub struct Settings {
    pub source: String,
    pub vault: String,
}
impl Settings {
    pub fn read() -> Result<Self> {
        let mut s: Self = match fs::read(file(NAME)).or_else(|e| match e.kind() {
            std::io::ErrorKind::NotFound => fs::read(file(OLD_NAME)),
            _ => Err(e),
        }) {
            Ok(b) => serde_json::from_slice(&b)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self {
                source: base("sessions.json").display().to_string(),
                vault: base("personal.vault").display().to_string(),
            },
            Err(e) => return Err(e.into()),
        };
        if let Some(v) = setting("SOURCE") {
            s.source = v
        }
        if let Some(v) = setting("VAULT") {
            s.vault = v
        }
        s.check()?;
        team::bind(&s.source);
        Ok(s)
    }
    pub fn check(&self) -> Result<()> {
        ensure!(
            Path::new(&self.vault).is_absolute(),
            "Choose an absolute vault path"
        );
        ensure!(
            remote(&self.source) || Path::new(&self.source).is_absolute(),
            "Choose an absolute file path or HTTP(S) URL"
        );
        ensure!(
            self.source != self.vault
                && [NAME, OLD_NAME]
                    .map(base)
                    .iter()
                    .all(|own| { Path::new(&self.vault) != own && Path::new(&self.source) != own }),
            "Choose separate files"
        );
        Ok(())
    }
    pub fn save(&self) -> Result<()> {
        self.check()?;
        atomic(&file(NAME), &serde_json::to_vec_pretty(self)?)
    }
}
pub fn remote(source: &str) -> bool {
    source.starts_with("https://") || source.starts_with("http://")
}
pub(crate) fn request(method: &str, s: &str) -> Result<ureq::Request> {
    let url = url::Url::parse(s)?;
    ensure!(
        url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "Keep credentials out of the URL"
    );
    let req = ureq::AgentBuilder::new()
        .tls_config(crate::trust::system())
        .redirects(0)
        .timeout(Duration::from_secs(8))
        .build()
        .request(method, s);
    if let Some(key) = team::key(s) {
        ensure!(
            url.scheme() == "https"
                || matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")),
            "Use HTTPS for tokens outside localhost"
        );
        Ok(req.set("Authorization", &format!("Bearer {}", key.as_str())))
    } else {
        Ok(req)
    }
}
#[derive(Default, Clone)]
pub struct Snapshot {
    pub profiles: Vec<Profile>,
    rev: String,
    /// What the server of a shared list lets this user do.
    pub role: Role,
}
fn rev(b: &[u8]) -> String {
    use sha2::Digest;
    format!("{:x}", sha2::Sha256::digest(b))
}
impl Snapshot {
    pub fn read(source: &str) -> Result<Self> {
        let mut role = Role::default();
        let (bytes, rev) = if remote(source) {
            let r = request("GET", source)?.call()?;
            let tag = r.header("ETag").unwrap_or_default().to_string();
            role = Role::from_header(r.header("Harbor-Role"));
            let mut b = Vec::new();
            r.into_reader().take(8388609).read_to_end(&mut b)?;
            ensure!(b.len() <= 8388608, "Catalog exceeds 8 MiB");
            (b, tag)
        } else {
            let bytes = open(Path::new(source)).and_then(|mut f| {
                let mut b = Vec::new();
                f.read_to_end(&mut b).map(|_| b)
            });
            match bytes {
                Ok(b) => {
                    let r = rev(&b);
                    (b, r)
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
                Err(e) => return Err(e.into()),
            }
        };
        let profiles = serde_json::from_slice(&bytes)?;
        Ok(Self {
            profiles,
            rev,
            role,
        })
    }
    pub fn write(&mut self, source: &str, items: Vec<Profile>) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(&items)?;
        ensure!(bytes.len() <= 8388608, "Catalog exceeds 8 MiB");
        self.rev = if remote(source) {
            ensure!(!self.rev.is_empty(), "Read-only server. Missing ETag");
            let r = request("PUT", source)?
                .set("If-Match", &self.rev)
                .set("Content-Type", "application/json")
                .send_bytes(&bytes)?;
            r.header("ETag")
                .context("Reload to check the latest revision")?
                .to_owned()
        } else {
            let _guard = guard(Path::new(source))?;
            ensure!(
                Self::read(source)?.rev == self.rev,
                "Catalog changed. Refresh before editing."
            );
            atomic(Path::new(source), &bytes)?;
            rev(&bytes)
        };
        self.profiles = items;
        Ok(())
    }
}
/// The write was refused because someone else saved first.
pub fn stale(e: &anyhow::Error) -> bool {
    matches!(
        e.downcast_ref::<ureq::Error>(),
        Some(ureq::Error::Status(412, _))
    )
}
fn text(p: &Profile) -> String {
    serde_json::to_string(p).expect("serializable profile")
}
pub fn same_rows(a: &[Profile], b: &[Profile]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| text(a) == text(b))
}
#[derive(Debug, PartialEq)]
pub struct Conflict {
    pub names: Vec<String>,
}
struct CatalogRow<'a> {
    profile: &'a Profile,
    text: String,
}

type RowName<'a> = (Kind, &'a str);
type Change<'a> = (Option<&'a CatalogRow<'a>>, Option<&'a CatalogRow<'a>>);

impl CatalogRow<'_> {
    fn name(&self) -> RowName<'_> {
        (self.profile.kind, &self.profile.name)
    }

    fn without_name(&self) -> &str {
        // Profile serializes its name first. Match the rest without losing JSON equality.
        let name = serde_json::to_string(&self.profile.name).expect("serializable name");
        &self.text[r#"{"name":"#.len() + name.len()..]
    }
}

fn indexed_rows(profiles: &[Profile]) -> Vec<CatalogRow<'_>> {
    profiles
        .iter()
        .map(|profile| CatalogRow {
            profile,
            text: text(profile),
        })
        .collect()
}

fn counts<'a>(rows: &'a [CatalogRow<'a>]) -> HashMap<&'a str, usize> {
    let mut counts = HashMap::with_capacity(rows.len());
    for row in rows {
        *counts.entry(row.text.as_str()).or_default() += 1;
    }
    counts
}

fn only<'a>(
    rows: &'a [CatalogRow<'a>],
    mut other: HashMap<&str, usize>,
) -> Vec<&'a CatalogRow<'a>> {
    rows.iter()
        .filter(|row| match other.get_mut(row.text.as_str()) {
            Some(n) if *n > 0 => {
                *n -= 1;
                false
            }
            _ => true,
        })
        .collect()
}

/// Pair same-name changes first, then pair remaining edits and additions in order.
fn changes<'a>(old: Vec<&'a CatalogRow<'a>>, new: Vec<&'a CatalogRow<'a>>) -> Vec<Change<'a>> {
    let mut by_name = HashMap::<_, VecDeque<_>>::new();
    for (i, row) in new.iter().enumerate() {
        by_name.entry(row.name()).or_default().push_back(i);
    }
    let mut new: Vec<_> = new.into_iter().map(Some).collect();
    let mut list = Vec::new();
    let mut unmatched = Vec::new();
    for row in old {
        if let Some(i) = by_name.get_mut(&row.name()).and_then(VecDeque::pop_front) {
            list.push((Some(row), new[i].take()));
        } else {
            unmatched.push(row);
        }
    }

    let mut new = new.into_iter().flatten();
    for row in unmatched {
        list.push((Some(row), new.next()));
    }
    list.extend(new.map(|row| (None, Some(row))));
    list
}

struct LiveRows<'a> {
    // Deletions leave slots empty so every other index still represents its original order.
    slots: Vec<Option<&'a CatalogRow<'a>>>,
    positions: HashMap<&'a str, BTreeSet<usize>>,
    names: HashMap<RowName<'a>, usize>,
}

impl<'a> LiveRows<'a> {
    fn new(rows: &'a [CatalogRow<'a>]) -> Self {
        let mut live = Self {
            slots: Vec::with_capacity(rows.len()),
            positions: HashMap::new(),
            names: HashMap::new(),
        };
        for row in rows {
            live.push(row);
        }
        live
    }

    fn push(&mut self, row: &'a CatalogRow<'a>) {
        let index = self.slots.len();
        self.slots.push(None);
        self.set(index, Some(row));
    }

    fn set(&mut self, index: usize, row: Option<&'a CatalogRow<'a>>) {
        if let Some(previous) = std::mem::replace(&mut self.slots[index], row) {
            self.positions
                .get_mut(previous.text.as_str())
                .unwrap()
                .remove(&index);
            *self.names.get_mut(&previous.name()).unwrap() -= 1;
        }
        if let Some(row) = row {
            self.positions
                .entry(row.text.as_str())
                .or_default()
                .insert(index);
            *self.names.entry(row.name()).or_default() += 1;
        }
    }

    fn first(&self, row: &CatalogRow<'_>) -> Option<usize> {
        self.positions.get(row.text.as_str())?.first().copied()
    }
}

fn apply(
    before: &[Profile],
    after: &[Profile],
    current: &[Profile],
) -> (Vec<Profile>, Vec<(Profile, Option<Profile>)>) {
    let before = indexed_rows(before);
    let after = indexed_rows(after);
    let current = indexed_rows(current);
    let before_counts = counts(&before);
    let edits = changes(
        only(&before, counts(&after)),
        only(&after, before_counts.clone()),
    );
    let mut rows = LiveRows::new(&current);
    let mut open = Vec::new();
    // A rename must add a row under a different name. Existing identical aliases do not count.
    let mut renamed = None;
    for (old, new) in edits {
        // The change can be there already, when the answer to an earlier save was lost.
        let done = new.is_some_and(|row| rows.first(row).is_some());
        let Some(old) = old else {
            if let Some(new) = new.filter(|_| !done) {
                rows.push(new);
            }
            continue;
        };
        match (rows.first(old), new) {
            (Some(i), new) => rows.set(i, new),
            (None, _) if done => {}
            (None, None) if rows.names.get(&old.name()).copied().unwrap_or(0) == 0 => {
                let renamed = renamed.get_or_insert_with(|| {
                    let current_counts = counts(&current);
                    let mut additions = HashMap::<_, HashSet<_>>::new();
                    for row in &current {
                        let key = row.text.as_str();
                        if current_counts[key] > before_counts.get(key).copied().unwrap_or(0) {
                            additions
                                .entry(row.without_name())
                                .or_default()
                                .insert(row.profile.name.as_str());
                        }
                    }
                    additions
                });
                if renamed.get(old.without_name()).is_some_and(|names| {
                    names.len() > 1 || !names.contains(old.profile.name.as_str())
                }) {
                    open.push((old.profile.clone(), None));
                }
            }
            (None, new) => open.push((old.profile.clone(), new.map(|row| row.profile.clone()))),
        }
    }
    let rows = rows
        .slots
        .into_iter()
        .flatten()
        .map(|row| row.profile.clone())
        .collect();
    (rows, open)
}
/// Put the edit from `before` to `after` on a list that others changed.
pub fn rebase(
    before: &[Profile],
    after: &[Profile],
    current: &[Profile],
) -> std::result::Result<Vec<Profile>, Conflict> {
    let (rows, open) = apply(before, after, current);
    if open.is_empty() {
        return Ok(rows);
    }
    let name = |p: &Profile| {
        let name = if p.name.is_empty() { &p.host } else { &p.name };
        name.clone()
    };
    Err(Conflict {
        names: open.iter().map(|(old, _)| name(old)).collect(),
    })
}
/// The same, but a session that both sides changed is there twice afterwards.
pub fn keep_both(before: &[Profile], after: &[Profile], current: &[Profile]) -> Vec<Profile> {
    let (mut rows, open) = apply(before, after, current);
    for (_, new) in open {
        let Some(mut new) = new else { continue };
        if rows.iter().any(|r| r.name == new.name) {
            new.name += " (my version)"
        }
        rows.push(new)
    }
    rows
}
#[test]
fn settings_from_before_the_new_name_still_work() {
    let old = Settings {
        source: base("old.json").display().to_string(),
        vault: base("old.vault").display().to_string(),
    };
    fs::write(file(OLD_NAME), serde_json::to_vec(&old).unwrap()).unwrap();
    let mut s = Settings::read().unwrap();
    assert_eq!((&s.source, &s.vault), (&old.source, &old.vault));
    s.source = base("new.json").display().to_string();
    s.save().unwrap();
    assert_eq!(Settings::read().unwrap().source, s.source);
    s.vault = base(OLD_NAME).display().to_string();
    assert!(s.check().is_err());
}
#[test]
fn an_edit_moves_to_a_changed_list() {
    let row = |name: &str, host: &str| Profile {
        name: name.into(),
        host: host.into(),
        ..Default::default()
    };
    let names = |rows: &[Profile]| -> String {
        rows.iter()
            .map(|p| format!("{}={} ", p.name, p.host))
            .collect()
    };
    let before = [row("a", "1"), row("b", "2"), row("c", "3"), row("d", "4")];
    let current = [
        row("x", "0"),
        row("b", "2"),
        row("a", "1"),
        row("c", "9"),
        row("d", "4"),
    ];
    // Changed a, removed b, renamed d, added e.
    let after = [
        row("a", "7"),
        row("c", "3"),
        row("folder/d", "4"),
        row("e", "5"),
    ];
    let rows = rebase(&before, &after, &current).unwrap();
    assert_eq!(rows.len(), 5);
    for want in ["x=0", "a=7", "c=9", "folder/d=4", "e=5"] {
        assert!(names(&rows).contains(want), "{want}: {}", names(&rows));
    }
    // Applying it again changes nothing.
    assert!(same_rows(&rebase(&before, &after, &rows).unwrap(), &rows));
    // Both changed c.
    let after = [row("a", "1"), row("b", "2"), row("c", "8"), row("d", "4")];
    assert_eq!(rebase(&before, &after, &current).unwrap_err().names, ["c"]);
    assert!(names(&keep_both(&before, &after, &current)).ends_with("c (my version)=8 "));
    // Removing a session that someone else changed asks too.
    let after = [row("a", "1"), row("b", "2"), row("d", "4")];
    assert!(rebase(&before, &after, &current).is_err());
}
#[test]
fn deleting_a_renamed_bookmark_conflicts_but_two_deletes_agree() {
    let original = Profile {
        name: "Team/Original".into(),
        host: "server.example.org".into(),
        ..Profile::default()
    };
    let renamed = Profile {
        name: "Other/Renamed".into(),
        ..original.clone()
    };
    let before = std::slice::from_ref(&original);
    let current = std::slice::from_ref(&renamed);
    assert_eq!(
        rebase(before, &[], current).unwrap_err().names,
        ["Team/Original"]
    );
    assert!(same_rows(&keep_both(before, &[], current), current));
    assert!(rebase(before, &[], &[]).unwrap().is_empty());
    let before = [original, renamed.clone()];
    let after = std::slice::from_ref(&renamed);
    assert!(same_rows(&rebase(&before, after, after).unwrap(), after));
}

#[test]
fn simultaneous_writers_do_not_lose_a_session() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.json").display().to_string();
    let saved: usize = std::thread::scope(|s| {
        let writers: Vec<_> = (0..4)
            .map(|n| {
                let path = &path;
                s.spawn(move || {
                    let mut saved = 0;
                    for i in 0..15 {
                        // Like signalmast-cli put: read, add one, write.
                        let mut s = Snapshot::read(path).unwrap();
                        let mut rows = s.profiles.clone();
                        rows.push(Profile {
                            name: format!("{n}/{i}"),
                            ..Default::default()
                        });
                        match s.write(path, rows) {
                            Ok(()) => saved += 1,
                            Err(e) => {
                                let e = e.to_string();
                                assert!(
                                    e.contains("Catalog changed")
                                        || e.contains("Another Signalmast"),
                                    "{e}"
                                )
                            }
                        }
                    }
                    saved
                })
            })
            .collect();
        writers.into_iter().map(|w| w.join().unwrap()).sum()
    });
    assert!(saved > 0);
    assert_eq!(Snapshot::read(&path).unwrap().profiles.len(), saved);
}
#[test]
fn rejects_stale_writes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.json");
    let path = path.to_str().unwrap();
    let mut s = Snapshot::read(path).unwrap();
    let mut other = s.clone();
    s.write(path, vec![Profile::default()]).unwrap();
    assert!(other.write(path, vec![]).is_err());
    assert_eq!(Snapshot::read(path).unwrap().profiles.len(), 1);
}

#[cfg(test)]
mod indexed_rebase_tests {
    use super::*;

    /// Changed sessions of an edit: the old and new form of each, one of them is None for an added or
    /// removed session.
    fn slow_changes(
        before: &[Profile],
        after: &[Profile],
    ) -> Vec<(Option<Profile>, Option<Profile>)> {
        let only = |a: &[Profile], b: &[Profile]| -> Vec<Profile> {
            let mut other: Vec<_> = b.iter().map(text).collect();
            a.iter()
                .filter(|p| {
                    let found = other.iter().position(|t| *t == text(p));
                    found.map(|i| other.swap_remove(i)).is_none()
                })
                .cloned()
                .collect()
        };
        let mut old = only(before, after);
        let mut new = only(after, before);
        let mut list = Vec::new();
        // Pair a changed session with itself first, then moved and renamed ones in their order.
        let named = |a: &Profile, b: &Profile| a.name == b.name && a.kind == b.kind;
        let mut i = 0;
        while i < old.len() {
            match new.iter().position(|n| named(&old[i], n)) {
                Some(j) => list.push((Some(old.remove(i)), Some(new.remove(j)))),
                None => i += 1,
            }
        }
        let mut new = new.into_iter();
        for o in old {
            list.push((Some(o), new.next()))
        }
        list.extend(new.map(|n| (None, Some(n))));
        list
    }
    fn slow_renamed(old: &Profile, before: &[Profile], current: &[Profile]) -> bool {
        let count = |rows: &[Profile], expected: &str| {
            rows.iter()
                .filter(|row| row.kind == old.kind && text(row) == expected)
                .count()
        };
        let mut renamed = old.clone();
        current.iter().any(|row| {
            if row.kind != old.kind || row.name == old.name || row.host != old.host {
                return false;
            }
            renamed.name.clone_from(&row.name);
            let expected = text(&renamed);
            text(row) == expected && count(current, &expected) > count(before, &expected)
        })
    }

    fn slow_apply(
        before: &[Profile],
        after: &[Profile],
        current: &[Profile],
    ) -> (Vec<Profile>, Vec<(Profile, Option<Profile>)>) {
        let mut rows = current.to_vec();
        let mut open = Vec::new();
        for (old, new) in slow_changes(before, after) {
            // The change can be there already, when the answer to an earlier save was lost.
            let done = new
                .as_ref()
                .is_some_and(|n| rows.iter().any(|r| text(r) == text(n)));
            let Some(old) = old else {
                if !done {
                    rows.extend(new)
                }
                continue;
            };
            match (rows.iter().position(|r| text(r) == text(&old)), new) {
                (Some(i), Some(new)) => rows[i] = new,
                (Some(i), None) => drop(rows.remove(i)),
                (None, _) if done => {}
                (None, None)
                    if !rows
                        .iter()
                        .any(|r| r.name == old.name && r.kind == old.kind)
                        && !slow_renamed(&old, before, current) => {}
                (None, new) => open.push((old, new)),
            }
        }
        (rows, open)
    }

    #[test]
    fn indexed_rebase_matches_the_slow_version() {
        let mut seed = 0xace93dfcu32;
        let mut random = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as usize
        };
        let pool: Vec<_> = ["", "a", "b", "quote\"\\\n", "π"]
            .into_iter()
            .flat_map(|name| {
                [
                    (Kind::Ssh, "alpha", 0.),
                    (Kind::Ssh, "alpha", -0.),
                    (Kind::Ssh, "alpha", f32::INFINITY),
                    (Kind::Ssh, "alpha", f32::NAN),
                    (Kind::Ssh, "beta", 0.),
                    (Kind::Rdp, "alpha", 0.),
                ]
                .into_iter()
                .map(move |(kind, host, terminal_font)| Profile {
                    name: name.into(),
                    host: host.into(),
                    kind,
                    terminal_font,
                    ..Profile::default()
                })
            })
            .collect();
        let mut list = || {
            (0..random() % 10)
                .map(|_| pool[random() % pool.len()].clone())
                .collect::<Vec<_>>()
        };
        for _ in 0..400 {
            let (before, after, current) = (list(), list(), list());
            let actual = apply(&before, &after, &current);
            let expected = slow_apply(&before, &after, &current);
            assert_eq!(
                serde_json::to_string(&actual).unwrap(),
                serde_json::to_string(&expected).unwrap()
            );
        }
    }
}
