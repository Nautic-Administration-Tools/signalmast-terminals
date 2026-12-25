//! The program or protocol client behind a terminal, and the threads that carry its data.
use super::*;
use anyhow::Context;
use portable_pty::CommandBuilder;
use std::{
    io::{Read, Write},
    sync::{
        atomic::{AtomicBool, AtomicUsize},
        mpsc, Weak,
    },
    thread,
    time::{Duration, Instant},
};

const BROKEN: &str = "The session stopped accepting input. Earlier input may have arrived only in part, and nothing more is sent. Open the session again.";

/// What the writer thread of a PTY tells the window.
#[derive(Default)]
pub(super) struct Writing {
    /// Bytes that the session has not taken yet.
    waiting: AtomicUsize,
    /// A write failed, so later input would leave a gap.
    broken: AtomicBool,
}

pub(super) enum Sink {
    Pty(mpsc::Sender<Vec<u8>>, Arc<Writing>),
    Link(mpsc::Sender<Input>),
}
#[derive(Debug, PartialEq)]
pub(super) enum Refused {
    Busy,
    Broken,
    Closed,
}
impl Sink {
    pub fn send(&self, bytes: Vec<u8>) -> Result<(), Refused> {
        match self {
            Self::Pty(tx, writing) => {
                if writing.broken.load(Ordering::Acquire) {
                    return Err(Refused::Broken);
                }
                let size = bytes.len();
                if writing.waiting.load(Ordering::Acquire) + size > MAX_INPUT {
                    return Err(Refused::Busy);
                }
                writing.waiting.fetch_add(size, Ordering::AcqRel);
                tx.send(bytes).map_err(|_| Refused::Closed)
            }
            Self::Link(tx) if bytes.len() > MAX_INPUT => {
                let _ = tx;
                Err(Refused::Busy)
            }
            Self::Link(tx) => tx.send(Input::Data(bytes)).map_err(|_| Refused::Closed),
        }
    }
}

impl Terminal {
    #[cfg(any(test, feature = "testing", not(windows)))]
    pub fn spawn(program: &str, args: &[String]) -> Result<Self> {
        Self::start(program, args, vec![], None)
    }
    /// `folder` is where the program starts. Without it that is the folder of the user.
    pub fn start(
        program: &str,
        args: &[String],
        env: Vec<(String, String)>,
        folder: Option<&std::path::Path>,
    ) -> Result<Self> {
        let mut cmd = CommandBuilder::new(program);
        cmd.args(args);
        if let Some(folder) = folder {
            cmd.cwd(folder)
        }
        for (k, v) in env {
            cmd.env(k, v)
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        let started = start(cmd).with_context(|| format!("Starting {program}"))?;
        let mut reader = started.master.try_clone_reader()?;
        let writer = started.master.take_writer()?;
        let wait = started.wait;
        let shared = Arc::new(Shared::new(ROWS, COLS, Prefs::default().scrollback));
        let sink = Arc::new(input(writer, shared.clone()));
        let (screen, replies) = (shared.clone(), Arc::downgrade(&sink));
        thread::spawn(move || {
            let mut buf = [0; 16384];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    // Closing a Windows console waits until its output has been read.
                    Ok(_) if replies.strong_count() == 0 => {}
                    Ok(n) => receive(&screen, &replies, &buf[..n]),
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        });
        let state = shared.clone();
        thread::spawn(move || {
            wait();
            state.close();
        });
        let mut terminal = Self::build(shared, sink);
        terminal.master = Some(started.master);
        terminal.killer = Some(started.killer);
        terminal.reflows = started.reflows;
        // These programs place text themselves and never ask the host for its cursor.
        let stem = std::path::Path::new(program).file_stem();
        let remote =
            ["ssh", "wsl", "mosh-client"].map(|n| stem.is_some_and(|s| s.eq_ignore_ascii_case(n)));
        terminal.counted = started.reflows && !remote.contains(&true);
        Ok(terminal)
    }

    /// Run a built-in protocol client instead of a child process.
    pub fn from_link(link: Link) -> Self {
        let Link { input, output } = link;
        let shared = Arc::new(Shared::new(ROWS, COLS, Prefs::default().scrollback));
        let sink = Arc::new(Sink::Link(input));
        let (screen, replies) = (shared.clone(), Arc::downgrade(&sink));
        thread::spawn(move || {
            for bytes in output {
                if replies.strong_count() == 0 {
                    return;
                }
                receive(&screen, &replies, &bytes);
            }
            screen.close();
        });
        let mut terminal = Self::build(shared, sink);
        // Shells on the other side redraw only their prompt.
        terminal.reflows = true;
        terminal
    }
    /// The client repaints the whole screen after a resize, so its lines stay as they are.
    pub fn repainted(mut self) -> Self {
        self.reflows = false;
        self
    }

    /// All of `bytes` is delivered, or none of it with a warning.
    pub(super) fn push(&mut self, bytes: Vec<u8>) -> bool {
        let problem = if self.exited() {
            Refused::Closed
        } else {
            match self.sink.send(bytes) {
                Ok(()) => return true,
                Err(problem) => problem,
            }
        };
        self.shared.warn(match problem {
            Refused::Busy => "The session is not reading input. Nothing was sent. Try again later.",
            Refused::Broken => BROKEN,
            Refused::Closed => "The session has ended. Nothing was sent.",
        });
        false
    }

    pub(super) fn resize(&mut self, rows: u16, cols: u16, pixels: egui::Vec2) {
        // The console host redraws at once. That output must find the new size.
        let mut core = self.shared.view();
        let sent = match (&self.master, &*self.sink) {
            // The screen keeps its new shape after the session has ended.
            _ if !self.shared.open.load(Ordering::Acquire) => true,
            (Some(pty), _) => pty
                .resize(PtySize {
                    rows,
                    cols,
                    pixel_width: pixels.x as u16,
                    pixel_height: pixels.y as u16,
                })
                .is_ok(),
            (_, Sink::Link(input)) => input.send(Input::Resize { rows, cols }).is_ok(),
            _ => false,
        };
        if sent {
            if self.reflows {
                core.reflow(rows, cols);
            } else {
                core.resize(rows, cols, cfg!(windows) && self.master.is_some());
            }
            drop(core);
            if let Some(log) = lock(&self.shared.log).as_ref() {
                log.resize(rows, cols);
            }
            if cols != self.size.1 {
                self.selection = None;
            }
            self.size = (rows, cols);
            self.find.reset();
            self.shared.changed();
        }
    }
}

/// A program in a new terminal device.
struct Started {
    master: Box<dyn MasterPty + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    wait: Box<dyn FnOnce() + Send>,
    reflows: bool,
}
const START: PtySize = PtySize {
    rows: ROWS,
    cols: COLS,
    pixel_width: 0,
    pixel_height: 0,
};
#[cfg(windows)]
fn start(command: CommandBuilder) -> Result<Started> {
    let (console, program) = console::Console::start(console::Host::bundled(), &command, START)?;
    Ok(Started {
        reflows: console.shows_pictures(),
        master: Box::new(console),
        killer: program.clone_killer(),
        wait: Box::new(move || program.wait()),
    })
}
#[cfg(not(windows))]
fn start(command: CommandBuilder) -> Result<Started> {
    let pty = portable_pty::native_pty_system().openpty(START)?;
    let mut child = pty.slave.spawn_command(command)?;
    Ok(Started {
        master: pty.master,
        killer: child.clone_killer(),
        wait: Box::new(move || {
            let _ = child.wait();
        }),
        reflows: false,
    })
}
/// Write input on a thread of its own, because a slow session must not hold up the window.
pub(super) fn input(mut writer: Box<dyn Write + Send>, shared: Arc<Shared>) -> Sink {
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let writing = Arc::new(Writing::default());
    let sink = Sink::Pty(tx, writing.clone());
    thread::spawn(move || {
        for bytes in rx {
            let done = writer.write_all(&bytes).and_then(|_| writer.flush());
            writing.waiting.fetch_sub(bytes.len(), Ordering::AcqRel);
            if done.is_err() {
                writing.broken.store(true, Ordering::Release);
                // A program that ends also breaks its input, and the tab reports that by itself.
                let end = Instant::now() + Duration::from_millis(200);
                while shared.open.load(Ordering::Acquire) {
                    if Instant::now() > end {
                        shared.warn(BROKEN);
                        break;
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                break;
            }
        }
    });
    sink
}
fn receive(shared: &Shared, sink: &Weak<Sink>, bytes: &[u8]) {
    shared.feed(bytes, |reply| {
        if let Some(sink) = sink.upgrade() {
            let _ = sink.send(reply);
        }
    });
}
