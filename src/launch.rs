//! Starting sessions and putting them in tabs.
use super::*;
use anyhow::Context;

/// Files over a protocol that `connect` starts. The login stays with the tab for Reconnect.
fn remote_files(
    name: &str,
    p: &Profile,
    login: remote::Login,
    connect: fn(&Profile, remote::Login) -> remote::Connector,
) -> View {
    let (p, kept) = (p.clone(), login.clone());
    View::Files(sftp::Browser::server(name, login, move || {
        connect(&p, kept.clone())
    }))
}
/// Say what to do about a session that could not start.
pub fn explain(e: &anyhow::Error, program: &str) -> String {
    let missing = e.chain().any(|c| {
        c.downcast_ref::<std::io::Error>()
            .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    });
    let text = format!("{e:#}");
    if missing || text.contains("(os error 2)") {
        let name = std::path::Path::new(program)
            .file_name()
            .map_or(program.into(), |n| n.to_string_lossy());
        return format!(
            "Could not start {name}, because it is not installed or not on PATH. \
             Install it and try again."
        );
    }
    format!("Could not start the session: {text}")
}
/// What lets a server reach files, keys or devices of this computer. The clipboard is not here,
/// because nearly every remote desktop shares it.
const EXPOSING: [&str; 9] = [
    "Plugin program",
    "SSH agent forwarding",
    "X11 access",
    "Windows network sign-in",
    "RDP drives",
    "RDP printers",
    "RDP smart cards",
    "RDP microphone",
    "RDP serial and parallel ports",
];
/// A session that runs and needs a tab.
struct Started {
    view: View,
    /// The private key file that OpenSSH reads. It goes away with the tab.
    key: Option<tempfile::NamedTempFile>,
    x11: X11,
    plugin: Option<signalmast_plugins::Stop>,
}
#[derive(Default)]
struct X11 {
    display: Option<x11::Display>,
    /// Where `ssh` has to start.
    folder: Option<PathBuf>,
    /// Why graphical programs do not work.
    trouble: Option<String>,
}
impl App {
    pub fn remember_recent(&mut self) {
        if !self.display.remember {
            return;
        }
        self.local.recent = self
            .recent
            .iter()
            .filter(|p| !p.name.is_empty())
            .map(workspace::key)
            .collect();
        self.save_local()
    }
    pub fn launch(&mut self, p: Profile) {
        self.start(p, Place::default())
    }
    pub fn start(&mut self, p: Profile, place: Place) {
        self.error.clear();
        if p.kind == Kind::Plugin && self.capture.is_none() {
            // Before any question about a login.
            if let Err(e) = self.plugins.kind(&p.plugin) {
                self.error = e.to_string();
                return;
            }
        }
        self.place = place;
        if let Some(grants) = self.asks_for(&p) {
            self.approve = Some((p, grants));
            return;
        }
        self.log_in(p)
    }
    /// What a session gives the server while nobody on this computer agreed to it. Others can
    /// edit a catalog on a server, so only its sessions are checked.
    pub fn asks_for(&self, p: &Profile) -> Option<protocol::SessionGrants> {
        if self.capture.is_some() {
            return None;
        }
        let mut grants = protocol::session_grants(p);
        // Without a saved login, the AWS credentials of this computer go to that server.
        let exposes = |label: &str| {
            EXPOSING.contains(&label) || label == "Custom S3 endpoint" && p.login.is_empty()
        };
        grants.labels.retain(|label| exposes(label));
        if grants.labels.is_empty() || self.local.approved.contains(&grants.fingerprint) {
            return None;
        }
        // What the user typed on this computer is not in the catalog.
        let same = |q: &Profile| protocol::session_grants(q).fingerprint == grants.fingerprint;
        let shared = self.shared.contains(&grants.fingerprint)
            // A catalog in a synchronized folder can be shared as well. Sessions that the user
            // saved here do not ask, see `save_session`.
            || (catalog::remote(&self.settings.source) || p.kind == Kind::Plugin)
                && self.profiles.iter().any(same);
        shared.then_some(grants)
    }
    /// Remember that the user agreed on this computer.
    pub fn allow(&mut self, fingerprint: String) {
        if !self.local.approved.contains(&fingerprint) {
            self.local.approved.push(fingerprint);
            // Old entries belong to sessions that changed long ago.
            let extra = self.local.approved.len().saturating_sub(2000);
            self.local.approved.drain(..extra);
            self.save_local()
        }
    }
    pub fn log_in(&mut self, p: Profile) {
        if !p.login.is_empty() {
            self.item_password = Default::default();
            self.pending = Some(p);
            return;
        }
        self.connect(p, None)
    }
    pub fn connect(&mut self, p: Profile, credential: Option<vault::Credential>) {
        let place = std::mem::take(&mut self.place);
        let beside = self.display.sftp_sidebar
            && self.capture.is_none()
            && p.kind == Kind::Ssh
            && !place
                .replace
                .is_some_and(|id| self.tabs.iter().any(|t| t.owner == Some(id)));
        let again = credential.clone().filter(|_| beside);
        let mut program = String::new();
        let started = self.open_session(p.clone(), credential, &mut program);
        match started {
            Err(e) => self.error = explain(&e, &program),
            Ok(None) => {
                self.error.clear();
                self.notice = format!("Opened {}", title(&p));
                self.remember_use(&p)
            }
            Ok(Some(new)) => {
                self.error.clear();
                let id = self.add_tab(p.clone(), new.view, new.key, place);
                if let Some(i) = self.index_of(id) {
                    self.tabs[i].x11 = new.x11.display;
                    self.tabs[i].plugin = new.plugin
                }
                if let Some(text) = new.x11.trouble {
                    self.notice = text
                }
                if beside {
                    self.files_beside(&p, id, again)
                }
            }
        }
    }
    /// Starts the session, or a program with a window of its own and returns nothing. `program`
    /// tells the caller what was started, also when that failed.
    #[cfg_attr(
        not(all(feature = "rdp", feature = "vnc", feature = "x11")),
        allow(unreachable_code)
    )]
    fn open_session(
        &self,
        mut p: Profile,
        credential: Option<vault::Credential>,
        program: &mut String,
    ) -> anyhow::Result<Option<Started>> {
        let saved_login = !p.login.is_empty();
        off::check(p.kind)?;
        if p.kind == Kind::Plugin && self.capture.is_none() {
            protocol::validate(&p)?;
            return self.open_plugin(&p, credential, program).map(Some);
        }
        let access = match credential {
            Some(c) => auth::apply(&mut p, c)?,
            None => Default::default(),
        };
        if matches!(p.kind, Kind::File | Kind::Browser) {
            shellopen::open(&p)?;
            return Ok(None);
        }
        let mut args = vec![];
        if p.kind.built_in() {
            protocol::validate(&p)?;
        } else {
            (*program, args) = protocol::command(&p)?;
        }
        let x11 = self.prepare_x11(&p, &mut args);
        if p.kind.external() {
            let mut client = std::process::Command::new(&*program).args(args).spawn()?;
            std::thread::spawn(move || {
                let _ = client.wait();
            });
            return Ok(None);
        }
        let login = |password| remote::Login::new(password, saved_login);
        let password = access.password;
        let view = match p.kind {
            Kind::Rdp if password.is_empty() => View::Desktop(rdp::Rdp::new(&p)),
            Kind::Rdp => View::Desktop(rdp::Rdp::with_password(&p, password)),
            Kind::Sftp if self.capture.is_some() => {
                View::Files(sftp::Browser::remote("SFTP", demo::files()))
            }
            Kind::Sftp => View::Files(sftp::Browser::new(&p, login(password))?),
            Kind::Ftp => remote_files("FTP", &p, login(password), ftp::connector),
            Kind::AwsS3 => remote_files("S3", &p, login(password), s3::connector),
            Kind::Vnc => View::Vnc(vnc::Vnc::new(&p, password)),
            Kind::Xdmcp => View::Screen(x11::Desktop::new(&p, self.display.x11_primary)),
            _ => {
                let mut t = match p.kind {
                    _ if self.capture.is_some() => demo::terminal(&p),
                    Kind::Telnet => Terminal::from_link(telnet::connect(&p)),
                    Kind::Rsh => Terminal::from_link(rsh::connect(&p)),
                    Kind::Mosh => Terminal::from_link(mosh::connect(&p, password)?).repainted(),
                    Kind::Serial => Terminal::from_link(serial::connect(&p)),
                    _ => self.start_program(&p, program, &args, password, &x11)?,
                };
                self.dress(&p, &mut t);
                View::Shell(t)
            }
        };
        Ok(Some(Started {
            view,
            key: access.key,
            x11,
            plugin: None,
        }))
    }
    /// The settings of the user and of the session.
    fn dress(&self, p: &Profile, t: &mut Terminal) {
        t.set_name(&title(p));
        t.configure(&self.display.terminal);
        if p.terminal_font > 0. {
            t.font_size = p.terminal_font.clamp(8., 40.)
        } else if self.display.font >= 8 {
            t.font_size = self.display.font.min(40) as f32
        }
    }
    fn open_plugin(
        &self,
        p: &Profile,
        credential: Option<vault::Credential>,
        program: &mut String,
    ) -> anyhow::Result<Started> {
        use signalmast_plugins::Opens;
        let (plugin, kind) = self.plugins.kind(&p.plugin)?;
        // Another running Signalmast may have turned it off.
        let approvals = signalmast_plugins::Approvals::read();
        let approved = approvals.get(&plugin.folder);
        let approved = approved.with_context(|| plugins::off(&plugin.name))?;
        anyhow::ensure!(
            kind.login || credential.is_none() && p.login.is_empty(),
            "{} takes no login. Edit the session and remove its saved login",
            kind.name
        );
        let login = match credential {
            Some(c) => Some(plugins::login(p, c)?),
            None => None,
        };
        let mut session = plugins::session(p);
        anyhow::ensure!(
            kind.port.is_none() || session.port > 0,
            "Enter the port in the session settings"
        );
        if let Some(login) = login.as_ref().filter(|l| !l.username.is_empty()) {
            session.user = login.username.clone()
        }
        let started = |view, stop| Started {
            view,
            key: None,
            x11: X11::default(),
            plugin: stop,
        };
        if let Opens::Program(_) = kind.opens {
            let (name, args) = signalmast_plugins::command(plugin, approved, &kind.key, &session)?;
            *program = protocol::installed(p.kind, &name)?;
            let mut t = Terminal::start(program, &args, vec![], None)?;
            self.dress(p, &mut t);
            return Ok(started(View::Shell(t), None));
        }
        let request = signalmast_plugins::Request {
            protocol: signalmast_plugins::PROTOCOL,
            command: kind.id().into(),
            session: Some(session),
            selection: None,
            output: None,
            login,
        };
        let (stop, plugin, approved) = (Default::default(), plugin.clone(), approved.to_owned());
        let view = if kind.opens == Opens::Files {
            let connect = signalmast_plugins::connector(plugin, approved, request, &stop);
            // Reconnect goes through the app, which asks for the login again.
            View::Files(sftp::Browser::remote(&kind.name, connect))
        } else {
            let link = signalmast_plugins::connect(plugin, approved, request, &stop);
            let mut t = Terminal::from_link(link);
            self.dress(p, &mut t);
            View::Shell(t)
        };
        Ok(started(view, Some(stop)))
    }
    /// The built-in X server for a session that forwards X11. A terminal is worth having without
    /// graphical programs too, so a failure only takes the forwarding out of `args`.
    fn prepare_x11(&self, p: &Profile, args: &mut Vec<String>) -> X11 {
        let mut x = X11::default();
        let wanted = p.kind == Kind::Ssh && p.x11 && self.capture.is_none();
        if !wanted || !x11::built_in() || self.display.x11_external {
            return x;
        }
        let ready = x11::Display::open(&title(p), self.display.x11_primary)
            .and_then(|mut d| Ok((d.options(args)?, d)));
        match ready {
            Ok((folder, display)) => (x.folder, x.display) = (folder, Some(display)),
            Err(e) => {
                args.retain(|a| a != "-X");
                x.trouble = Some(format!(
                    "Graphical programs do not work in this session: {e:#}"
                ))
            }
        }
        x
    }
    fn start_program(
        &self,
        p: &Profile,
        program: &str,
        args: &[String],
        password: zeroize::Zeroizing<String>,
        x11: &X11,
    ) -> anyhow::Result<Terminal> {
        let mut env = askpass::password_env_for(p, program, args, password)?;
        env.extend(x11.display.iter().flat_map(x11::Display::env));
        // Where VcXsrv and Xming listen when nothing else is set.
        if cfg!(windows)
            && p.x11
            && self.display.x11_external
            && std::env::var_os("DISPLAY").is_none()
        {
            env.push(("DISPLAY".into(), "127.0.0.1:0.0".into()))
        }
        let t = Terminal::start(program, args, env, x11.folder.as_deref())?;
        if let Some(text) = &x11.trouble {
            t.note(text)
        }
        Ok(t)
    }
    /// Put a started session in its tab. Reconnecting keeps the id, position and name.
    pub fn add_tab(
        &mut self,
        profile: Profile,
        view: View,
        key: Option<tempfile::NamedTempFile>,
        place: Place,
    ) -> u64 {
        if let Some(i) = place.replace.and_then(|id| self.index_of(id)) {
            let id = self.tabs[i].id;
            if matches!(view, View::Shell(_)) && self.tabs[i].window.is_none() {
                self.leave_multi(id)
            }
            let owner = self.tabs[i].owner;
            let t = &mut self.tabs[i];
            match (&mut t.term, view) {
                // Keeps the folder and the files that are being edited.
                (View::Files(old), View::Files(new)) => old.resume(new),
                (old, new) => *old = new,
            }
            t._key = key;
            t.ended = None;
            t.news = false;
            t.followed.clear();
            if owner.is_none() {
                self.activate(i)
            }
            return id;
        }
        let id = self.next_id();
        let mut tab = Tab::new(id, profile.clone(), view);
        tab._key = key;
        tab.name = place.name;
        tab.owner = place.owner.filter(|o| self.index_of(*o).is_some());
        let beside = tab.owner.is_some();
        if tab.shell() {
            self.leave_multi(id)
        }
        self.tabs.push(tab);
        if beside {
            match self.tabs.last().and_then(|t| t.owner) {
                Some(owner) if self.shown_files(owner).is_some() => {
                    self.shown_files(owner).into_iter().for_each(|f| *f = true)
                }
                _ => self.show_side(Side::Files),
            }
        } else {
            self.activate(self.tabs.len() - 1);
            self.remember_use(&profile)
        }
        self.remember_tabs();
        id
    }
    /// A new connection can ask for a password. Typing it must not reach the other terminals.
    pub fn leave_multi(&mut self, id: u64) {
        if self.multi.as_mut().is_some_and(|m| m.skip.insert(id)) {
            self.notice =
                "MultiExec leaves out the terminal that was just added. Log in if needed, then \
                 choose Include."
                    .into()
        }
    }
    pub fn remember_use(&mut self, p: &Profile) {
        self.recent.retain(|q| !workspace::same(p, q));
        self.recent.insert(0, p.clone());
        self.recent.truncate(12);
        self.remember_recent()
    }
    pub fn files_beside(&mut self, p: &Profile, owner: u64, c: Option<vault::Credential>) {
        let p = files::profile(p);
        // A credential for one protocol is never reused for another.
        if c.as_ref().is_some_and(|c| c.check_for(&p).is_err()) {
            self.notice =
                "Files need their own SFTP login. Choose Files above the terminal to select it."
                    .into();
            return;
        }
        self.place = Place {
            owner: Some(owner),
            ..Default::default()
        };
        self.connect(p, c)
    }
    pub fn new_session(&mut self, kind: Kind) {
        let p = Profile {
            kind,
            // Copy and paste between desktops is what most people expect.
            rdp_clipboard: kind == Kind::Rdp,
            ..Default::default()
        };
        if kind == Kind::Local {
            self.launch(p)
        } else {
            self.edit = Some((None, p))
        }
    }
}
