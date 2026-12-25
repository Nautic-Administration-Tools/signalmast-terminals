//! Terminal preferences shared by all terminal tabs. Stored in appearance.json.
use serde::{Deserialize, Serialize};

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// Name of a color scheme in terminal.rs. Empty selects the default.
    pub scheme: String,
    pub scrollback: usize,
    pub copy_on_select: bool,
    /// Right-click pastes. Ctrl or Shift with right-click still opens the menu.
    pub right_click_paste: bool,
    pub confirm_multiline_paste: bool,
    /// Color errors, warnings, addresses and similar words in uncolored output.
    pub highlight: bool,
    /// Write terminal output to this folder when it is not empty.
    pub log_folder: String,
}
impl Default for Prefs {
    fn default() -> Self {
        Self {
            scheme: String::new(),
            scrollback: 10_000,
            copy_on_select: false,
            right_click_paste: false,
            confirm_multiline_paste: true,
            highlight: true,
            log_folder: String::new(),
        }
    }
}
