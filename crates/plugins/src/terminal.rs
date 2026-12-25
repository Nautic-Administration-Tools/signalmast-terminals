//! A terminal session whose bytes a plugin carries. Both sides send lines of JSON.
use crate::run::{
    changed, failure, later, launch_session, line, tail, Program, Secrets, Signal, DRAIN,
};
use crate::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Serialize;
use signalmast_core::link::{Input, Link, Worker};
use std::{
    io::{BufRead, BufReader, Write},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc::{channel, RecvTimeoutError, SyncSender},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

const MAX_LINE: u64 = 4 * 1024 * 1024;
/// Input that the plugin has not taken yet.
const MAX_WAITING: usize = 32 * 1024 * 1024;
/// Reading a few small files takes no time. The window waits for this.
const PATIENCE: Duration = Duration::from_secs(3);

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum ToPlugin {
    Input { data: String },
    Resize { rows: u16, cols: u16 },
}
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum FromPlugin {
    Output { data: String },
    Error { text: String },
}

/// The program and arguments for a type with `run`. The files must be the approved ones, because
/// they decide what starts.
pub fn command(
    plugin: &Plugin,
    approved: &str,
    key: &str,
    session: &Session,
) -> Result<(String, Vec<String>)> {
    let begun = Instant::now();
    let copy = files::Snapshot::new(&plugin.folder, &|| begun.elapsed() > PATIENCE);
    let copy = copy.with_context(|| format!("Could not read the files of {}", plugin.name))?;
    let now = Plugin {
        folder: plugin.folder.clone(),
        ..read(copy.path())?
    };
    if copy.digest != approved || now != *plugin {
        return changed(plugin);
    }
    let found = now.types.iter().find(|t| t.key == key);
    found
        .context("The plugin has no such type")?
        .command(session)
}
/// Start the program of the plugin for one terminal tab.
pub fn connect(plugin: Plugin, approved: String, request: Request, stop: &Stop) -> Link {
    let stop = stop.signal();
    Link::spawn(move |w| carry(w, &plugin, &approved, request, &stop))
}
fn carry(
    w: &Worker,
    plugin: &Plugin,
    approved: &str,
    request: Request,
    stop: &Arc<Signal>,
) -> Result<()> {
    let mut program = launch_session(plugin, approved, stop)?;
    let secret = request.login.is_some();
    let secrets = Secrets::of(request.login.as_ref());
    let first = line(&request)?;
    drop(request);
    let mut stdin = program.stdin.take().context("No input")?;
    let stdout = program.stdout.take().context("No output")?;
    let stderr = program.stderr.take().context("No error output")?;
    // A program that does not read must not hold up the end of the tab.
    let (send, lines) = channel::<Vec<u8>>();
    let waiting = Arc::new(AtomicUsize::new(0));
    let taken = waiting.clone();
    thread::spawn(move || {
        let mut ok = stdin.write_all(&first).is_ok();
        drop(first);
        for line in lines {
            ok = ok && stdin.write_all(&line).is_ok();
            taken.fetch_sub(line.len(), Ordering::Relaxed);
        }
    });
    let (output, halt) = (w.output.clone(), stop.clone());
    let reader = later(move || {
        let result = show(stdout, &output, &secrets);
        if result.is_err() {
            halt.stop()
        }
        result
    });
    let errors = later(move || tail(stderr));
    let status = loop {
        match w.input.recv_timeout(Duration::from_millis(30)) {
            Ok(input) => {
                let message = match input {
                    Input::Data(bytes) => ToPlugin::Input {
                        data: STANDARD.encode(bytes),
                    },
                    Input::Resize { rows, cols } => ToPlugin::Resize { rows, cols },
                };
                let line = line(&message)?.to_vec();
                let before = waiting.fetch_add(line.len(), Ordering::Relaxed);
                ensure!(
                    before + line.len() <= MAX_WAITING,
                    "The plugin does not take what you type"
                );
                let _ = send.send(line);
            }
            Err(RecvTimeoutError::Timeout) => {}
            // The tab is closed.
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
        if let Some(status) = program.child.try_wait()? {
            break Some(status);
        }
        if stop.stopped() {
            break None;
        }
    };
    finish(program, reader, errors, status, secret)
}
fn finish(
    mut program: Program,
    reader: std::sync::mpsc::Receiver<Result<bool>>,
    errors: std::sync::mpsc::Receiver<String>,
    status: Option<std::process::ExitStatus>,
    secret: bool,
) -> Result<()> {
    let _ = program.child.kill();
    // Programs that it left behind would keep the pipes open.
    program.group.end();
    // The last output can still be on its way, or the terminal can be busy.
    let failed = reader.recv_timeout(DRAIN).unwrap_or(Ok(false))?;
    let errors = errors.recv_timeout(DRAIN).unwrap_or_default();
    match status.and_then(|s| failure(s, &errors, secret)) {
        // An error message already told the user.
        Some(why) if !failed => bail!(why),
        _ => Ok(()),
    }
}
/// Pass the output on. True when the plugin reported an error.
fn show(from: impl Read, to: &SyncSender<Vec<u8>>, secrets: &Secrets) -> Result<bool> {
    let (mut from, mut line, mut failed) = (BufReader::new(from), vec![], false);
    loop {
        line.clear();
        let n = from.by_ref().take(MAX_LINE).read_until(b'\n', &mut line)?;
        if n == 0 {
            return Ok(failed);
        }
        ensure!(
            line.ends_with(b"\n") || (n as u64) < MAX_LINE,
            "The plugin sent a line that is too long"
        );
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let message = serde_json::from_slice(&line)
            .context("The plugin sent something that Signalmast does not understand")?;
        let bytes = match message {
            FromPlugin::Output { data } => STANDARD
                .decode(data)
                .context("The plugin sent output that is not base64")?,
            FromPlugin::Error { text } => {
                failed = true;
                format!("\r\n\x1b[31m{}\x1b[0m\r\n", plain(&secrets.hide(&text))).into_bytes()
            }
        };
        if to.send(bytes).is_err() {
            // The tab is closed.
            return Ok(failed);
        }
    }
}
/// The text of an error, which has no reason to move the cursor.
pub(crate) fn plain(text: &str) -> String {
    let known = |c: &char| !c.is_control();
    text.chars().filter(known).take(2000).collect()
}
