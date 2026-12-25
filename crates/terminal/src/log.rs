//! Plain text session logs. A worker renders the output and owns the file, so a slow disk
//! never holds up the window.
use super::core::{plain, Shared};
use anyhow::{Context, Result};
use std::{
    fs::{self, File, OpenOptions},
    io::{Seek, SeekFrom, Write},
    num::NonZeroU16,
    path::{Path, PathBuf},
    sync::{
        mpsc::{self, RecvTimeoutError, SyncSender, TrySendError},
        Weak,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Room for a burst of short output while the disk is busy, such as a virus scan of the new file.
const QUEUE: usize = 4096;
const PATIENCE: Duration = Duration::from_secs(5);

enum Message {
    Output(Vec<u8>),
    Size(NonZeroU16, NonZeroU16),
}
#[derive(Clone)]
pub struct Log(SyncSender<Message>);
impl Log {
    pub fn start(folder: &str, name: &str, size: (u16, u16), shared: Weak<Shared>) -> Self {
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        let (folder, name) = (PathBuf::from(folder), name.to_owned());
        thread::spawn(move || {
            if let Err(e) = record(&folder, &name, size, &rx) {
                if let Some(shared) = shared.upgrade() {
                    *super::core::lock(&shared.log) = None;
                    shared.warn(format!(
                        "Session log stopped: {e:#}. Check the log folder in the settings."
                    ));
                }
            }
        });
        Self(tx)
    }
    /// Hand output to the worker. Waits briefly for a slow disk, then gives up.
    pub fn write(&self, data: Vec<u8>) -> Result<(), String> {
        let start = Instant::now();
        let mut message = Message::Output(data);
        loop {
            message = match self.0.try_send(message) {
                Ok(()) => return Ok(()),
                // The worker has already reported why it stopped.
                Err(TrySendError::Disconnected(_)) => {
                    return Err("Session log stopped. Check the log folder in the settings.".into())
                }
                Err(TrySendError::Full(message)) => message,
            };
            if start.elapsed() > PATIENCE {
                return Err("Session log stopped because the disk is too slow.".into());
            }
            thread::sleep(Duration::from_millis(2));
        }
    }
    pub fn resize(&self, rows: u16, cols: u16) {
        if let (Some(rows), Some(cols)) = (NonZeroU16::new(rows), NonZeroU16::new(cols)) {
            let _ = self.0.try_send(Message::Size(rows, cols));
        }
    }
}

#[derive(Default)]
struct Rows {
    text: String,
    state: vt100::capture::BasicFormattedCaptureState,
}
impl vt100::Callbacks for Rows {
    fn on_scroll(&mut self, row: vt100::capture::RowContents<'_>, alternate: bool) {
        if !alternate {
            // Writing to a String cannot fail.
            let _ = row.write_formatted_basic(&mut self.text, &mut self.state);
        }
    }
}
struct Writer {
    file: File,
    /// Bytes that will not change. The screen follows and is rewritten.
    stable: u64,
    parser: vt100::Parser<Rows>,
}
impl Writer {
    /// Remove what follows the first `size` bytes. False when that has to wait: Windows refuses it
    /// while a virus scanner or an editor has the file mapped.
    fn cut(&mut self, size: u64) -> bool {
        self.file.set_len(size).is_ok()
    }
    fn rows(&mut self) -> Result<bool> {
        let capture = std::mem::take(&mut self.parser.callbacks_mut().text);
        let text: String = vt100::capture::basic_formatted_to_plain(&capture).collect();
        self.file.seek(SeekFrom::Start(self.stable))?;
        self.file.write_all(text.as_bytes())?;
        self.stable += text.len() as u64;
        Ok(self.cut(self.stable))
    }
    /// Returns false when old text is still at the end of the file.
    fn screen(&mut self) -> Result<bool> {
        let done = self.rows()?;
        if self.parser.screen().alternate_screen() {
            return Ok(done);
        }
        let mut capture = String::new();
        let mut state = self.parser.callbacks().state.clone();
        let _ = self.parser.screen().write_contents_formatted_basic(
            &mut capture,
            vt100::capture::BasicFormattedCaptureRange::Full(&mut state),
        );
        let text = plain(&capture) + "\n";
        self.file.write_all(text.as_bytes())?;
        self.file.flush()?;
        Ok(self.cut(self.stable + text.len() as u64))
    }
}
fn record(
    folder: &Path,
    name: &str,
    (rows, cols): (u16, u16),
    rx: &mpsc::Receiver<Message>,
) -> Result<()> {
    fs::create_dir_all(folder).with_context(|| format!("Opening {}", folder.display()))?;
    let mut writer = Writer {
        file: create(folder, name)?,
        stable: 0,
        parser: vt100::Parser::new_with_callbacks(
            NonZeroU16::new(rows).unwrap_or(NonZeroU16::MIN),
            NonZeroU16::new(cols).unwrap_or(NonZeroU16::MIN),
            // Growing the window takes rows back, so keep more than one screen.
            512,
            Rows::default(),
        ),
    };
    let mut pending = false;
    loop {
        let message = if pending {
            rx.recv_timeout(Duration::from_millis(700))
        } else {
            rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        match message {
            Ok(Message::Output(data)) => {
                writer.parser.process(&data);
                pending = true;
            }
            Ok(Message::Size(rows, cols)) => writer.parser.set_size(rows, cols),
            Err(RecvTimeoutError::Timeout) => {
                pending = !writer.screen()?;
            }
            Err(RecvTimeoutError::Disconnected) => return writer.screen().map(drop),
        }
        if writer.parser.callbacks().text.len() > 64 * 1024 {
            writer.rows()?;
        }
    }
}
/// A log whose worker does nothing.
#[cfg(test)]
pub fn stalled() -> (Log, impl Sized) {
    let (tx, rx) = mpsc::sync_channel(QUEUE);
    (Log(tx), rx)
}
/// File name part that is valid on every platform and cannot leave the folder.
pub fn safe_name(name: &str) -> String {
    let name: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(60)
        .collect();
    let name = name.trim_matches('_');
    if name.is_empty() {
        "terminal".into()
    } else {
        name.into()
    }
}
fn create(folder: &Path, name: &str) -> Result<File> {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let stem = format!("{}-{}", safe_name(name), stamp(seconds));
    for n in 1..1000 {
        let file = if n == 1 {
            format!("{stem}.log")
        } else {
            format!("{stem}-{n}.log")
        };
        let path = folder.join(file);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok(file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).with_context(|| format!("Creating {}", path.display())),
        }
    }
    anyhow::bail!("Too many log files with the same name")
}
/// UTC time as 20261222-101500Z.
pub fn stamp(seconds: u64) -> String {
    let (days, rest) = (seconds / 86400, seconds % 86400);
    // Civil date from a day count, counted from 0000-03-01.
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}-{:02}{:02}{:02}Z",
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}
