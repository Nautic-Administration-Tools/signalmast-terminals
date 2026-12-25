//! Byte stream between a terminal tab and a built-in protocol client.
//!
//! The protocol runs on its own thread and owns a [`Worker`]. The tab owns the [`Link`].
//! Closing the tab drops the link: `input.recv()` then fails and the worker must return.
//! When the worker returns, `output` disconnects and the tab shows the session as ended.
use std::sync::mpsc;

/// Send exactly this as one piece of terminal input to send a Break (Telnet and serial).
/// Pasted text cannot produce it because pasting removes ESC.
pub const BREAK: &str = "\x1b[signalmast-break~";

pub enum Input {
    Data(Vec<u8>),
    Resize { rows: u16, cols: u16 },
}
pub struct Link {
    pub input: mpsc::Sender<Input>,
    pub output: mpsc::Receiver<Vec<u8>>,
}
pub struct Worker {
    pub input: mpsc::Receiver<Input>,
    pub output: mpsc::SyncSender<Vec<u8>>,
}
impl Link {
    /// Run `body` on a new thread. An error is printed in the terminal before the session ends.
    pub fn spawn(body: impl FnOnce(&Worker) -> anyhow::Result<()> + Send + 'static) -> Self {
        let (input, rx) = mpsc::channel();
        let (tx, output) = mpsc::sync_channel(64);
        std::thread::spawn(move || {
            let worker = Worker {
                input: rx,
                output: tx,
            };
            if let Err(e) = body(&worker) {
                worker.print(&format!("\r\n\x1b[31m{e:#}\x1b[0m\r\n"));
            }
        });
        Self { input, output }
    }
}
impl Worker {
    /// Show a message in the terminal. Returns false when the tab is gone.
    pub fn print(&self, text: &str) -> bool {
        self.output.send(text.as_bytes().to_vec()).is_ok()
    }
}
