//! Public keys in ~/.ssh and key generation through the system OpenSSH.
use super::job::{self, Job};
use crate::askpass::{Channel, ASK};
use anyhow::{bail, ensure, Context, Result};
use eframe::egui;
use std::{
    env,
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
    thread,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum KeyType {
    #[default]
    Ed25519,
    Rsa4096,
}

pub struct Key {
    pub path: PathBuf,
    pub name: String,
    pub fingerprint: String,
}

fn keygen() -> Result<PathBuf> {
    #[cfg(windows)]
    let paths = [
        PathBuf::from(env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
            .join(r"System32\OpenSSH\ssh-keygen.exe"),
    ];
    #[cfg(not(windows))]
    let paths = ["/usr/bin/ssh-keygen", "/usr/local/bin/ssh-keygen"].map(PathBuf::from);
    paths
        .into_iter()
        .find(|p| p.is_file())
        .context("ssh-keygen was not found. Add the OpenSSH Client feature in your system settings")
}

pub fn folder() -> Option<PathBuf> {
    let home = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    env::var_os(home)
        .map(|h| PathBuf::from(h).join(".ssh"))
        .filter(|p| p.is_absolute())
}

pub fn read_public(path: &Path) -> Result<String> {
    let mut text = String::new();
    File::open(path)?
        .take(16 * 1024)
        .read_to_string(&mut text)?;
    let text = text.trim();
    ensure!(
        !text.contains("PRIVATE KEY") && !text.is_empty(),
        "This file is not a public key"
    );
    Ok(text.to_owned())
}

fn fingerprint(path: &Path) -> Result<String> {
    let output = job::command(keygen()?)
        .arg("-lf")
        .arg(path)
        .stdin(Stdio::null())
        .output()?;
    ensure!(output.status.success(), "Not a readable key");
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

pub fn list(dir: &Path) -> Result<Vec<Key>> {
    let entries = match fs::read_dir(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries.with_context(|| format!("Cannot read {}", dir.display()))?,
    };
    let mut paths: Vec<_> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "pub") && p.is_file())
        .take(100)
        .collect();
    paths.sort();
    Ok(paths
        .into_iter()
        .map(|path| Key {
            name: path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            fingerprint: fingerprint(&path).unwrap_or_else(|e| e.to_string()),
            path,
        })
        .collect())
}

pub fn file_name(name: &str) -> Result<&str> {
    let name = name.trim();
    ensure!(
        !name.is_empty()
            && name.len() <= 64
            && !name.starts_with(['.', '-'])
            && !name.ends_with(".pub")
            && !name.ends_with('.')
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
        "Use a plain file name with letters, digits, dot, dash or underscore"
    );
    Ok(name)
}

/// Answers the passphrase questions of one ssh-keygen run.
pub fn answer(channel: &Channel, passphrase: &str) {
    while let Some(asked) = channel.accept(4096) {
        let Ok((question, mut socket)) = asked else {
            continue;
        };
        if question.starts_with("Enter passphrase") || question.starts_with("Enter same") {
            let mut reply = Zeroizing::new(Vec::with_capacity(passphrase.len() + 1));
            reply.extend_from_slice(passphrase.as_bytes());
            reply.push(b'\n');
            let _ = socket.write_all(&reply);
        }
    }
}

/// Creates a key pair without replacing anything. The passphrase reaches ssh-keygen only
/// through `askpass`, which is this executable in the app.
pub fn generate(
    dir: &Path,
    name: &str,
    kind: KeyType,
    comment: &str,
    passphrase: &str,
    askpass: &Path,
) -> Result<PathBuf> {
    let name = file_name(name)?;
    ensure!(
        comment.len() <= 200 && !comment.chars().any(char::is_control),
        "Use a shorter comment without line breaks"
    );
    ensure!(
        passphrase.is_empty()
            || (5..=1000).contains(&passphrase.len()) && !passphrase.contains(['\r', '\n', '\0']),
        "Use a passphrase of 5 characters or more"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    #[cfg(not(unix))]
    fs::create_dir_all(dir)?;
    let path = dir.join(name);
    for existing in [path.clone(), dir.join(format!("{name}.pub"))] {
        ensure!(
            fs::symlink_metadata(&existing).is_err(),
            "{} already exists. Choose another name",
            existing.display()
        );
    }
    let mut command = job::command(keygen()?);
    command.args(match kind {
        KeyType::Ed25519 => &["-q", "-t", "ed25519"][..],
        KeyType::Rsa4096 => &["-q", "-t", "rsa", "-b", "4096"][..],
    });
    command
        .arg("-C")
        .arg(comment)
        .arg("-f")
        .arg(&path)
        // With no input, ssh-keygen's own "Overwrite?" question is answered with no.
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .env_remove(ASK);
    let channel = if passphrase.is_empty() {
        command.args(["-N", ""]);
        None
    } else {
        let channel = Channel::open()?;
        command
            .env("SSH_ASKPASS", askpass)
            .env("SSH_ASKPASS_REQUIRE", "force")
            .env(
                "DISPLAY",
                env::var_os("DISPLAY").unwrap_or_else(|| ":0".into()),
            )
            .env(ASK, channel.value()?);
        Some(channel)
    };
    let mut child = command.spawn()?;
    let started = Instant::now();
    let status = loop {
        if let Some(channel) = &channel {
            answer(channel, passphrase);
        }
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() > Duration::from_secs(120) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("ssh-keygen did not finish. Try again");
        }
        thread::sleep(Duration::from_millis(20));
    };
    let mut error = String::new();
    if let Some(stream) = child.stderr.take() {
        let _ = stream.take(2048).read_to_string(&mut error);
    }
    ensure!(
        status.success(),
        "ssh-keygen could not create the key. {}",
        error.trim()
    );
    Ok(path)
}

#[derive(Default)]
struct Form {
    name: String,
    kind: KeyType,
    comment: String,
    passphrase: Zeroizing<String>,
    again: Zeroizing<String>,
    unprotected: bool,
}

enum Done {
    Listed(Result<Vec<Key>, String>),
    Created(Result<PathBuf, String>),
}

#[derive(Default)]
pub struct Keys {
    /// None selects ~/.ssh.
    pub dir: Option<PathBuf>,
    job: Option<Job<Done>>,
    creating: bool,
    keys: Option<Vec<Key>>,
    form: Form,
    status: String,
    error: String,
}
impl Keys {
    pub fn close(&mut self) {
        self.form = Default::default();
        // A running generation finishes on its own; the list is read again next time.
        if !self.creating {
            self.job = None;
            self.keys = None;
        }
    }

    fn dir(&self) -> Option<PathBuf> {
        self.dir.clone().or_else(folder)
    }

    fn refresh(&mut self, ctx: &egui::Context) {
        let Some(dir) = self.dir() else {
            self.error = "Your home folder is not set".into();
            self.keys = Some(Vec::new());
            return;
        };
        self.job = Some(Job::spawn(ctx, move |sink| {
            sink.send(Done::Listed(list(&dir).map_err(|e| format!("{e:#}"))));
        }));
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let Some(job) = &mut self.job else { return };
        let results = job.poll();
        if job.done() {
            self.job = None;
            self.creating = false;
        }
        for result in results {
            match result {
                Done::Listed(Ok(keys)) => self.keys = Some(keys),
                Done::Listed(Err(e)) => {
                    self.keys = Some(Vec::new());
                    self.error = e
                }
                Done::Created(Ok(path)) => {
                    self.status = format!("Created {}", path.display());
                    self.creating = false;
                    self.refresh(ctx);
                }
                Done::Created(Err(e)) => self.error = e,
            }
        }
    }

    fn create(&mut self, ctx: &egui::Context) {
        self.status.clear();
        self.error.clear();
        if *self.form.passphrase != *self.form.again {
            self.error = "The passphrases differ. Type them again".into();
            return;
        }
        if self.form.passphrase.is_empty() && !self.form.unprotected {
            self.error = "Enter a passphrase, or tick the box to create the key without one".into();
            return;
        }
        let Some(dir) = self.dir() else { return };
        let (name, kind, comment) = (
            self.form.name.clone(),
            self.form.kind,
            self.form.comment.clone(),
        );
        let passphrase = std::mem::take(&mut self.form.passphrase);
        self.form.again = Default::default();
        self.creating = true;
        self.job = Some(Job::spawn(ctx, move |sink| {
            let result = env::current_exe()
                .map_err(Into::into)
                .and_then(|exe| generate(&dir, &name, kind, &comment, &passphrase, &exe));
            sink.send(Done::Created(result.map_err(|e| format!("{e:#}"))));
        }));
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        self.poll(ui.ctx());
        if self.keys.is_none() && self.job.is_none() {
            self.refresh(ui.ctx());
        }
        if self.form.name.is_empty() {
            self.form.name = "id_ed25519".into();
        }
        egui::ScrollArea::vertical()
            .max_height(360.)
            .show(ui, |ui| {
                if let Some(dir) = self.dir() {
                    ui.weak(format!("Public keys in {}", dir.display()));
                }
                job::error(ui, &self.error);
                ui.label(&self.status);
                if self.job.is_some() {
                    ui.spinner();
                }
                if self.keys.as_ref().is_some_and(Vec::is_empty) {
                    ui.label("No keys yet. Create one below.");
                }
                for key in self.keys.iter().flatten() {
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.strong(&key.name);
                        if ui
                            .button("Copy public key")
                            .on_hover_text("Paste it into authorized_keys on the server")
                            .clicked()
                        {
                            match read_public(&key.path) {
                                Ok(text) => {
                                    ui.ctx().copy_text(text);
                                    self.status = format!("Copied {}", key.name);
                                }
                                Err(e) => self.error = e.to_string(),
                            }
                        }
                    });
                    ui.add(
                        egui::Label::new(egui::RichText::new(&key.fingerprint).monospace()).wrap(),
                    );
                }
                ui.separator();
                if ui.button("Refresh list").clicked() && self.job.is_none() {
                    self.error.clear();
                    self.refresh(ui.ctx());
                }
                ui.collapsing("Create a new key", |ui| self.form_ui(ui));
            });
    }

    fn form_ui(&mut self, ui: &mut egui::Ui) {
        let form = &mut self.form;
        ui.horizontal(|ui| {
            let before = form.kind;
            ui.radio_value(&mut form.kind, KeyType::Ed25519, "Ed25519 (recommended)");
            ui.radio_value(&mut form.kind, KeyType::Rsa4096, "RSA 4096 (older servers)");
            if before != form.kind && ["id_ed25519", "id_rsa"].contains(&form.name.as_str()) {
                form.name = match form.kind {
                    KeyType::Ed25519 => "id_ed25519",
                    KeyType::Rsa4096 => "id_rsa",
                }
                .into();
            }
        });
        job::field(ui, "File name", &mut form.name, "id_ed25519");
        job::field(
            ui,
            "Comment",
            &mut form.comment,
            "who or what this key is for",
        );
        for (label, value) in [
            ("Passphrase", &mut form.passphrase),
            ("Repeat passphrase", &mut form.again),
        ] {
            ui.horizontal(|ui| {
                let label = job::label_cell(ui, label);
                ui.add(egui::TextEdit::singleline(&mut **value).password(true))
                    .labelled_by(label.id);
            });
        }
        if form.passphrase.is_empty() {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                "Without a passphrase, anyone who copies the file can use the key. \
                 Consider storing it in the vault.",
            );
            ui.checkbox(&mut form.unprotected, "Create without a passphrase");
        }
        if ui
            .add_enabled(self.job.is_none(), egui::Button::new("Create key"))
            .clicked()
        {
            self.create(ui.ctx());
        }
    }
}
