//! AI assistants and scripts work through `signalmast-cli`. This is the desktop side: with permission
//! it tells which logins the unlocked vault has, never what is in them, and it reads the sessions
//! again after a change. The CLI finds the desktop through a file of this user.
use super::*;
use appearance::{bold, primary};
use serde::{Deserialize, Serialize};
use sha2::Digest;
use signalmast_core::private;
use std::{
    io::{Read, Write},
    net::TcpStream,
    path::Path,
    sync::mpsc,
    time::Instant,
};
use vault::Login;

/// How long a program waits for the user. AI tools often stop a command after two minutes.
const PATIENCE: Duration = Duration::from_secs(100);
const LARGEST: u64 = 16 << 20;

#[derive(Serialize, Deserialize)]
#[serde(tag = "ask", rename_all = "lowercase")]
pub enum Request {
    /// The logins that fit the first session. With `login`, whether each session can use it.
    Logins {
        vault: String,
        login: Option<String>,
        sessions: Vec<Profile>,
    },
    /// The CLI saved this list.
    Changed { source: String },
}
#[derive(Default, Serialize, Deserialize)]
pub struct Answer {
    pub error: Option<String>,
    pub logins: Vec<Login>,
    /// One for each session: why it cannot use the login.
    pub problems: Vec<Option<String>>,
}
/// What an unlocked vault tells about its logins.
pub fn answer(vault: &vault::Vault, login: Option<&str>, sessions: &[Profile]) -> Answer {
    let mut a = Answer::default();
    match login {
        Some(login) => {
            let why = |p| vault.suits(login, p).err().map(|e| e.to_string());
            a.problems = sessions.iter().map(why).collect()
        }
        None => {
            a.logins = vault.list();
            if let Some(p) = sessions.first() {
                a.logins.retain(|l| vault.suits(&l.name, p).is_ok())
            }
        }
    }
    a
}

/// Where the desktop beside this program says how to reach it. Only this user can read the file.
pub fn place() -> PathBuf {
    beside(
        store::base("signalmast.json")
            .parent()
            .unwrap_or(Path::new("")),
    )
}
fn beside(folder: &Path) -> PathBuf {
    // One folder can be written in several ways.
    let folder = folder.canonicalize().unwrap_or_else(|_| folder.to_owned());
    let mut id = folder.to_string_lossy().into_owned();
    if cfg!(windows) {
        id = id.to_lowercase()
    }
    let own = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    own.unwrap_or_else(std::env::temp_dir).join(format!(
        "signalmast-desk-{:x}",
        sha2::Sha256::digest(id.as_bytes())
    ))
}
fn send(place: &Path, request: &Request) -> Option<TcpStream> {
    let text = std::fs::read_to_string(place).ok()?;
    let (port, token) = text.split_once('/')?;
    let at = (std::net::Ipv4Addr::LOCALHOST, port.parse::<u16>().ok()?).into();
    // The file of a desktop that crashed stays behind.
    let mut socket = TcpStream::connect_timeout(&at, Duration::from_millis(300)).ok()?;
    socket.write_all(token.as_bytes()).ok()?;
    serde_json::to_writer(std::io::BufWriter::new(&socket), request).ok()?;
    socket.shutdown(std::net::Shutdown::Write).ok()?;
    Some(socket)
}
/// None when the desktop is not open.
pub fn ask(place: &Path, request: &Request) -> anyhow::Result<Option<Answer>> {
    let Some(socket) = send(place, request) else {
        return Ok(None);
    };
    socket.set_read_timeout(Some(PATIENCE))?;
    let mut text = String::new();
    let read = socket.take(LARGEST).read_to_string(&mut text);
    anyhow::ensure!(
        read.is_ok() && !text.is_empty(),
        "Nobody answered the question in Signalmast Terminals. Ask the user to look at its window, \
         and run this again"
    );
    let a: Answer = serde_json::from_str(&text)?;
    match a.error {
        Some(e) => anyhow::bail!(e),
        None => Ok(Some(a)),
    }
}
/// Let an open desktop show a change now. Without one there is nothing to do.
pub fn tell(source: &str) {
    let source = source.into();
    let _ = send(&place(), &Request::Changed { source });
}

/// What an assistant has to know, in its own words. `cli` is the program to run.
pub fn guide(cli: &str) -> String {
    include_str!("agent_guide.md")
        .replace("\r\n", "\n")
        .replace("signalmast-cli", cli)
}
fn guide_here() -> String {
    let cli = store::base(&format!("signalmast-cli{}", std::env::consts::EXE_SUFFIX));
    if !cli.exists() {
        return guide("signalmast-cli");
    }
    let quoted = format!("\"{}\"", cli.display());
    guide(&if cfg!(windows) {
        // PowerShell only runs a quoted path with this sign.
        format!("& {quoted}")
    } else {
        quoted
    })
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Allow {
    #[default]
    Ask,
    /// Until the vault locks.
    Yes,
    /// Until the user changes it or Signalmast closes.
    No,
}
struct Asked {
    vault: String,
    login: Option<String>,
    sessions: Vec<Profile>,
    socket: Option<TcpStream>,
    since: Instant,
}
impl Asked {
    fn reply(self, answer: Answer) {
        let Some(mut socket) = self.socket else {
            return;
        };
        // The window must not wait for a program that stopped reading.
        let _ = socket.set_write_timeout(Some(Duration::from_secs(1)));
        if let Ok(text) = serde_json::to_vec(&answer) {
            let _ = socket.write_all(&text);
        }
    }
    fn refuse(self, why: &str) {
        self.reply(Answer {
            error: Some(why.into()),
            ..Default::default()
        })
    }
}
const REFUSED: &str = "The user does not allow programs to see the names of the logins. The user \
                       can change that in Signalmast Terminals under Tools, AI assistants";
#[derive(Default)]
pub struct Agent {
    pub open: bool,
    allow: Allow,
    inbox: Option<mpsc::Receiver<(Request, TcpStream)>>,
    waiting: Vec<Asked>,
    shown: bool,
    /// The file that points to this window, and its content.
    file: Option<(PathBuf, String)>,
    /// The CLI changed the list that is open here.
    stale: bool,
}
impl Agent {
    pub fn asking(&self) -> bool {
        self.shown
    }
    pub fn state(&self) -> &'static str {
        match self.allow {
            Allow::Ask => "",
            Allow::Yes => "Allowed",
            Allow::No => "Refused",
        }
    }
    /// Without the channel everything else works, so a failure is not worth a message.
    pub fn listen(&mut self, place: &Path, ctx: &egui::Context) {
        let made = (|| -> anyhow::Result<_> {
            let channel = signalmast_core::askpass::Channel::open()?;
            let text = channel.value()?;
            // From an earlier run or another window of this program. The newest one answers.
            let _ = std::fs::remove_file(place);
            private::keep(place)?.write_all(text.as_bytes())?;
            Ok((channel, text))
        })();
        let Ok((channel, text)) = made else { return };
        self.file = Some((place.to_owned(), text));
        let (tx, rx) = mpsc::channel();
        self.inbox = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || loop {
            let Ok((text, socket)) = channel.wait(LARGEST) else {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            };
            let Ok(request) = serde_json::from_str(&text) else {
                continue;
            };
            if tx.send((request, socket)).is_err() {
                return;
            }
            wake::main(&ctx)
        });
    }
    pub fn hang_up(&mut self) {
        let Some((place, text)) = self.file.take() else {
            return;
        };
        if std::fs::read_to_string(&place).is_ok_and(|t| t == text) {
            let _ = std::fs::remove_file(place);
        }
    }
    /// The question for a screenshot.
    pub fn example(&mut self) {
        self.shown = true;
        self.waiting.push(Asked {
            vault: String::new(),
            login: None,
            sessions: vec![],
            socket: None,
            since: Instant::now(),
        })
    }
}
impl App {
    pub fn hear_agent(&mut self, ctx: &egui::Context) {
        if self.capture.is_some() {
            return;
        }
        if !self.vault.is_unlocked() && self.agent.allow == Allow::Yes {
            self.agent.allow = Allow::Ask
        }
        while let Some(Ok((request, socket))) = self.agent.inbox.as_ref().map(|rx| rx.try_recv()) {
            match request {
                Request::Changed { source } => self.agent.stale |= source == self.settings.source,
                Request::Logins {
                    vault,
                    login,
                    sessions,
                } => self.agent.waiting.push(Asked {
                    vault,
                    login,
                    sessions,
                    socket: Some(socket),
                    since: Instant::now(),
                }),
            }
        }
        if self.agent.stale && self.refresh.is_none() && !self.sync.dirty() {
            self.agent.stale = false;
            self.fetch(Some(ctx.clone()))
        }
        for a in std::mem::take(&mut self.agent.waiting) {
            if a.since.elapsed() > PATIENCE {
                continue;
            }
            if a.vault != self.settings.vault {
                a.refuse("Signalmast Terminals uses another vault than signalmast-cli")
            } else if self.agent.allow == Allow::No {
                a.refuse(REFUSED)
            } else if self.agent.allow == Allow::Yes {
                let told = answer(&self.vault, a.login.as_deref(), &a.sessions);
                a.reply(told)
            } else {
                self.agent.waiting.push(a)
            }
        }
        if self.agent.waiting.is_empty() {
            if std::mem::take(&mut self.agent.shown) {
                self.vault.clear_form()
            }
        } else {
            ctx.request_repaint_after(Duration::from_secs(1));
            // Another question goes first.
            if !self.agent.shown && !self.modal() {
                self.agent.shown = true;
                attention(ctx)
            }
        }
    }
    pub fn agent_question(&mut self, ctx: &egui::Context) {
        if !self.agent.shown {
            return;
        }
        let mut refuse = dialogs::escape(ctx);
        dialogs::window("Show your login names to a program?", 460.).show(ctx, |ui| {
            dialogs::scroll(ui, 50., |ui| {
                ui.label(
                    "An AI assistant or script on this computer uses signalmast-cli and asks which \
                     logins your vault has, to attach them to sessions.",
                );
                ui.add_space(4.);
                ui.label("•  It sees names, user names and servers.");
                ui.label("•  It never gets passwords or keys.");
                ui.label("•  An AI service receives what its assistant reads.");
                ui.add_space(6.);
                if !self.vault.is_unlocked() {
                    ui.label(bold("Unlock the vault to allow this until it locks again."));
                    self.vault.show(ui);
                    if self.vault.is_unlocked() {
                        self.agent.allow = Allow::Yes
                    }
                }
            });
            ui.add_space(8.);
            ui.horizontal(|ui| {
                if self.vault.is_unlocked() && primary(ui, "Allow until the vault locks").clicked()
                {
                    self.agent.allow = Allow::Yes
                }
                refuse |= ui.button("Don't allow").clicked()
            })
        });
        if refuse && self.agent.allow != Allow::Yes {
            self.agent.allow = Allow::No;
            self.notice =
                "Signalmast refuses this from now on. Change it under Tools, AI assistants.".into()
        }
        if self.agent.allow != Allow::Ask {
            // The answer goes out in the next frame.
            ctx.request_repaint()
        }
    }
    pub fn agent_window(&mut self, ctx: &egui::Context) {
        if !self.agent.open {
            return;
        }
        let mut open = true;
        egui::Window::new("AI assistants")
            .open(&mut open)
            .default_width(520.)
            .max_width(dialogs::breadth(ctx))
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(ctx.screen_rect().center())
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| dialogs::scroll(ui, 0., |ui| self.agent_page(ui)));
        self.agent.open &= open
    }
    fn agent_page(&mut self, ui: &mut egui::Ui) {
        ui.label(bold("Let an AI assistant manage your sessions").size(15.));
        ui.label(
            "It can add, change, move and remove sessions and attach logins of your vault. It \
             works with any assistant that can run commands on this computer, such as Claude \
             Code or Codex.",
        );
        ui.add_space(6.);
        ui.label("1.  Copy the instructions and paste them in the chat with your assistant.");
        ui.label("2.  Say what you want, such as: put all web servers in one folder and attach the login ops.");
        ui.label("3.  Unlock your vault when Signalmast asks.");
        ui.add_space(6.);
        if primary(ui, "Copy instructions").clicked() {
            ui.ctx().copy_text(guide_here());
            self.notice = "Instructions copied. Paste them in the chat with your assistant.".into()
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.label(bold("Names of logins"));
            let (text, button) = match self.agent.allow {
                Allow::Ask => ("Signalmast asks you first", None),
                Allow::Yes => ("Allowed until the vault locks", Some("Stop")),
                Allow::No => ("Refused", Some("Ask me again")),
            };
            ui.label(text);
            if button.is_some_and(|b| ui.button(b).clicked()) {
                self.agent.allow = Allow::Ask
            }
        });
        ui.weak("Passwords and keys always stay in the vault. The sessions, with their servers and notes, can be read without a question, and an AI service receives what its assistant reads.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{kittest::Queryable, Harness};
    use std::process::{Child, Command, Stdio};

    type Window = Harness<'static, App>;
    fn until(h: &mut Window, what: &str, mut done: impl FnMut(&App) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !done(h.state()) {
            assert!(Instant::now() < end, "{what}: {}", h.state().error);
            std::thread::sleep(Duration::from_millis(10));
            h.step()
        }
        h.run_steps(3)
    }
    /// The real CLI with the real window: list, attach, detach and set, with the vault locked,
    /// unlocked and refused.
    #[test]
    fn an_assistant_attaches_a_login_after_the_user_unlocks_the_vault() {
        let program = std::env::current_exe().unwrap();
        let folder = program.ancestors().nth(2).unwrap().to_owned();
        let program = folder.join(format!("signalmast-cli{}", std::env::consts::EXE_SUFFIX));
        if !program.exists() {
            return eprintln!("skipped: build signalmast-cli first");
        }
        let own = tempfile::tempdir().unwrap();
        let path = |name: &str| own.path().join(name).display().to_string();
        let (source, safe) = (path("list.json"), path("v.vault"));
        let mut v = vault::Vault::new(safe.clone().into());
        v.create("master").unwrap();
        let mut c = vault::Credential::default();
        c.username = "operator".into();
        c.password = "TOPSECRET".into();
        v.save("ops", c, None, "").unwrap();
        let other = Profile {
            host: "other.invalid".into(),
            ..Default::default()
        };
        let bound = v.session_password(&other, "TOPSECRET").unwrap();
        drop(v);

        let cli = |args: &[&str], input: &str| -> Child {
            let mut c = Command::new(&program)
                .args(args)
                .env("SIGNALMAST_SOURCE", &source)
                .env("SIGNALMAST_VAULT", &safe)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let mut to = c.stdin.take().unwrap();
            to.write_all(input.as_bytes()).unwrap();
            c
        };
        let end = |c: Child| -> (bool, String) {
            let out = c.wait_with_output().unwrap();
            let text = [out.stdout, out.stderr].concat();
            (out.status.success(), String::from_utf8(text).unwrap())
        };
        // Without a desktop there is nobody who can unlock the vault.
        let (ok, text) = end(cli(&["logins"], ""));
        assert!(!ok && text.contains("Open Signalmast Terminals"), "{text}");

        let row = |name: &str, kind| Profile {
            name: name.into(),
            host: "example.invalid".into(),
            kind,
            ..Default::default()
        };
        let mut h: Window = Harness::builder()
            .with_size([1150., 745.])
            .build_eframe(|cc| {
                let mut a = App {
                    home: true,
                    ..Default::default()
                };
                a.local.hints_seen = true;
                a.settings.source = source.clone();
                a.settings.vault = safe.clone();
                a.vault = vault::Vault::new(safe.clone().into());
                a.reload().unwrap();
                assert!(a.save(vec![
                    row("Lab/Web", Kind::Ssh),
                    row("Lab/Db", Kind::Sftp),
                    row("Lab/Old", Kind::Telnet),
                    row("Home", Kind::Ssh),
                ]));
                a.display.apply(&cc.egui_ctx);
                a.agent.listen(&beside(&folder), &cc.egui_ctx);
                a
            });
        h.run_steps(3);

        // The user unlocks the vault while the assistant waits.
        let waiting = cli(&["logins"], "");
        until(&mut h, "question", |a| a.agent.asking());
        assert!(h.state().modal());
        h.get_by_role(egui::accesskit::Role::PasswordInput).focus();
        h.run_steps(2);
        h.input_mut()
            .events
            .push(egui::Event::Text("master".into()));
        h.run_steps(2);
        h.get_by_label("Unlock").click();
        until(&mut h, "answer", |a| !a.agent.asking());
        let (ok, text) = end(waiting);
        assert!(
            ok && text.contains("operator") && text.contains(&bound),
            "{text}"
        );
        assert!(!text.contains("TOPSECRET"), "{text}");

        let mut done = |args: &[&str], input: &str| {
            let mut c = cli(args, input);
            until(&mut h, "command", |_| c.try_wait().unwrap().is_some());
            until(&mut h, "refresh", |a| a.refresh.is_none() && !a.agent.stale);
            let logins: Vec<_> = h.state().profiles.iter().map(|p| p.login.clone()).collect();
            let (ok, text) = end(c);
            (ok, text, logins)
        };
        let (_, text, _) = done(&["logins", "Home"], "");
        assert!(text.contains("ops") && !text.contains(&bound), "{text}");
        // No question this time, and the window shows the change.
        let (ok, text, logins) = done(&["attach", "Lab/", "ops"], "");
        assert!(ok && text.contains("Lab/Old"), "{text}");
        assert_eq!(logins, ["ops", "ops", "", ""]);
        for wrong in [&bound, "missing"] {
            let (ok, _, logins) = done(&["attach", "Home", wrong], "");
            assert!(!ok && logins[3].is_empty(), "{wrong}")
        }
        let (_, _, logins) = done(&["detach", "Lab/Db"], "");
        assert_eq!(logins, ["ops", "", "", ""]);
        let (ok, text, _) = done(&["set", "Lab"], r#"{"keepalive":45}"#);
        assert!(ok && text.contains(r#""changed":3"#), "{text}");
        let alive: Vec<_> = h.state().profiles.iter().map(|p| p.keepalive).collect();
        assert_eq!(alive, [45, 45, 45, 0]);
        assert_eq!(h.state().profiles[0].login, "ops");

        // A locked vault asks again, and a refusal lasts.
        h.state_mut().vault.lock();
        let waiting = cli(&["attach", "Home", "ops"], "");
        until(&mut h, "second question", |a| a.agent.asking());
        h.get_by_label("Don't allow").click();
        until(&mut h, "refusal", |a| !a.agent.asking());
        let (ok, text) = end(waiting);
        assert!(!ok && text.contains("does not allow"), "{text}");
        let mut again = cli(&["logins"], "");
        until(&mut h, "refused", |_| again.try_wait().unwrap().is_some());
        assert!(!end(again).0);
        let saved = std::fs::read_to_string(&source).unwrap();
        assert_eq!(saved.matches("\"ops\"").count(), 1, "{saved}");

        h.state_mut().agent.hang_up();
        assert!(!beside(&folder).exists());
    }
}
