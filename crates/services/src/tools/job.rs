//! A worker thread that reports to the UI and stops when its handle is dropped.
use anyhow::{ensure, Result};
use eframe::egui;
use std::{
    net::Ipv6Addr,
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender, TryRecvError},
        Arc,
    },
    thread,
};

pub struct Job<T> {
    rx: Receiver<T>,
    stop: Arc<AtomicBool>,
    done: bool,
}

pub struct Sink<T> {
    tx: Option<Sender<T>>,
    stop: Arc<AtomicBool>,
    ctx: egui::Context,
}
impl<T> Clone for Sink<T> {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
            stop: self.stop.clone(),
            ctx: self.ctx.clone(),
        }
    }
}
impl<T> Sink<T> {
    pub fn send(&self, value: T) -> bool {
        let sent = !self.stopped() && self.tx.as_ref().is_some_and(|tx| tx.send(value).is_ok());
        crate::wake::main(&self.ctx);
        sent
    }
    pub fn repaint(&self) {
        crate::wake::main(&self.ctx);
    }
    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}
impl<T> Drop for Sink<T> {
    fn drop(&mut self) {
        // Disconnect first, so the repaint finds the worker finished.
        self.tx = None;
        crate::wake::main(&self.ctx);
    }
}

impl<T: Send + 'static> Job<T> {
    pub fn spawn(ctx: &egui::Context, work: impl FnOnce(Sink<T>) + Send + 'static) -> Self {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let sink = Sink {
            tx: Some(tx),
            stop: stop.clone(),
            ctx: ctx.clone(),
        };
        thread::spawn(move || work(sink));
        Self {
            rx,
            stop,
            done: false,
        }
    }
}
impl<T> Job<T> {
    pub fn poll(&mut self) -> Vec<T> {
        let mut values = Vec::new();
        // Bounded so a chatty worker cannot hold up a frame.
        while values.len() < 8192 {
            match self.rx.try_recv() {
                Ok(value) => values.push(value),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.done = true;
                    break;
                }
            }
        }
        values
    }
    pub fn done(&self) -> bool {
        self.done
    }
}
impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// One host name or IP address, safe to hand to a resolver or as an argument.
pub fn host(value: &str) -> Result<String> {
    let value = value.trim();
    let bare = value
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(value);
    if bare.parse::<Ipv6Addr>().is_ok() {
        return Ok(bare.into());
    }
    ensure!(
        !value.is_empty()
            && value.len() <= 253
            && !value.starts_with('-')
            && value
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
        "Enter one host name or IP address, without a port"
    );
    Ok(value.into())
}

/// A command that does not open a console window.
pub fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    command
}

/// A label of one width, so that the fields of a form line up.
pub fn label_cell(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let left = egui::Layout::left_to_right(egui::Align::Center);
    let size = egui::vec2(120., ui.spacing().interact_size.y);
    ui.allocate_ui_with_layout(size, left, |ui| {
        ui.set_min_width(120.);
        ui.label(text)
    })
    .inner
}
/// Host entry field. Returns true when Enter was pressed in it.
pub fn field(ui: &mut egui::Ui, label: &str, value: &mut String, hint: &str) -> bool {
    ui.horizontal(|ui| {
        let label = label_cell(ui, label);
        let response = ui
            .add(
                egui::TextEdit::singleline(value)
                    .hint_text(hint)
                    .desired_width(260.),
            )
            .labelled_by(label.id);
        response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
    })
    .inner
}

pub fn error(ui: &mut egui::Ui, text: &str) {
    if !text.is_empty() {
        ui.colored_label(ui.visuals().error_fg_color, text);
    }
}
