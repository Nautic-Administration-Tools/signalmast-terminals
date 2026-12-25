//! Plugins that add commands and types of session. A plugin is a folder with a `plugin.json` and
//! a program. Signalmast reads the description at the start. The program runs only for one command or
//! session, in a process of its own, and only while its files are the ones that the user approved.
mod approvals;
mod files;
mod folder;
mod run;
mod terminal;

pub use approvals::Approvals;
pub use files::digest;
pub use folder::connector;
pub use run::{start, Event, Login, Reply, Request, Run, Session, Stop};
pub use terminal::{command, connect};

use anyhow::{bail, ensure, Context, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
};

/// The version of the messages between Signalmast and a plugin.
pub const PROTOCOL: u32 = 1;
const MANIFEST: &str = "plugin.json";
const MAX_PLUGINS: usize = 100;
const MAX_COMMANDS: usize = 50;
const MAX_ARGUMENTS: usize = 100;

/// What a command receives. The user sees this list before the plugin is turned on.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Need {
    Session,
    Selection,
    Output,
    Login,
}
impl Need {
    pub fn label(self) -> &'static str {
        match self {
            Self::Session => "Name, address and user name of the open session",
            Self::Selection => "Text that you selected in the terminal",
            Self::Output => "All text of the open terminal",
            Self::Login => {
                "The saved login of the session: password or private key. Signalmast asks every time"
            }
        }
    }
}
#[derive(Clone, PartialEq, Debug)]
pub struct Command {
    pub id: String,
    pub name: String,
    pub needs: Vec<Need>,
}
impl Command {
    pub fn needs(&self, need: Need) -> bool {
        self.needs.contains(&need)
    }
}
/// What happens in the tab of a session.
#[derive(Clone, PartialEq, Debug)]
pub enum Opens {
    /// The plugin carries the bytes of a terminal.
    Terminal,
    /// Signalmast starts this installed program in a terminal. The plugin itself does not run.
    Program(Vec<String>),
    /// The plugin answers the questions of the file browser.
    Files,
}
/// A type of session. The editor shows only the fields that it asks for.
#[derive(Clone, PartialEq, Debug)]
pub struct Type {
    /// The plugin and this type, as sessions store it.
    pub key: String,
    pub name: String,
    pub opens: Opens,
    /// What the address is called, such as Container.
    pub address: Option<String>,
    /// The usual port. Zero has none, and the user types it.
    pub port: Option<u16>,
    pub user: bool,
    pub login: bool,
}
impl Type {
    /// The id without that of the plugin.
    pub fn id(&self) -> &str {
        self.key.rsplit('/').next().unwrap_or_default()
    }
    pub fn terminal(&self) -> bool {
        self.opens != Opens::Files
    }
    /// The installed program and its arguments for one session. Values are whole arguments or
    /// parts of them and never pass through a shell.
    pub fn command(&self, s: &Session) -> Result<(String, Vec<String>)> {
        let Opens::Program(words) = &self.opens else {
            bail!("This type of session starts no program")
        };
        for (value, what) in [(&s.host, "address"), (&s.user, "user name")] {
            // The program would read it as an option.
            ensure!(
                !value.starts_with('-'),
                "The {what} cannot start with a dash"
            );
            // A shared catalog can have any text here, and the program can be a shell.
            let plain = |c: char| c.is_alphanumeric() || "._-:/\\@+=,~[]".contains(c);
            ensure!(
                value.chars().all(plain),
                "The {what} can have only letters, digits and . _ - : / \\ @ + = , ~ [ ]"
            );
        }
        let used = |mark: &str| words.iter().any(|w| w.contains(mark));
        ensure!(
            !used("{address}") || !s.host.is_empty(),
            "Enter the address"
        );
        ensure!(!used("{user}") || !s.user.is_empty(), "Enter the user name");
        ensure!(!used("{port}") || s.port > 0, "Enter the port");
        let mut words = words.iter().map(|w| fill(w, s));
        let program = words.next().context("No program")?;
        Ok((program, words.collect()))
    }
}
/// Replace the marks in one pass, so that a value which looks like a mark stays as it is.
fn fill(word: &str, s: &Session) -> String {
    let (mut out, mut rest) = (String::new(), word);
    while let Some(at) = rest.find('{') {
        out += &rest[..at];
        rest = &rest[at..];
        let port = s.port.to_string();
        let marks = [
            ("{address}", &s.host),
            ("{user}", &s.user),
            ("{port}", &port),
        ];
        match marks.iter().find(|(mark, _)| rest.starts_with(mark)) {
            Some((mark, value)) => {
                out += value;
                rest = &rest[mark.len()..]
            }
            None => {
                out.push('{');
                rest = &rest[1..]
            }
        }
    }
    out + rest
}
#[derive(Clone, PartialEq, Debug)]
pub struct Plugin {
    pub id: String,
    pub name: String,
    pub version: String,
    pub folder: PathBuf,
    /// Relative to the folder. Types that start an installed program need none.
    pub program: Option<PathBuf>,
    pub commands: Vec<Command>,
    pub types: Vec<Type>,
}
impl Plugin {
    /// Everything that any of the commands receives.
    pub fn needs(&self) -> Vec<Need> {
        use Need::*;
        let all = [Session, Selection, Output, Login];
        let used = |n: &Need| {
            let types = self
                .types
                .iter()
                .any(|t| *n == Session || *n == Login && t.login);
            types || self.commands.iter().any(|c| c.needs(*n))
        };
        all.into_iter().filter(used).collect()
    }
}
/// A folder that is no working plugin, and why.
#[derive(Clone, PartialEq, Debug)]
pub struct Broken {
    pub folder: PathBuf,
    pub why: String,
}

#[derive(Deserialize)]
struct Manifest {
    id: String,
    name: String,
    #[serde(default)]
    version: String,
    protocol: u32,
    #[serde(default)]
    program: Programs,
    adds: Vec<Add>,
}
#[derive(Deserialize, Default)]
struct Programs {
    windows: Option<PathBuf>,
    linux: Option<PathBuf>,
    macos: Option<PathBuf>,
}
#[derive(Deserialize)]
struct Add {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    needs: Vec<Need>,
    address: Option<String>,
    port: Option<u16>,
    #[serde(default)]
    user: bool,
    #[serde(default)]
    run: Vec<String>,
}

/// Read every plugin folder in `root`. This starts and hashes nothing.
pub fn scan(root: &Path) -> Vec<Result<Plugin, Broken>> {
    let Ok(entries) = fs::read_dir(root) else {
        // Most people have no plugins.
        return vec![];
    };
    let mut folders: Vec<_> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    folders.sort();
    folders.truncate(MAX_PLUGINS);
    let mut ids = HashSet::new();
    let read = |folder: PathBuf| {
        let plugin = read(&folder).and_then(|p| {
            ensure!(
                ids.insert(p.id.clone()),
                "Another folder has the id {}",
                p.id
            );
            Ok(p)
        });
        plugin.map_err(|e| Broken {
            folder,
            why: format!("{e:#}"),
        })
    };
    folders.into_iter().map(read).collect()
}
/// The plugin as its files are now, and their digest, for the user to approve.
pub fn inspect(folder: &Path) -> Result<(Plugin, String)> {
    let copy = files::Snapshot::new(folder, &|| false)?;
    let plugin = Plugin {
        folder: folder.into(),
        ..read(copy.path())?
    };
    Ok((plugin, copy.digest.clone()))
}
/// Read the description of one plugin.
pub fn read(folder: &Path) -> Result<Plugin> {
    files::real(folder)?;
    let mut text = String::new();
    fs::File::open(folder.join(MANIFEST))
        .with_context(|| format!("Cannot open {MANIFEST}"))?
        .take(64 * 1024)
        .read_to_string(&mut text)
        .with_context(|| format!("Cannot read {MANIFEST}"))?;
    // Some editors start a file with a byte order mark.
    let text = text.trim_start_matches('\u{feff}');
    let m: Manifest = serde_json::from_str(text).with_context(|| format!("{MANIFEST} is wrong"))?;
    ensure!(
        m.protocol == PROTOCOL,
        "This plugin needs another version of Signalmast (protocol {}, this is {PROTOCOL})",
        m.protocol
    );
    ensure!(
        identifier(&m.id),
        "The id may have small letters, digits, dots and dashes, and at most 64 of them"
    );
    let program = if cfg!(windows) {
        m.program.windows
    } else if cfg!(target_os = "macos") {
        m.program.macos
    } else {
        m.program.linux
    };
    if let Some(program) = &program {
        inside(folder, program)?;
    }
    let (mut commands, mut types): (Vec<Command>, Vec<Type>) = (vec![], vec![]);
    for add in m.adds {
        // A newer plugin can add more than this version knows.
        if !["command", "terminal", "files"].contains(&add.kind.as_str()) {
            continue;
        }
        ensure!(
            identifier(&add.id),
            "The {} has a wrong id: {}",
            add.kind,
            shown(&add.id)
        );
        ensure!(
            commands.iter().all(|c| c.id != add.id) && types.iter().all(|t| t.id() != add.id),
            "Two entries have the id {}",
            add.id
        );
        let name = named(&add.name).with_context(|| format!("The {} {}", add.kind, add.id))?;
        ensure!(
            program.is_some() || !add.run.is_empty(),
            "This plugin has no program for this operating system"
        );
        if add.kind == "command" {
            ensure!(add.run.is_empty(), "Only a terminal can have run");
            commands.push(Command {
                name,
                id: add.id,
                needs: add.needs,
            })
        } else {
            types.push(session_type(&m.id, name, add)?)
        }
    }
    ensure!(
        !commands.is_empty() || !types.is_empty(),
        "This plugin adds nothing that this version of Signalmast knows"
    );
    ensure!(
        commands.len() + types.len() <= MAX_COMMANDS,
        "This plugin adds more than {MAX_COMMANDS} commands and types"
    );
    Ok(Plugin {
        name: named(&m.name).context("The plugin")?,
        version: shown(&m.version),
        id: m.id,
        folder: folder.into(),
        program,
        commands,
        types,
    })
}
fn session_type(plugin: &str, name: String, add: Add) -> Result<Type> {
    let id = &add.id;
    let known = |n: &Need| matches!(n, Need::Session | Need::Login);
    ensure!(
        add.needs.iter().all(known),
        "The session type {id} can need only session and login"
    );
    let login = add.needs.contains(&Need::Login);
    let opens = match (add.kind.as_str(), add.run.is_empty()) {
        ("files", true) => Opens::Files,
        ("files", false) => bail!("Only a terminal can have run"),
        (_, true) => Opens::Terminal,
        (_, false) => {
            // Everyone can read the arguments of a program.
            ensure!(
                !login,
                "{id} starts a program, which cannot receive a login"
            );
            check_run(&add.run).with_context(|| format!("The run of {id}"))?;
            Opens::Program(add.run)
        }
    };
    let address = match &add.address {
        Some(text) => Some(named(text).with_context(|| format!("The address of {id}"))?),
        None => None,
    };
    Ok(Type {
        key: format!("{plugin}/{id}"),
        name,
        opens,
        address,
        port: add.port,
        user: add.user,
        login,
    })
}
fn check_run(run: &[String]) -> Result<()> {
    let program = run.first().map_or("", String::as_str);
    let plain = |c: char| c.is_ascii_alphanumeric() || "._-+".contains(c);
    ensure!(
        !program.is_empty() && !program.starts_with(['-', '.']) && program.chars().all(plain),
        "must start with the name of an installed program, without a folder"
    );
    // Windows gives the arguments of a script to cmd.exe, which reads them as commands.
    let lower = program.to_ascii_lowercase();
    ensure!(
        !lower.ends_with(".cmd") && !lower.ends_with(".bat"),
        "must name a program, not a script"
    );
    ensure!(
        run.len() <= MAX_ARGUMENTS && run.iter().all(|w| w.len() <= 4096 && *w == visible(w)),
        "has arguments that are too long or have hidden characters"
    );
    Ok(())
}
fn identifier(id: &str) -> bool {
    let known = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || ".-_".contains(c);
    (1..=64).contains(&id.len()) && id.chars().all(known)
}
/// Text of a plugin on one line, without characters that hide or reorder something.
pub fn shown(text: &str) -> String {
    visible(text).trim().chars().take(80).collect()
}
fn visible(text: &str) -> String {
    let odd = |c: char| {
        c.is_control()
            || matches!(c, '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
    };
    text.chars().map(|c| if odd(c) { ' ' } else { c }).collect()
}
fn named(text: &str) -> Result<String> {
    let name = shown(text);
    ensure!(!name.is_empty(), "has no name");
    Ok(name)
}
/// The program must be a file in the folder of the plugin, because only that is approved.
fn inside(folder: &Path, program: &Path) -> Result<PathBuf> {
    // A colon names a hidden stream of a file on Windows.
    let normal = |c: Component| match c {
        Component::Normal(name) => !cfg!(windows) || !name.to_string_lossy().contains(':'),
        _ => false,
    };
    ensure!(
        program.components().all(normal) && program.components().count() > 0,
        "The program must be inside the folder of the plugin"
    );
    let path = folder.join(program);
    if cfg!(windows) {
        let ending = program.extension().unwrap_or_default().to_ascii_lowercase();
        ensure!(
            ["exe", "cmd", "bat"].iter().any(|e| ending == *e),
            "The program must be an .exe, .cmd or .bat file"
        );
    }
    match fs::symlink_metadata(&path) {
        Ok(m) if m.is_file() => Ok(path),
        Ok(_) => bail!("{} is not a file", program.display()),
        Err(_) => bail!("{} is missing", program.display()),
    }
}

#[cfg(test)]
mod tests;
