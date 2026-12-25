//! Files that a plugin serves to the file browser. Signalmast asks and the plugin gives exactly one
//! answer, so that every language can do it in one loop.
use crate::run::{failure, later, launch_session, line, tail, Program, Secrets, Signal, DRAIN};
use crate::terminal::plain;
use crate::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Serialize;
use signalmast_core::remote::{
    Ask, Connector, Entry, Features, Inside, Presence, Progress, Remote,
};
use std::{
    io::{self, BufRead, BufReader, Write},
    sync::{
        atomic::Ordering,
        mpsc::{channel, sync_channel, Receiver, RecvTimeoutError, Sender},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

/// A large folder fits in one answer.
const MAX_LINE: u64 = 64 * 1024 * 1024;
const MAX_ENTRIES: usize = 500_000;
const CHUNK: usize = 192 * 1024;
/// Servers can be slow, but a program that says nothing for this long is stuck.
const PATIENCE: Duration = Duration::from_secs(120);
/// The same after the user canceled.
const GRACE: Duration = Duration::from_secs(3);

#[derive(Serialize)]
#[serde(tag = "do", rename_all = "lowercase")]
enum Do<'a> {
    /// The answer to a question.
    Answer {
        text: &'a str,
    },
    List {
        path: &'a str,
    },
    Stat {
        path: &'a str,
    },
    /// Open a file. Then `more` gives its next part.
    Get {
        path: &'a str,
    },
    More,
    /// Begin a file. Then `data` adds a part and `end` completes it.
    Put {
        path: &'a str,
        size: u64,
        overwrite: bool,
    },
    Data {
        data: String,
    },
    End,
    /// Give up a `get` or `put`.
    Stop,
    Mkdir {
        path: &'a str,
    },
    Rename {
        from: &'a str,
        to: &'a str,
    },
    Remove {
        path: &'a str,
        folder: bool,
    },
    Chmod {
        path: &'a str,
        mode: u32,
    },
}
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Answer {
    Ask {
        text: String,
        #[serde(default)]
        secret: bool,
    },
    Ready {
        #[serde(default)]
        can: Vec<String>,
    },
    Done {
        /// For `get`: the length of the file, when the server tells it.
        size: Option<u64>,
    },
    List {
        path: String,
        entries: Vec<Item>,
    },
    Entry {
        entry: Item,
    },
    Missing,
    Data {
        data: String,
    },
    Error {
        text: String,
    },
}
#[derive(Deserialize)]
struct Item {
    name: String,
    #[serde(default)]
    folder: bool,
    #[serde(default)]
    link: bool,
    size: Option<u64>,
    modified: Option<i64>,
    mode: Option<u32>,
}
impl From<Item> for Entry {
    fn from(i: Item) -> Self {
        Self {
            name: i.name,
            folder: i.folder,
            link: i.link,
            size: i.size,
            modified: i.modified,
            mode: i.mode.map(|m| m & 0o7777),
            id: None,
        }
    }
}

struct Server {
    send: Sender<Zeroizing<Vec<u8>>>,
    lines: Receiver<Result<Zeroizing<Vec<u8>>>>,
    errors: Receiver<String>,
    program: Program,
    stop: Arc<Signal>,
    features: Features,
    secret: bool,
    secrets: Secrets,
    /// Why nothing works any more.
    lost: Option<String>,
}

/// Starts the program of the plugin on the worker thread of the file browser.
pub fn connector(plugin: Plugin, approved: String, request: Request, stop: &Stop) -> Connector {
    let stop = stop.signal();
    Box::new(move |ask| {
        Ok(Box::new(Server::new(
            &plugin, &approved, request, stop, ask,
        )?))
    })
}
/// The browser sees this as the end of the connection.
fn gone(why: &str) -> anyhow::Error {
    io::Error::new(io::ErrorKind::NotConnected, why.to_owned()).into()
}
impl Server {
    fn new(
        plugin: &Plugin,
        approved: &str,
        request: Request,
        stop: Arc<Signal>,
        ask: &dyn Ask,
    ) -> Result<Self> {
        let mut program = launch_session(plugin, approved, &stop)?;
        let mut stdin = program.stdin.take().context("No input")?;
        let stdout = program.stdout.take().context("No output")?;
        let stderr = program.stderr.take().context("No error output")?;
        // Writing and reading wait on threads, so that a stuck program cannot hold the tab.
        let (send, out) = channel::<Zeroizing<Vec<u8>>>();
        thread::spawn(move || {
            for line in out {
                if stdin.write_all(&line).is_err() {
                    break;
                }
            }
        });
        let (tx, lines) = sync_channel(1);
        thread::spawn(move || {
            let mut from = BufReader::new(stdout);
            while let Some(line) = next(&mut from).transpose() {
                let bad = line.is_err();
                if tx.send(line).is_err() || bad {
                    break;
                }
            }
        });
        let mut server = Self {
            send,
            lines,
            errors: later(move || tail(stderr)),
            program,
            stop,
            features: Features::default(),
            secret: request.login.is_some(),
            secrets: Secrets::of(request.login.as_ref()),
            lost: None,
        };
        let mut answer = server.exchange(line(&request)?, None)?;
        drop(request);
        loop {
            answer = match answer {
                Answer::Ask { text, secret } => {
                    let text = ask.ask(&plain(&text), secret)?;
                    server.secret |= secret;
                    if secret {
                        server.secrets.0.push(text.clone())
                    }
                    server.call(&Do::Answer { text: &text })?
                }
                Answer::Ready { can } => {
                    let can = |what: &str| can.iter().any(|c| c == what);
                    server.features = Features {
                        mkdir: can("mkdir"),
                        rename: can("rename"),
                        remove: can("remove"),
                        chmod: can("chmod"),
                    };
                    return Ok(server);
                }
                _ => bail!(server.confused()),
            }
        }
    }
    /// An answer that does not fit. What follows cannot be trusted either.
    fn confused(&mut self) -> anyhow::Error {
        self.lose("The plugin sent something that Signalmast does not understand".into())
    }
    fn lose(&mut self, why: String) -> anyhow::Error {
        let _ = self.program.child.kill();
        self.program.group.end();
        let why = self.lost.get_or_insert(why);
        gone(why)
    }
    fn call(&mut self, what: &Do) -> Result<Answer> {
        self.exchange(line(what)?, None)
    }
    /// The same during a transfer, which the user can cancel while the plugin is silent.
    fn part(&mut self, what: &Do, progress: &Progress) -> Result<Answer> {
        self.exchange(line(what)?, Some(progress))
    }
    /// Send one line and wait for its answer. An error answer is an error of this call only.
    fn exchange(
        &mut self,
        line: Zeroizing<Vec<u8>>,
        progress: Option<&Progress>,
    ) -> Result<Answer> {
        if let Some(why) = &self.lost {
            return Err(gone(why));
        }
        if self.lines.try_recv().is_ok() {
            return Err(self.lose("The plugin sent an answer without a question".into()));
        }
        let _ = self.send.send(line);
        let begun = Instant::now();
        let mut canceled = None;
        let answer = loop {
            match self.lines.recv_timeout(Duration::from_millis(50)) {
                Ok(Ok(line)) => break line,
                Ok(Err(e)) => return Err(self.lose(format!("{e:#}"))),
                Err(RecvTimeoutError::Disconnected) => {
                    let why = self.ended();
                    return Err(self.lose(why));
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            if self.stop.stopped() {
                return Err(self.lose("Stopped".into()));
            }
            if progress.is_some_and(|p| p.cancel.load(Ordering::Relaxed)) {
                let since = *canceled.get_or_insert_with(Instant::now);
                if since.elapsed() > GRACE {
                    return Err(self.lose("The plugin did not answer after Cancel".into()));
                }
            }
            if begun.elapsed() > PATIENCE {
                return Err(self.lose("The plugin does not answer".into()));
            }
        };
        match serde_json::from_slice(&answer) {
            Ok(Answer::Error { text }) => bail!(plain(&self.secrets.hide(&text))),
            Ok(answer) => Ok(answer),
            Err(_) => Err(self.confused()),
        }
    }
    /// The output ended. The exit code and the error output tell why.
    fn ended(&mut self) -> String {
        let end = Instant::now() + Duration::from_secs(2);
        let status = loop {
            match self.program.child.try_wait() {
                Ok(None) if Instant::now() < end => thread::sleep(Duration::from_millis(20)),
                status => break status.ok().flatten(),
            }
        };
        self.program.group.end();
        let errors = self.errors.recv_timeout(DRAIN).unwrap_or_default();
        let why = status.and_then(|s| failure(s, &errors, self.secret));
        why.unwrap_or_else(|| "The plugin ended the connection".into())
    }
    fn done(&mut self, what: &Do) -> Result<()> {
        match self.call(what)? {
            Answer::Done { .. } => Ok(()),
            _ => Err(self.confused()),
        }
    }
    fn done_part(&mut self, what: &Do, progress: &Progress) -> Result<Option<u64>> {
        match self.part(what, progress)? {
            Answer::Done { size } => Ok(size),
            _ => Err(self.confused()),
        }
    }
    fn find(&mut self, path: &str) -> Result<Option<Entry>> {
        match self.call(&Do::Stat { path })? {
            Answer::Entry { entry } => Ok(Some(entry.into())),
            Answer::Missing => Ok(None),
            _ => Err(self.confused()),
        }
    }
    /// Signalmast stopped a transfer. The plugin has to forget it before the next question.
    fn give_up(&mut self, why: anyhow::Error) -> anyhow::Error {
        if self.lost.is_none() && self.done(&Do::Stop).is_err() {
            // Nobody knows which file it still has open.
            self.lose("The plugin could not cancel a transfer".into());
        }
        why
    }
}
/// The next line that is not empty. None at the end.
fn next(from: &mut impl BufRead) -> Result<Option<Zeroizing<Vec<u8>>>> {
    loop {
        let mut line = Zeroizing::new(vec![]);
        let n = from.by_ref().take(MAX_LINE).read_until(b'\n', &mut line)?;
        if n == 0 {
            return Ok(None);
        }
        ensure!(
            line.ends_with(b"\n") || (n as u64) < MAX_LINE,
            "The plugin sent a line that is too long"
        );
        if !line.iter().all(u8::is_ascii_whitespace) {
            return Ok(Some(line));
        }
    }
}
/// A name that stays inside its folder.
fn named_well(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\0'])
}

impl Remote for Server {
    fn features(&self) -> Features {
        self.features
    }
    fn list(&mut self, path: &str) -> Result<(String, Vec<Entry>)> {
        let Answer::List { path, entries } = self.call(&Do::List { path })? else {
            return Err(self.confused());
        };
        ensure!(
            path.starts_with('/') && !path.contains('\0'),
            "The plugin sent a folder without a full path"
        );
        ensure!(
            entries.len() <= MAX_ENTRIES,
            "The folder has too many files"
        );
        let bad = entries.iter().find(|e| !named_well(&e.name));
        ensure!(
            bad.is_none(),
            "The plugin sent a file name that is not valid"
        );
        Ok((path, entries.into_iter().map(Entry::from).collect()))
    }
    fn stat(&mut self, path: &str) -> Result<Entry> {
        self.find(path)?.context("No such file")
    }
    fn presence(&mut self, path: &str) -> Result<Presence> {
        Ok(self.find(path)?.map_or(Presence::Missing, Presence::Found))
    }
    fn is_link(&mut self, path: &str) -> Result<bool> {
        Ok(self.stat(path)?.link)
    }
    fn enter(&mut self, path: &str) -> Result<Inside> {
        let entry = self.stat(path)?;
        ensure!(
            entry.folder && !entry.link,
            "It is a link or no folder any more. Nothing was deleted"
        );
        Ok(Inside::Folder)
    }
    fn download(&mut self, path: &str, to: &mut dyn Write, progress: &Progress) -> Result<u64> {
        let whole = self.done_part(&Do::Get { path }, progress)?;
        let mut size = 0;
        loop {
            // After an error answer the plugin has already closed the file.
            let Answer::Data { data } = self.part(&Do::More, progress)? else {
                return Err(self.confused());
            };
            if data.is_empty() {
                ensure!(
                    whole.is_none_or(|w| w == size),
                    "The plugin sent only a part of the file"
                );
                return Ok(size);
            }
            let Ok(data) = STANDARD.decode(data) else {
                return Err(self.confused());
            };
            size += data.len() as u64;
            let kept = to.write_all(&data).map_err(anyhow::Error::from);
            if let Err(e) = kept.and_then(|_| progress.add(data.len())) {
                return Err(self.give_up(e));
            }
        }
    }
    fn upload(
        &mut self,
        path: &str,
        from: &mut dyn Read,
        size: u64,
        overwrite: bool,
        progress: &Progress,
    ) -> Result<u64> {
        let put = Do::Put {
            path,
            size,
            overwrite,
        };
        self.done_part(&put, progress)?;
        let (mut buffer, mut sent) = (vec![0; CHUNK], 0);
        loop {
            let n = match from.read(&mut buffer) {
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(self.give_up(e.into())),
            };
            sent += n as u64;
            if sent > size || n == 0 && sent < size {
                let why = anyhow::anyhow!("The file changed while it was being sent");
                return Err(self.give_up(why));
            }
            if n == 0 {
                self.done(&Do::End)?;
                return Ok(sent);
            }
            let data = Do::Data {
                data: STANDARD.encode(&buffer[..n]),
            };
            self.done_part(&data, progress)?;
            if let Err(e) = progress.add(n) {
                return Err(self.give_up(e));
            }
        }
    }
    fn mkdir(&mut self, path: &str) -> Result<()> {
        self.done(&Do::Mkdir { path })
    }
    fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        self.done(&Do::Rename { from, to })
    }
    fn remove(&mut self, path: &str, folder: bool) -> Result<()> {
        self.done(&Do::Remove { path, folder })
    }
    fn chmod(&mut self, path: &str, mode: u32) -> Result<()> {
        self.done(&Do::Chmod { path, mode })
    }
}
