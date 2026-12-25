//! The list of sessions: loading, saving, refreshing, importing and favorites.
use super::*;

impl App {
    /// Replace the session list and keep the selection, favorites and recent sessions right.
    pub fn set_profiles(&mut self, next: Vec<Profile>) {
        if catalog::remote(&self.settings.source) {
            let next = next.iter().map(|p| protocol::session_grants(p).fingerprint);
            self.shared.extend(next)
        }
        let old = std::mem::replace(&mut self.profiles, next);
        self.revision += 1;
        if let Some(workspace::Pick::Item(i)) = self.tree.selected {
            let new = old.get(i).and_then(|p| {
                if self.profiles.get(i).is_some_and(|q| workspace::same(p, q)) {
                    return Some(i);
                }
                self.profiles.iter().position(|q| workspace::same(p, q))
            });
            self.tree.selected = new.map(workspace::Pick::Item)
        }
        // A changed saved session replaces its old copy. Quick connections have no name.
        let rows = &self.profiles;
        self.recent = std::mem::take(&mut self.recent)
            .into_iter()
            .filter_map(|p| {
                if p.name.is_empty() {
                    return Some(p);
                }
                rows.iter()
                    .find(|q| q.name == p.name && q.kind == p.kind)
                    .cloned()
            })
            .collect();
        if self.recent.is_empty() && self.display.remember {
            for k in &self.local.recent {
                if let Some(p) = rows.iter().find(|p| workspace::key(p) == *k) {
                    self.recent.push(p.clone())
                }
            }
        }
    }
    pub fn adopt_snapshot(&mut self, s: catalog::Snapshot) {
        self.set_profiles(s.profiles.clone());
        self.snapshot = s;
        self.locked = false
    }
    pub fn save(&mut self, profiles: Vec<Profile>) -> bool {
        if self.locked {
            self.error = "Refresh the catalog before saving.".into();
            return false;
        }
        if self.read_only() {
            self.error = "You can only view this shared list. Ask an admin of the list for the \
                          right to change it."
                .into();
            return false;
        }
        self.refresh = None;
        if catalog::remote(&self.settings.source) && !self.sync.direct {
            self.save_remote(profiles);
            return true;
        }
        match self.snapshot.write(&self.settings.source, profiles.clone()) {
            Ok(()) => {
                self.keep_favorites(&profiles);
                self.set_profiles(profiles);
                true
            }
            Err(e) => {
                self.error = format!("Could not save sessions: {e}");
                false
            }
        }
    }
    /// Save one edited or new session. When the catalog changed elsewhere, read it again and
    /// put the edit on the same session there. `index` follows the session.
    pub fn save_session(&mut self, index: &mut Option<usize>, p: &Profile) -> bool {
        let saved = self.save_row(index, p);
        if saved && p.kind == Kind::Plugin {
            // The user made it here, so it does not have to ask.
            self.allow(protocol::session_grants(p).fingerprint)
        }
        saved
    }
    fn save_row(&mut self, index: &mut Option<usize>, p: &Profile) -> bool {
        let with = |rows: &[Profile], at: Option<usize>| {
            let mut rows = rows.to_vec();
            match at.and_then(|i| rows.get_mut(i)) {
                Some(q) => *q = p.clone(),
                None => rows.push(p.clone()),
            }
            rows
        };
        if self.save(with(&self.profiles, *index)) {
            return true;
        }
        if self.settings.source.is_empty() || self.read_only() {
            return false;
        }
        let Ok(fresh) = catalog::Snapshot::read(&self.settings.source) else {
            return false;
        };
        // A missing file reads as an empty catalog.
        if fresh.profiles.is_empty() && !self.profiles.is_empty() {
            return false;
        }
        if let Some(old) = index.and_then(|i| self.profiles.get(i)) {
            let old = desktop::fingerprint(old);
            let found = fresh
                .profiles
                .iter()
                .position(|q| desktop::fingerprint(q) == old);
            if found.is_none() {
                self.error = "Someone else changed or removed this session. Choose Cancel, \
                              refresh the sessions and edit it again."
                    .into();
                return false;
            }
            *index = found
        }
        self.adopt_snapshot(fresh);
        self.save(with(&self.profiles, *index))
    }
    /// Favorites follow a session that is renamed or moved.
    pub fn keep_favorites(&mut self, next: &[Profile]) {
        if next.len() != self.profiles.len() || self.local.favorites.is_empty() {
            return;
        }
        let before = self.local.favorites.clone();
        for (a, b) in self.profiles.iter().zip(next) {
            if a.name != b.name || a.kind != b.kind {
                let (old, new) = (workspace::key(a), workspace::key(b));
                for f in &mut self.local.favorites {
                    if *f == old {
                        *f = new.clone()
                    }
                }
            }
        }
        if before != self.local.favorites {
            self.save_local()
        }
    }
    pub fn reload(&mut self) -> anyhow::Result<()> {
        self.refresh = None;
        let s = catalog::Snapshot::read(&self.settings.source)?;
        self.adopt_snapshot(s);
        self.last = Some(std::time::Instant::now());
        self.error.clear();
        Ok(())
    }
    /// Read the catalog on another thread. `refreshed` picks up the result.
    pub fn fetch(&mut self, ctx: Option<egui::Context>) {
        let source = self.settings.source.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.refresh = Some(rx);
        self.last = Some(std::time::Instant::now());
        std::thread::spawn(move || {
            let _ = tx.send(catalog::Snapshot::read(&source));
            if let Some(ctx) = ctx {
                wake::main(&ctx)
            }
        });
    }
    pub fn start_refresh(&mut self, ctx: &egui::Context) {
        if self.settings.source.is_empty() {
            self.error = "Choose where your sessions are stored in Settings first.".into()
        } else if self.sync.dirty() {
            // The answer would replace edits that the catalog does not have yet.
            self.last = Some(std::time::Instant::now());
            self.notice = "Your changes are not in the catalog yet. Refresh after that.".into()
        } else if self.refresh.is_none() {
            self.fetch(Some(ctx.clone()))
        }
    }
    pub fn refreshed(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.refresh else { return };
        let Ok(r) = rx.try_recv() else {
            ctx.request_repaint_after(Duration::from_millis(200));
            return;
        };
        self.refresh = None;
        match r {
            Ok(s) => {
                self.adopt_snapshot(s);
                self.notice = "Sessions refreshed".into()
            }
            Err(e) => {
                self.error = format!(
                    "Could not refresh sessions from the catalog: {}",
                    team::explain(&e)
                )
            }
        }
    }
    /// Read sessions of another program on a worker thread.
    pub fn import_found(
        &mut self,
        source: &'static str,
        ctx: &egui::Context,
        read: impl FnOnce() -> Found + Send + 'static,
    ) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.importing = Some((source, rx));
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(read());
            wake::main(&ctx);
        });
    }
    pub fn found(&mut self) {
        let Some((source, result)) = self
            .importing
            .as_ref()
            .and_then(|(name, rx)| Some((*name, rx.try_recv().ok()?)))
        else {
            return;
        };
        self.importing = None;
        let result = result.and_then(|(rows, skipped)| self.merge_rows(rows, skipped));
        if let Err(e) = result {
            self.error = format!("Could not import from {source}: {e:#}")
        }
    }
    pub fn merge(&mut self, path: &std::path::Path) -> anyhow::Result<()> {
        self.merge_report(import::report(path)?)
    }
    pub fn merge_rows(&mut self, incoming: Vec<Profile>, skipped: usize) -> anyhow::Result<()> {
        let mut all = self.profiles.clone();
        let before = all.len();
        let total = incoming.len();
        for p in incoming {
            if !all
                .iter()
                .any(|q| workspace::same(q, &p) && q.port == p.port)
            {
                all.push(p)
            }
        }
        let n = all.len() - before;
        if n > 0 && !self.save(all) {
            anyhow::bail!("{}", std::mem::take(&mut self.error))
        }
        self.notice = format!(
            "Imported {n} sessions · {} duplicates · {skipped} unsupported or invalid",
            total - n
        );
        Ok(())
    }
}
