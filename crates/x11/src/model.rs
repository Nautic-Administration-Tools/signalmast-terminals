//! The objects of a display and the messages between its threads.
use super::{
    draw::Shared,
    font::XFont,
    region::{Rect, Region},
    render::{GlyphSet, Picture},
};
use std::{
    collections::VecDeque,
    rc::Rc,
    sync::{Arc, Mutex},
};

pub const ROOT: u32 = 0x100;
pub const CMAP: u32 = 0x20;
pub const VISUAL: u32 = 0x21;
pub const VISUAL_ALPHA: u32 = 0x22;
/// Owned by the display: marks a window manager and holds the clipboard of this computer.
pub const HELPER: u32 = 0x101;
pub const WHITE: u32 = 0xffffff;

pub mod mask {
    pub const KEY_PRESS: u32 = 1;
    pub const KEY_RELEASE: u32 = 2;
    pub const BUTTON_PRESS: u32 = 4;
    pub const BUTTON_RELEASE: u32 = 8;
    pub const ENTER: u32 = 0x10;
    pub const LEAVE: u32 = 0x20;
    pub const MOTION: u32 = 0x40;
    pub const MOTION_HINT: u32 = 0x80;
    pub const BUTTON_MOTION: u32 = 0x2000;
    pub const KEYMAP: u32 = 0x4000;
    pub const EXPOSURE: u32 = 0x8000;
    pub const VISIBILITY: u32 = 0x1_0000;
    pub const STRUCTURE: u32 = 0x2_0000;
    pub const RESIZE: u32 = 0x4_0000;
    pub const SUBSTRUCTURE: u32 = 0x8_0000;
    pub const SUB_REDIRECT: u32 = 0x10_0000;
    pub const FOCUS: u32 = 0x20_0000;
    pub const PROPERTY: u32 = 0x40_0000;
    pub const COLORMAP: u32 = 0x80_0000;
    pub const OWNER_GRAB: u32 = 0x100_0000;
}

#[derive(Clone)]
pub enum Bg {
    None,
    Parent,
    Pixel(u32),
    Pixmap(Shared),
}
#[derive(Clone, PartialEq)]
pub struct Prop {
    pub ty: u32,
    pub format: u8,
    /// In the byte order of this computer.
    pub data: Vec<u8>,
}
impl Prop {
    pub fn longs(&self) -> Vec<u32> {
        if self.format != 32 {
            return vec![];
        }
        self.data
            .chunks_exact(4)
            .map(|b| u32::from_ne_bytes([b[0], b[1], b[2], b[3]]))
            .collect()
    }
}
pub struct Canvas {
    pub pix: Shared,
    pub dirty: Vec<Rect>,
    pub frame: Option<SharedFrame>,
}
pub struct Window {
    pub parent: u32,
    /// From bottom to top.
    pub kids: Vec<u32>,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub bw: i32,
    pub depth: u8,
    pub visual: u32,
    pub input_only: bool,
    pub bg: Bg,
    pub border: Bg,
    pub bit_gravity: u8,
    pub win_gravity: u8,
    pub backing: u8,
    pub planes: u32,
    pub backing_pixel: u32,
    pub save_under: bool,
    pub overrides: bool,
    pub cmap: u32,
    pub cursor: Option<Rc<Cursor>>,
    pub mapped: bool,
    pub viewable: bool,
    pub masks: Vec<(u32, u32)>,
    pub dont: u32,
    pub props: Vec<(u32, Prop)>,
    /// Bounding, clip and input shape, relative to the window.
    pub shape: [Option<Region>; 3],
    pub shape_watch: Vec<u32>,
    /// Client, device and event mask of XInput 2.
    pub xi: Vec<(u32, u16, u32)>,
    pub randr: Vec<(u32, u16)>,
    pub canvas: Option<Canvas>,
    /// Position of the window on its canvas.
    pub ax: i32,
    pub ay: i32,
    /// Visible pixels of the window without and with children and border.
    pub clip: Rc<Region>,
    pub border_clip: Rc<Region>,
    pub visibility: u8,
}
impl Window {
    pub fn inner(&self) -> Rect {
        Rect::new(self.ax, self.ay, self.w, self.h)
    }
    pub fn outer(&self) -> Rect {
        Rect::new(
            self.ax - self.bw,
            self.ay - self.bw,
            self.w + 2 * self.bw,
            self.h + 2 * self.bw,
        )
    }
    pub fn mask(&self) -> u32 {
        self.masks.iter().fold(0, |a, m| a | m.1)
    }
    pub fn mask_of(&self, client: u32) -> u32 {
        self.masks.iter().find(|m| m.0 == client).map_or(0, |m| m.1)
    }
    pub fn prop(&self, atom: u32) -> Option<&Prop> {
        self.props.iter().find(|p| p.0 == atom).map(|p| &p.1)
    }
}

#[derive(Clone)]
pub struct Gc {
    pub depth: u8,
    pub func: u8,
    pub planes: u32,
    pub fg: u32,
    pub bg: u32,
    pub width: u16,
    pub line: u8,
    pub cap: u8,
    pub join: u8,
    pub fill: u8,
    pub even_odd: bool,
    pub tile: Option<Shared>,
    pub stipple: Option<Shared>,
    pub tx: i32,
    pub ty: i32,
    pub font: Option<Rc<XFont>>,
    pub font_id: u32,
    pub inferiors: bool,
    pub exposures: bool,
    pub cx: i32,
    pub cy: i32,
    pub clip: Option<Rc<Region>>,
    pub dash_offset: u16,
    pub dashes: Vec<u8>,
    pub pie: bool,
}
impl Gc {
    pub fn bytes(&self) -> usize {
        self.clip.as_ref().map_or(0, |c| c.bytes())
    }
}
impl Default for Gc {
    fn default() -> Self {
        Self {
            depth: 24,
            func: 3,
            planes: !0,
            fg: 0,
            bg: 1,
            width: 0,
            line: 0,
            cap: 1,
            join: 0,
            fill: 0,
            even_odd: true,
            tile: None,
            stipple: None,
            tx: 0,
            ty: 0,
            font: None,
            font_id: 0,
            inferiors: false,
            exposures: true,
            cx: 0,
            cy: 0,
            clip: None,
            dash_offset: 0,
            dashes: vec![4, 4],
            pie: true,
        }
    }
}

/// How a pointer looks on this computer.
#[derive(Clone, Debug, PartialEq)]
pub enum Look {
    /// Index in the X cursor font.
    Named(u8),
    Hidden,
    /// Premultiplied colors with the size and hot spot.
    Image {
        w: i32,
        h: i32,
        hx: i32,
        hy: i32,
        argb: Arc<Vec<u32>>,
    },
}
impl Look {
    pub const ARROW: Look = Look::Named(68);
}
pub struct Cursor {
    pub look: Look,
    /// The shape without colors, for RecolorCursor: source and mask.
    pub bits: Option<(Vec<bool>, Vec<bool>)>,
    /// Name from XFIXES, as an atom.
    pub name: u32,
    pub serial: u32,
}
impl Cursor {
    pub fn bytes(&self) -> usize {
        let look = match &self.look {
            Look::Image { argb, .. } => argb.len() * 4,
            _ => 0,
        };
        look + self.bits.as_ref().map_or(0, |b| b.0.len() + b.1.len())
    }
}

pub enum Res {
    Pixmap(Shared),
    Gc(Rc<Gc>),
    Font(Rc<XFont>),
    Cursor(Rc<Cursor>),
    Colormap(u32),
    Picture(Box<Picture>),
    Glyphs(Rc<GlyphSet>),
    Region(Rc<Region>),
    Counter(i64),
    Alarm(Alarm),
    Fence(bool),
    Damage(Damage),
}
impl Res {
    /// Memory that `Server::room` counts.
    pub fn bytes(&self) -> usize {
        match self {
            Res::Gc(g) => g.bytes(),
            Res::Cursor(c) => c.bytes(),
            Res::Picture(p) => p.bytes(),
            Res::Region(r) => r.bytes(),
            _ => 0,
        }
    }
}
#[derive(Clone)]
pub struct Alarm {
    pub counter: u32,
    pub value: i64,
    pub test: u32,
    pub delta: i64,
    pub events: bool,
    pub state: u8,
    pub watch: Vec<u32>,
}
pub struct Damage {
    pub draw: u32,
    pub level: u8,
    pub area: Region,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Selection {
    pub window: u32,
    pub client: u32,
    pub time: u32,
}

/// The pixels of one window that this computer shows. The display thread copies finished
/// drawing here, so half a picture is never visible.
#[derive(Default)]
pub struct Frame {
    pub w: usize,
    pub h: usize,
    /// 0xAARRGGBB, which is the layout of Windows bitmaps. Alpha has no meaning.
    pub data: Vec<u32>,
    pub dirty: Vec<Rect>,
}
pub type SharedFrame = Arc<Mutex<Frame>>;

/// How a window looks and behaves on the desktop of this computer.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Style {
    pub frame: bool,
    /// Menus and tooltips: above the others and never active.
    pub popup: bool,
    pub tool: bool,
    pub fixed: bool,
    pub above: bool,
    pub owner: Option<u32>,
    pub min: Option<(i32, i32)>,
    pub max: Option<(i32, i32)>,
    /// Base size and step, for windows that grow by characters.
    pub step: Option<(i32, i32, i32, i32)>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Show {
    Normal,
    Minimized,
    Maximized,
    Full,
}
/// What the display asks from this computer.
pub enum Cmd {
    Open {
        id: u32,
        frame: SharedFrame,
        title: String,
        style: Style,
        area: Rect,
        /// The program chose the position itself.
        show: Show,
        /// Give the window the keyboard.
        active: bool,
    },
    Close(u32),
    Place(u32, Rect),
    Title(u32, String),
    Icon(u32, i32, i32, Vec<u32>),
    Style(u32, Style),
    Shape(u32, Option<Vec<Rect>>),
    Raise(u32),
    Lower(u32),
    Activate(u32),
    Show(u32, Show),
    Look(Look),
    /// New pixels in the frame of this window.
    Dirty(u32),
    /// Start to move or resize with the pointer. The number is a direction from EWMH.
    Drag(u32, u32),
    Warp(i32, i32),
    Bell,
    Clipboard(String),
    Resized,
    /// The list of windows or programs changed.
    Changed,
}
pub trait Host {
    fn run(&mut self, cmd: Cmd);
    /// The pointer relative to the X screen, for programs that follow it everywhere.
    fn pointer(&self) -> Option<(i32, i32)> {
        None
    }
    fn keymap(&mut self) -> Option<super::keymap::Keymap> {
        None
    }
}

/// What this computer reports to the display.
#[derive(Clone, Debug)]
pub enum Input {
    /// Pointer position inside a window, or on the screen for window 0.
    Motion(u32, i32, i32),
    /// The pointer left all windows.
    Leave,
    Button(u8, bool),
    Key(u8, bool),
    /// A key for programs without scan codes: press or release and the symbol.
    Sym(bool, u32),
    /// Caps Lock and Num Lock.
    Locks(bool, bool),
    /// The window with the keyboard, or 0.
    Focus(u32),
    Placed(u32, Rect),
    Shown(u32, Show),
    Close(u32),
    Activate(u32),
    Clipboard(Option<String>),
    Keymap,
    Resize(i32, i32),
    /// The monitors of this computer changed: size of the whole desktop and the parts.
    Screen(i32, i32, Vec<Rect>),
}

#[derive(Default)]
pub struct Status {
    pub windows: Vec<(u32, String)>,
    pub clients: usize,
    pub refused: usize,
    pub ended: bool,
}

pub struct Grab {
    pub client: u32,
    pub window: u32,
    pub owner_events: bool,
    pub mask: u32,
    pub cursor: Option<Rc<Cursor>>,
    pub time: u32,
    /// Started by a button press and ends with the last release.
    pub passive: bool,
    pub implicit: bool,
    /// Key that ends a passive key grab.
    pub key: u8,
    pub xi: Option<u32>,
}
#[derive(Clone)]
pub struct Passive {
    pub client: u32,
    pub window: u32,
    /// Button or key code. 0 is any.
    pub detail: u8,
    pub mods: u16,
    pub key: bool,
    pub owner_events: bool,
    pub mask: u32,
    pub sync_pointer: bool,
    pub sync_keys: bool,
    pub cursor: Option<Rc<Cursor>>,
    pub xi: Option<u32>,
}
pub const ANY_MOD: u16 = 0x8000;

pub struct Pointer {
    pub x: i32,
    pub y: i32,
    pub window: u32,
    /// Pressed buttons as in event states: 0x100 for the first one.
    pub buttons: u16,
    pub inside: bool,
}

#[derive(Default)]
pub struct Freeze {
    pub pointer: bool,
    pub keys: bool,
    /// Freeze again after the next event.
    pub step_pointer: bool,
    pub step_keys: bool,
    pub queue: VecDeque<Input>,
    /// The press that started a synchronous grab, for replay.
    pub press: Option<(u8, bool)>,
}
