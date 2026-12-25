//! Native file dialogs. The dialog waits on its own thread, never on the window thread.
use super::*;
use block_on::block_on;
use std::{future::Future, sync::mpsc};

pub enum Pick {
    Import,
    LogFolder,
    /// The folder of the file servers.
    ShareFolder,
    /// Terminal output to write to the chosen file.
    Output(String),
}
pub type Waiting = mpsc::Receiver<Reply>;
pub struct Reply {
    pick: Pick,
    path: Option<PathBuf>,
}
impl App {
    pub fn pick(&mut self, pick: Pick, ctx: &egui::Context) {
        if self.picking.is_some() {
            return;
        }
        let dialog = rfd::AsyncFileDialog::new();
        // Create the dialog here: macOS allows that only on the main thread.
        let open: std::pin::Pin<Box<dyn Future<Output = Option<rfd::FileHandle>> + Send>> =
            match &pick {
                Pick::Import => Box::pin(
                    dialog
                        .set_title("Choose MobaXterm.ini")
                        .add_filter(
                            "MobaXterm settings",
                            &["ini", "mobaconf", "mxtsessions", "mxtmacros"],
                        )
                        .add_filter("All files", &["*"])
                        .pick_file(),
                ),
                Pick::LogFolder => {
                    Box::pin(dialog.set_title("Folder for session logs").pick_folder())
                }
                Pick::ShareFolder => Box::pin(dialog.set_title("Folder to share").pick_folder()),
                Pick::Output(_) => Box::pin(
                    dialog
                        .set_title("Save terminal output")
                        .set_file_name("terminal.txt")
                        .save_file(),
                ),
            };
        let (tx, rx) = mpsc::channel();
        self.picking = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let path = block_on(open).map(|f| f.path().to_owned());
            let _ = tx.send(Reply { pick, path });
            wake::main(&ctx);
        });
    }
    pub fn picked(&mut self) {
        let Some(rx) = &self.picking else { return };
        let reply = match rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            r => r.ok(),
        };
        self.picking = None;
        let Some(Reply {
            pick,
            path: Some(path),
        }) = reply
        else {
            return;
        };
        match pick {
            Pick::Import => {
                if self.import_path.is_some() {
                    self.import_path = Some(path.to_string_lossy().into_owned())
                }
            }
            Pick::LogFolder => self.draft.terminal.log_folder = path.to_string_lossy().into_owned(),
            Pick::ShareFolder => self.servers.folder = path.to_string_lossy().into_owned(),
            Pick::Output(text) => match std::fs::write(&path, text) {
                Ok(()) => self.notice = format!("Saved {}", path.display()),
                Err(e) => self.error = format!("Could not save {}: {e}", path.display()),
            },
        }
    }
}
