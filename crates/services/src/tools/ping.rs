//! Runs the system ping and shows its output as it arrives.
use super::job::{self, Job};
use anyhow::{ensure, Result};
use eframe::egui;
use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, Read},
    path::PathBuf,
    process::{Child, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

const LINES: usize = 500;

fn program() -> Result<PathBuf> {
    #[cfg(windows)]
    let paths =
        [
            PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
                .join(r"System32\PING.EXE"),
        ];
    #[cfg(not(windows))]
    let paths = ["/bin/ping", "/usr/bin/ping", "/sbin/ping"].map(PathBuf::from);
    paths
        .into_iter()
        .find(|p| p.is_file())
        .ok_or_else(|| anyhow::anyhow!("The system ping program was not found"))
}

pub fn args(host: &str, continuous: bool) -> Result<Vec<String>> {
    let host = job::host(host)?;
    let count = if cfg!(windows) { "-n" } else { "-c" };
    let mut args: Vec<String> = match (continuous, cfg!(windows)) {
        (false, _) => vec![count.into(), "4".into()],
        (true, true) => vec!["-t".into()],
        (true, false) => Vec::new(),
    };
    ensure!(!host.starts_with('-'), "Invalid host name");
    args.push(host);
    Ok(args)
}

/// Kills the child even when the app exits before the worker notices.
struct Process(Arc<Mutex<Child>>);
impl Drop for Process {
    fn drop(&mut self) {
        if let Ok(mut child) = self.0.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

struct Run {
    job: Job<String>,
    _process: Process,
}

fn start(ctx: &egui::Context, host: &str, continuous: bool) -> Result<Run> {
    let mut child = job::command(program()?)
        .args(args(host, continuous)?)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let streams: [Option<Box<dyn Read + Send>>; 2] = [
        child.stdout.take().map(|s| Box::new(s) as _),
        child.stderr.take().map(|s| Box::new(s) as _),
    ];
    let child = Arc::new(Mutex::new(child));
    let watched = child.clone();
    let job = Job::spawn(ctx, move |sink| {
        let readers: Vec<_> = streams
            .into_iter()
            .flatten()
            .map(|stream| {
                let sink = sink.clone();
                thread::spawn(move || {
                    let mut reader = BufReader::new(stream);
                    let mut line = Vec::new();
                    while (&mut reader)
                        .take(4096)
                        .read_until(b'\n', &mut line)
                        .is_ok_and(|n| n > 0)
                    {
                        let text = String::from_utf8_lossy(&line).trim_end().to_owned();
                        line.clear();
                        if !text.is_empty() && !sink.send(text) {
                            break;
                        }
                    }
                })
            })
            .collect();
        while !sink.stopped() && readers.iter().any(|r| !r.is_finished()) {
            thread::sleep(Duration::from_millis(50));
        }
        if let Ok(mut child) = watched.lock() {
            if sink.stopped() {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
    });
    Ok(Run {
        job,
        _process: Process(child),
    })
}

#[derive(Default)]
pub struct Ping {
    pub host: String,
    continuous: bool,
    run: Option<Run>,
    lines: VecDeque<String>,
    error: String,
}
impl Ping {
    pub fn stop(&mut self) {
        self.run = None;
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        if let Some(run) = &mut self.run {
            for line in run.job.poll() {
                if self.lines.len() == LINES {
                    self.lines.pop_front();
                }
                self.lines.push_back(line);
            }
            if run.job.done() {
                self.run = None;
            }
        }
        ui.weak("Check whether a server answers. Some networks block ping.");
        let go = job::field(ui, "Host", &mut self.host, "server or IP address");
        ui.horizontal(|ui| {
            job::label_cell(ui, "");
            ui.add_enabled(
                self.run.is_none(),
                egui::Checkbox::new(&mut self.continuous, "Until stopped"),
            );
            if self.run.is_some() {
                if ui.button("Stop").clicked() {
                    self.stop();
                }
            } else if crate::ui::primary(ui, "Ping").clicked() || go {
                self.lines.clear();
                self.error.clear();
                match start(ui.ctx(), &self.host, self.continuous) {
                    Ok(run) => self.run = Some(run),
                    Err(e) => self.error = e.to_string(),
                }
            }
            if !self.lines.is_empty() && ui.button("Copy output").clicked() {
                let text: Vec<_> = self.lines.iter().map(String::as_str).collect();
                ui.ctx().copy_text(text.join("\n"));
            }
        });
        job::error(ui, &self.error);
        egui::ScrollArea::vertical()
            .max_height(240.)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for line in &self.lines {
                    ui.monospace(line);
                }
            });
    }
}
