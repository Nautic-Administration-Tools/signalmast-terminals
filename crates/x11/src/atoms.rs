//! Names that the protocol gives a number, and the atoms this server uses itself.
use std::collections::HashMap;

const NAMES: &str = "PRIMARY SECONDARY ARC ATOM BITMAP CARDINAL COLORMAP CURSOR CUT_BUFFER0 \
CUT_BUFFER1 CUT_BUFFER2 CUT_BUFFER3 CUT_BUFFER4 CUT_BUFFER5 CUT_BUFFER6 CUT_BUFFER7 DRAWABLE FONT \
INTEGER PIXMAP POINT RECTANGLE RESOURCE_MANAGER RGB_COLOR_MAP RGB_BEST_MAP RGB_BLUE_MAP \
RGB_DEFAULT_MAP RGB_GRAY_MAP RGB_GREEN_MAP RGB_RED_MAP STRING VISUALID WINDOW WM_COMMAND WM_HINTS \
WM_CLIENT_MACHINE WM_ICON_NAME WM_ICON_SIZE WM_NAME WM_NORMAL_HINTS WM_SIZE_HINTS WM_ZOOM_HINTS \
MIN_SPACE NORM_SPACE MAX_SPACE END_SPACE SUPERSCRIPT_X SUPERSCRIPT_Y SUBSCRIPT_X SUBSCRIPT_Y \
UNDERLINE_POSITION UNDERLINE_THICKNESS STRIKEOUT_ASCENT STRIKEOUT_DESCENT ITALIC_ANGLE X_HEIGHT \
QUAD_WIDTH WEIGHT POINT_SIZE RESOLUTION COPYRIGHT NOTICE FONT_NAME FAMILY_NAME FULL_NAME \
CAP_HEIGHT WM_CLASS WM_TRANSIENT_FOR";

macro_rules! own {
    ($($name:ident = $text:literal),* $(,)?) => {
        // Programs look some of these up by name only.
        #[allow(dead_code, non_camel_case_types, clippy::upper_case_acronyms)]
        #[repr(u32)]
        enum Own { First = 68, $($name),* }
        const OWN: &[&str] = &[$($text),*];
        $(#[allow(dead_code)] pub const $name: u32 = Own::$name as u32;)*
    };
}
pub const PRIMARY: u32 = 1;
pub const ATOM: u32 = 4;
pub const CARDINAL: u32 = 6;
pub const FONT: u32 = 18;
pub const INTEGER: u32 = 19;
pub const RESOURCE_MANAGER: u32 = 23;
pub const STRING: u32 = 31;
pub const WINDOW: u32 = 33;
pub const WM_HINTS: u32 = 35;
pub const WM_NAME: u32 = 39;
pub const WM_NORMAL_HINTS: u32 = 40;
pub const POINT_SIZE: u32 = 59;
pub const RESOLUTION: u32 = 60;
pub const FAMILY_NAME: u32 = 64;
pub const WM_TRANSIENT_FOR: u32 = 68;
own! {
    CLIPBOARD = "CLIPBOARD",
    TARGETS = "TARGETS",
    MULTIPLE = "MULTIPLE",
    TIMESTAMP = "TIMESTAMP",
    INCR = "INCR",
    TEXT = "TEXT",
    UTF8_STRING = "UTF8_STRING",
    TEXT_PLAIN = "text/plain;charset=utf-8",
    CLIP_DATA = "_SIGNALMAST_CLIPBOARD",
    WM_STATE = "WM_STATE",
    WM_PROTOCOLS = "WM_PROTOCOLS",
    WM_DELETE_WINDOW = "WM_DELETE_WINDOW",
    WM_TAKE_FOCUS = "WM_TAKE_FOCUS",
    WM_CHANGE_STATE = "WM_CHANGE_STATE",
    WM_S0 = "WM_S0",
    MOTIF_WM_HINTS = "_MOTIF_WM_HINTS",
    NET_SUPPORTED = "_NET_SUPPORTED",
    NET_SUPPORTING_WM_CHECK = "_NET_SUPPORTING_WM_CHECK",
    NET_WM_NAME = "_NET_WM_NAME",
    NET_WM_ICON = "_NET_WM_ICON",
    NET_WM_STATE = "_NET_WM_STATE",
    NET_WM_STATE_FULLSCREEN = "_NET_WM_STATE_FULLSCREEN",
    NET_WM_STATE_MAXIMIZED_VERT = "_NET_WM_STATE_MAXIMIZED_VERT",
    NET_WM_STATE_MAXIMIZED_HORZ = "_NET_WM_STATE_MAXIMIZED_HORZ",
    NET_WM_STATE_ABOVE = "_NET_WM_STATE_ABOVE",
    NET_WM_STATE_HIDDEN = "_NET_WM_STATE_HIDDEN",
    NET_WM_STATE_MODAL = "_NET_WM_STATE_MODAL",
    NET_WM_STATE_FOCUSED = "_NET_WM_STATE_FOCUSED",
    NET_WM_WINDOW_TYPE = "_NET_WM_WINDOW_TYPE",
    NET_WM_WINDOW_TYPE_NORMAL = "_NET_WM_WINDOW_TYPE_NORMAL",
    NET_WM_WINDOW_TYPE_DIALOG = "_NET_WM_WINDOW_TYPE_DIALOG",
    NET_WM_WINDOW_TYPE_UTILITY = "_NET_WM_WINDOW_TYPE_UTILITY",
    NET_WM_WINDOW_TYPE_SPLASH = "_NET_WM_WINDOW_TYPE_SPLASH",
    NET_WM_WINDOW_TYPE_MENU = "_NET_WM_WINDOW_TYPE_MENU",
    NET_WM_WINDOW_TYPE_POPUP_MENU = "_NET_WM_WINDOW_TYPE_POPUP_MENU",
    NET_WM_WINDOW_TYPE_DROPDOWN_MENU = "_NET_WM_WINDOW_TYPE_DROPDOWN_MENU",
    NET_WM_WINDOW_TYPE_TOOLTIP = "_NET_WM_WINDOW_TYPE_TOOLTIP",
    NET_WM_WINDOW_TYPE_NOTIFICATION = "_NET_WM_WINDOW_TYPE_NOTIFICATION",
    NET_WM_WINDOW_TYPE_COMBO = "_NET_WM_WINDOW_TYPE_COMBO",
    NET_ACTIVE_WINDOW = "_NET_ACTIVE_WINDOW",
    NET_CLOSE_WINDOW = "_NET_CLOSE_WINDOW",
    NET_CLIENT_LIST = "_NET_CLIENT_LIST",
    NET_FRAME_EXTENTS = "_NET_FRAME_EXTENTS",
    NET_WORKAREA = "_NET_WORKAREA",
    NET_NUMBER_OF_DESKTOPS = "_NET_NUMBER_OF_DESKTOPS",
    NET_CURRENT_DESKTOP = "_NET_CURRENT_DESKTOP",
    NET_DESKTOP_GEOMETRY = "_NET_DESKTOP_GEOMETRY",
    NET_WM_MOVERESIZE = "_NET_WM_MOVERESIZE",
    NET_WM_PING = "_NET_WM_PING",
    EDID = "EDID",
    CORE_POINTER = "Virtual core pointer",
    CORE_KEYBOARD = "Virtual core keyboard",
    XKB_RULES = "_XKB_RULES_NAMES",
    REL_X = "Rel X",
    REL_Y = "Rel Y",
    REL_VERT = "Rel Vert Scroll",
    REL_HORZ = "Rel Horiz Scroll",
    OUTPUT = "Signalmast",
}

pub struct Atoms {
    names: Vec<Vec<u8>>,
    ids: HashMap<Vec<u8>, u32>,
    bytes: usize,
}
impl Atoms {
    pub fn new() -> Self {
        let mut a = Self {
            names: vec![vec![]],
            ids: HashMap::new(),
            bytes: 0,
        };
        for n in NAMES.split_whitespace().chain(OWN.iter().copied()) {
            a.intern(n.as_bytes(), false);
        }
        a
    }
    /// The number of a name. 0 when it does not exist, `None` when there is no room.
    pub fn intern(&mut self, name: &[u8], only_existing: bool) -> Option<u32> {
        if let Some(&id) = self.ids.get(name) {
            return Some(id);
        }
        if only_existing {
            return Some(0);
        }
        if self.names.len() > 100_000 || self.bytes > 8 << 20 {
            return None;
        }
        self.bytes += name.len();
        let id = self.names.len() as u32;
        self.names.push(name.into());
        self.ids.insert(name.into(), id);
        Some(id)
    }
    pub fn name(&self, id: u32) -> Option<&[u8]> {
        if id == 0 {
            return None;
        }
        self.names.get(id as usize).map(Vec::as_slice)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn x11_atoms_have_their_protocol_numbers() {
        let a = super::Atoms::new();
        for (id, name) in [
            (super::PRIMARY, "PRIMARY"),
            (super::STRING, "STRING"),
            (super::WM_NAME, "WM_NAME"),
            (super::WM_TRANSIENT_FOR, "WM_TRANSIENT_FOR"),
            (super::CLIPBOARD, "CLIPBOARD"),
            (super::OUTPUT, "Signalmast"),
        ] {
            assert_eq!(a.name(id), Some(name.as_bytes()));
        }
    }
}
