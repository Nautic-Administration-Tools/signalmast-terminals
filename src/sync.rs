//! Saving to a shared catalog over HTTP. The list on screen changes at once and a worker writes
//! it. Later edits wait for the running write, so they arrive in order and none is lost.
use super::*;
use catalog::{rebase, same_rows, Conflict, Snapshot};
use std::sync::mpsc::{self, Receiver};

enum Outcome {
    /// The server has these rows now. They can include changes of others.
    Saved(Snapshot),
    /// Someone else changed the sessions of this edit.
    Conflict(Conflict, Snapshot),
    Failed(String),
}
enum Trouble {
    Conflict(Conflict, Snapshot),
    Failed(String),
}
#[derive(Default)]
pub struct Sync {
    job: Option<Receiver<Outcome>>,
    /// Finished, but it moves sessions. That waits for open dialogs and menus.
    arrived: Option<Outcome>,
    /// The rows that the running write sends.
    sent: Vec<Profile>,
    trouble: Option<Trouble>,
    checking: Option<(catalog::Settings, Receiver<anyhow::Result<Snapshot>>)>,
    /// Command line runs have no frames that could pick up a result.
    pub direct: bool,
    pub ctx: Option<egui::Context>,
}
impl Sync {
    /// Some edits are not on the server yet.
    pub fn dirty(&self) -> bool {
        self.running() || self.trouble.is_some()
    }
    pub fn running(&self) -> bool {
        self.job.is_some() || self.arrived.is_some()
    }
    pub fn checking(&self) -> bool {
        self.checking.is_some()
    }
}
fn write(source: &str, mut base: Snapshot, rows: Vec<Profile>) -> Outcome {
    let before = base.profiles.clone();
    let mut next = rows.clone();
    for _ in 0..4 {
        match base.write(source, next) {
            Ok(()) => return Outcome::Saved(base),
            Err(e) if !catalog::stale(&e) => return Outcome::Failed(team::explain(&e)),
            Err(_) => {}
        }
        // Someone else saved first, or an earlier answer was lost. Put the edits on the list
        // that is there now.
        base = match Snapshot::read(source) {
            Ok(s) => s,
            Err(e) => return Outcome::Failed(team::explain(&e)),
        };
        next = match rebase(&before, &rows, &base.profiles) {
            Ok(rows) => rows,
            Err(conflict) => return Outcome::Conflict(conflict, base),
        };
        if same_rows(&next, &base.profiles) {
            return Outcome::Saved(base);
        }
    }
    Outcome::Failed("The catalog keeps changing. Try again".into())
}
impl App {
    /// Show the rows now and write them in the background.
    pub fn save_remote(&mut self, rows: Vec<Profile>) {
        self.keep_favorites(&rows);
        self.set_profiles(rows);
        // A new edit is also a new attempt, unless a question is open.
        if !self.sync.running() && !matches!(self.sync.trouble, Some(Trouble::Conflict(..))) {
            self.send_rows()
        }
    }
    fn send_rows(&mut self) {
        self.sync.trouble = None;
        self.sync.sent = self.profiles.clone();
        let (source, base) = (self.settings.source.clone(), self.snapshot.clone());
        let rows = self.sync.sent.clone();
        let ctx = self.sync.ctx.clone();
        let (tx, rx) = mpsc::channel();
        self.sync.job = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(write(&source, base, rows));
            if let Some(ctx) = ctx {
                crate::wake::main(&ctx)
            }
        });
    }
    /// Pick up a finished write. `calm` is false while something refers to positions in the list.
    pub fn synced(&mut self, calm: bool) {
        if let Some(rx) = &self.sync.job {
            match rx.try_recv() {
                Ok(outcome) => {
                    self.sync.job = None;
                    self.sync.arrived = Some(outcome)
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.sync.job = None;
                    self.sync.arrived = Some(Outcome::Failed("The save stopped".into()))
                }
            }
        }
        match self.sync.arrived.take() {
            None => {}
            Some(Outcome::Failed(text)) => self.sync.trouble = Some(Trouble::Failed(text)),
            Some(Outcome::Conflict(c, s)) => self.sync.trouble = Some(Trouble::Conflict(c, s)),
            Some(Outcome::Saved(s)) => {
                let quiet = same_rows(&s.profiles, &self.sync.sent);
                if !quiet && !calm {
                    self.sync.arrived = Some(Outcome::Saved(s));
                    return;
                }
                let later = !same_rows(&self.profiles, &self.sync.sent);
                if !quiet {
                    // Edits made since this write started go on top of the new list.
                    match rebase(&self.sync.sent, &self.profiles, &s.profiles) {
                        Ok(rows) => self.set_profiles(rows),
                        Err(c) => {
                            self.sync.trouble = Some(Trouble::Conflict(c, s));
                            return;
                        }
                    }
                }
                self.snapshot = s;
                self.last = Some(std::time::Instant::now());
                if later {
                    self.send_rows()
                }
            }
        }
    }
    /// Try the catalog of the settings window without blocking the window.
    pub fn check_source(&mut self, cfg: &catalog::Settings) {
        let source = cfg.source.clone();
        let ctx = self.sync.ctx.clone();
        let (tx, rx) = mpsc::channel();
        self.sync.checking = Some((cfg.clone(), rx));
        std::thread::spawn(move || {
            let _ = tx.send(Snapshot::read(&source));
            if let Some(ctx) = ctx {
                crate::wake::main(&ctx)
            }
        });
    }
    /// The result of `check_source`, unless the paths were edited meanwhile.
    pub fn checked(&mut self, cfg: &catalog::Settings) -> Option<anyhow::Result<Snapshot>> {
        let (asked, rx) = self.sync.checking.as_ref()?;
        if (&asked.source, &asked.vault) != (&cfg.source, &cfg.vault) {
            self.sync.checking = None;
            return None;
        }
        let result = rx.try_recv().ok()?;
        self.sync.checking = None;
        Some(result)
    }
    pub fn stop_check(&mut self) {
        self.sync.checking = None
    }
    /// Try a failed save again, for example with a new access key.
    pub fn save_again(&mut self) {
        if matches!(self.sync.trouble, Some(Trouble::Failed(_))) {
            self.send_rows()
        }
    }
    /// Drop the edits that the server does not have.
    fn discard(&mut self) {
        let fresh = match self.sync.trouble.take() {
            Some(Trouble::Conflict(_, s)) => s,
            _ => self.snapshot.clone(),
        };
        self.adopt_snapshot(fresh);
        self.last = None;
        self.fetch(self.sync.ctx.clone())
    }
    fn keep_both(&mut self) {
        let Some(Trouble::Conflict(_, theirs)) = self.sync.trouble.take() else {
            return;
        };
        let rows = catalog::keep_both(&self.snapshot.profiles, &self.profiles, &theirs.profiles);
        self.set_profiles(rows);
        self.snapshot = theirs;
        self.send_rows()
    }
    /// Explain edits that are not saved, above the status bar.
    pub fn unsaved_bar(&mut self, ctx: &egui::Context) {
        let Some(trouble) = &self.sync.trouble else {
            return;
        };
        let (mut again, mut both, mut discard) = (false, false, false);
        let enabled = !self.modal();
        egui::TopBottomPanel::bottom("unsaved sessions").show(ctx, |ui| {
            if !enabled {
                appearance::dim(ui)
            }
            ui.add_space(4.);
            let (text, conflict) = match trouble {
                Trouble::Failed(e) => (
                    format!("Your last changes to the sessions are not saved: {e}"),
                    false,
                ),
                Trouble::Conflict(c, _) => (
                    format!(
                        "Someone else changed or removed {}. Your change is not saved.",
                        c.names.join(", ")
                    ),
                    true,
                ),
            };
            ui.add(egui::Label::new(RichText::new(text).color(ui.visuals().error_fg_color)).wrap());
            ui.horizontal(|ui| {
                if conflict {
                    both = ui
                        .button("Keep both")
                        .on_hover_text("Save yours as an extra session")
                        .clicked()
                } else {
                    again = ui.button("Try again").clicked()
                }
                discard = ui
                    .button("Discard my changes")
                    .on_hover_text("Show the sessions as they are in the catalog")
                    .clicked()
            });
            ui.add_space(4.);
        });
        if again {
            self.send_rows()
        } else if both {
            self.keep_both()
        } else if discard {
            self.discard()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::{Arc, Mutex},
        time::Instant,
    };
    use tiny_http::{Header, Method, Response, Server};

    struct State {
        body: Vec<u8>,
        /// Every accepted write.
        writes: Vec<Vec<Profile>>,
        delay: Duration,
        /// Store the next write, but answer with an error.
        lose: bool,
        down: bool,
    }
    type Shared = Arc<Mutex<State>>;
    fn row(name: &str, host: &str) -> Profile {
        Profile {
            name: name.into(),
            host: host.into(),
            ..Default::default()
        }
    }
    fn tag(b: &[u8]) -> String {
        use sha2::Digest;
        format!("\"{:x}\"", sha2::Sha256::digest(b))
    }
    fn hub(rows: &[Profile]) -> (String, Shared) {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/sessions.json", server.server_addr());
        let state = Arc::new(Mutex::new(State {
            body: serde_json::to_vec(rows).unwrap(),
            writes: vec![],
            delay: Duration::ZERO,
            lose: false,
            down: false,
        }));
        let shared = state.clone();
        std::thread::spawn(move || {
            for mut req in server.incoming_requests() {
                let delay = shared.lock().unwrap().delay;
                if *req.method() == Method::Put {
                    std::thread::sleep(delay)
                }
                let mut s = shared.lock().unwrap();
                let mut code = if s.down { 503 } else { 200 };
                if *req.method() == Method::Put && code == 200 {
                    let want = req.headers().iter().find(|h| h.field.equiv("If-Match"));
                    if want.is_some_and(|h| h.value.as_str() == tag(&s.body)) {
                        let mut b = Vec::new();
                        req.as_reader().read_to_end(&mut b).unwrap();
                        s.writes.push(serde_json::from_slice(&b).unwrap());
                        s.body = b;
                        if std::mem::take(&mut s.lose) {
                            code = 502
                        }
                    } else {
                        code = 412
                    }
                }
                let etag = Header::from_bytes("ETag", tag(&s.body)).unwrap();
                let _ = req.respond(
                    Response::from_data(s.body.clone())
                        .with_status_code(code)
                        .with_header(etag),
                );
            }
        });
        (url, state)
    }
    fn app(url: &str) -> App {
        let mut a = App {
            home: true,
            ..Default::default()
        };
        a.settings.source = url.into();
        a.reload().unwrap();
        a
    }
    fn settle(a: &mut App) {
        let end = Instant::now() + Duration::from_secs(5);
        while a.sync.running() {
            assert!(Instant::now() < end, "the save does not end");
            a.synced(true);
            std::thread::sleep(Duration::from_millis(5))
        }
    }
    fn stored(s: &Shared) -> Vec<Profile> {
        serde_json::from_slice(&s.lock().unwrap().body).unwrap()
    }
    fn hosts(rows: &[Profile]) -> Vec<&str> {
        rows.iter().map(|p| p.host.as_str()).collect()
    }
    fn change(a: &mut App, i: usize, host: &str) {
        let mut rows = a.profiles.clone();
        rows[i].host = host.into();
        assert!(a.save(rows), "{}", a.error)
    }

    #[test]
    fn a_slow_catalog_does_not_block_and_keeps_the_order_of_edits() {
        let (url, s) = hub(&[row("A", "a"), row("B", "b")]);
        let mut a = app(&url);
        s.lock().unwrap().delay = Duration::from_millis(150);
        let start = Instant::now();
        change(&mut a, 0, "a1");
        change(&mut a, 1, "b1");
        change(&mut a, 0, "a2");
        assert!(start.elapsed() < Duration::from_millis(100));
        assert_eq!(hosts(&a.profiles), ["a2", "b1"]);
        assert!(a.sync.dirty());
        settle(&mut a);
        assert!(!a.sync.dirty());
        assert_eq!(hosts(&stored(&s)), ["a2", "b1"]);
        // The first edit went out alone, the later ones together.
        let s = s.lock().unwrap();
        assert_eq!(s.writes.len(), 2);
        assert_eq!(hosts(&s.writes[0]), ["a1", "b"]);
    }
    #[test]
    fn edits_of_others_are_merged_and_a_real_conflict_asks() {
        let (url, s) = hub(&[row("A", "a"), row("B", "b")]);
        let mut a = app(&url);
        let other = |rows: &[Profile]| s.lock().unwrap().body = serde_json::to_vec(rows).unwrap();
        other(&[row("New", "n"), row("A", "a"), row("B", "theirs")]);
        change(&mut a, 0, "mine");
        // An open dialog refers to positions, so the merged list waits.
        while a.sync.job.is_some() {
            a.synced(false);
            std::thread::sleep(Duration::from_millis(5))
        }
        assert_eq!(hosts(&a.profiles), ["mine", "b"]);
        assert!(a.sync.running());
        settle(&mut a);
        assert_eq!(hosts(&a.profiles), ["n", "mine", "theirs"]);
        assert_eq!(hosts(&stored(&s)), ["n", "mine", "theirs"]);

        other(&[row("New", "n"), row("A", "theirs"), row("B", "theirs")]);
        change(&mut a, 1, "again");
        settle(&mut a);
        assert!(matches!(&a.sync.trouble, Some(Trouble::Conflict(c, _)) if c.names == ["A"]));
        assert_eq!(hosts(&stored(&s)), ["n", "theirs", "theirs"]);
        // Later edits wait for the answer and are not lost.
        change(&mut a, 0, "n2");
        a.keep_both();
        settle(&mut a);
        assert!(!a.sync.dirty());
        assert_eq!(hosts(&stored(&s)), ["n2", "theirs", "theirs", "again"]);
        assert_eq!(stored(&s)[3].name, "A (my version)");
    }
    #[test]
    fn a_lost_answer_or_an_outage_keeps_the_edit() {
        let (url, s) = hub(&[row("A", "a")]);
        let mut a = app(&url);
        s.lock().unwrap().lose = true;
        let mut rows = a.profiles.clone();
        rows.push(row("B", "b"));
        a.save(rows);
        settle(&mut a);
        assert!(matches!(a.sync.trouble, Some(Trouble::Failed(_))));
        // The server has it already. A retry must not add it twice.
        a.send_rows();
        settle(&mut a);
        assert!(!a.sync.dirty());
        assert_eq!(hosts(&stored(&s)), ["a", "b"]);

        s.lock().unwrap().down = true;
        change(&mut a, 0, "a1");
        settle(&mut a);
        assert!(a.sync.dirty());
        assert_eq!(a.profiles[0].host, "a1");
        // A refresh must not replace the edit.
        let ctx = egui::Context::default();
        a.start_refresh(&ctx);
        assert!(a.refresh.is_none());
        s.lock().unwrap().down = false;
        settle(&mut a);
        change(&mut a, 1, "b1");
        settle(&mut a);
        assert_eq!(hosts(&stored(&s)), ["a1", "b1"]);
    }
    #[test]
    fn closing_waits_for_the_running_save() {
        use egui_kittest::{kittest::Queryable, Harness};
        let (url, s) = hub(&[row("A", "a")]);
        let mut a = app(&url);
        a.local.hints_seen = true;
        s.lock().unwrap().delay = Duration::from_millis(400);
        let mut h = Harness::builder()
            .with_size([900., 600.])
            .build_eframe(|cc| {
                a.display.apply(&cc.egui_ctx);
                a
            });
        h.step();
        change(h.state_mut(), 0, "a1");
        h.state_mut().quitting = true;
        h.step();
        h.step();
        assert!(h.query_by_label_contains("still being saved").is_some());
        assert!(!h.state().quit);
        let end = Instant::now() + Duration::from_secs(5);
        while !h.state().quit {
            assert!(Instant::now() < end);
            h.step();
            std::thread::sleep(Duration::from_millis(10))
        }
        assert_eq!(hosts(&stored(&s)), ["a1"]);
    }
}
