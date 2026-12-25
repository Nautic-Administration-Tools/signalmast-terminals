//! X windows as windows of Windows. One thread per display owns them, so a slow program or a
//! modal move of a window never blocks the main window.
use super::{keymap, keymap::Keymap, model::*, region::Rect, server::*};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ffi::c_void,
    rc::Rc,
    sync::{
        atomic::{AtomicI32, AtomicIsize, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc, Once,
    },
    time::{Duration, Instant},
};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{
            DataExchange::*,
            LibraryLoader::GetModuleHandleW,
            Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE},
            Threading::GetCurrentProcessId,
        },
        UI::{
            HiDpi::*,
            Input::KeyboardAndMouse::*,
            WindowsAndMessaging::{self as wm, *},
        },
    },
};

const RUN: u32 = WM_APP + 7;
const QUIT: u32 = WM_APP + 8;
const WM_MOUSELEAVE: u32 = 0x2a3;
const CF_UNICODETEXT: u32 = 13;
const MOST_TEXT: usize = 16 << 20;

/// Shared between the display thread and the window thread.
#[derive(Default)]
struct Common {
    /// Where the X screen starts on the desktop. Monitors can have negative positions.
    x: AtomicI32,
    y: AtomicI32,
    layout: AtomicIsize,
    door: AtomicIsize,
}
pub struct Native {
    to: Sender<Cmd>,
    common: Arc<Common>,
}
struct Win {
    id: u32,
    hwnd: HWND,
    frame: SharedFrame,
    style: RefCell<Style>,
    show: Cell<Show>,
    /// Client area on the X screen that the display knows.
    known: Cell<Rect>,
    /// The display asks for the change, so it does not need to hear about it.
    quiet: Cell<bool>,
    before: Cell<Option<WINDOWPLACEMENT>>,
    icon: Cell<HICON>,
    title: RefCell<String>,
    /// The shape of a window that still has a frame of Windows.
    shape: RefCell<Option<Vec<Rect>>>,
}
struct Desk {
    from: Receiver<Cmd>,
    to: Sender<Msg>,
    common: Arc<Common>,
    name: String,
    wins: RefCell<HashMap<u32, Rc<Win>>>,
    door: Cell<HWND>,
    look: RefCell<Look>,
    cursor: Cell<HCURSOR>,
    /// A cursor that this thread made and has to free.
    made: Cell<HCURSOR>,
    buttons: Cell<u8>,
    wheel: Cell<(i32, i32)>,
    tracking: Cell<isize>,
    packet: Cell<bool>,
    surrogate: Cell<u16>,
    focus: Cell<u32>,
    offered: Cell<u32>,
    bell: Cell<Option<Instant>>,
}
thread_local! {
    static DESK: RefCell<Option<Rc<Desk>>> = const { RefCell::new(None) };
}
fn desk() -> Option<Rc<Desk>> {
    DESK.try_with(|d| d.borrow().clone()).ok().flatten()
}

/// Size of the desktop, its origin, the monitors on it and the DPI of the first one.
pub struct Screen {
    pub origin: (i32, i32),
    pub size: (i32, i32),
    pub monitors: Vec<Rect>,
    pub dpi: i32,
}
unsafe extern "system" fn monitor(m: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> BOOL {
    let list = &mut *(list.0 as *mut Vec<(bool, Rect, i32)>);
    let mut i = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if GetMonitorInfoW(m, &mut i).as_bool() {
        let (mut x, mut y) = (96, 96);
        let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y);
        let r = i.rcMonitor;
        let r = Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top);
        list.push((i.dwFlags & 1 != 0, r, x as i32))
    }
    TRUE
}
pub fn screen() -> Screen {
    let mut list: Vec<(bool, Rect, i32)> = vec![];
    unsafe {
        let old = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let data = LPARAM(&mut list as *mut _ as isize);
        let _ = EnumDisplayMonitors(None, None, Some(monitor), data);
        SetThreadDpiAwarenessContext(old);
    }
    list.sort_by_key(|m| !m.0);
    if list.is_empty() {
        list.push((true, Rect::new(0, 0, 1280, 800), 96))
    }
    let all = list.iter().fold(list[0].1, |a, m| a.around(&m.1));
    let shift = |r: Rect| Rect::new(r.x1 - all.x1, r.y1 - all.y1, r.w(), r.h());
    Screen {
        origin: (all.x1, all.y1),
        size: (all.w(), all.h()),
        dpi: list[0].2,
        monitors: list.into_iter().map(|m| shift(m.1)).collect(),
    }
}

/// Start the thread with the windows. `name` goes in every title bar, so that a remote window
/// cannot pass for a local one.
pub fn open(to: Sender<Msg>, name: String, origin: (i32, i32)) -> Native {
    let (tx, from) = mpsc::channel();
    let common = Arc::new(Common::default());
    common.x.store(origin.0, Ordering::Relaxed);
    common.y.store(origin.1, Ordering::Relaxed);
    let (ready, wait) = mpsc::sync_channel(1);
    let shared = common.clone();
    let _ = std::thread::Builder::new()
        .name("x11 windows".into())
        .spawn(move || run(from, to, shared, name, ready));
    let _ = wait.recv_timeout(Duration::from_secs(5));
    Native { to: tx, common }
}
fn hwnd(v: isize) -> HWND {
    HWND(v as *mut c_void)
}
impl Drop for Native {
    fn drop(&mut self) {
        let door = hwnd(self.common.door.load(Ordering::Relaxed));
        let _ = unsafe { PostMessageW(door, QUIT, WPARAM(0), LPARAM(0)) };
    }
}
impl Host for Native {
    fn run(&mut self, cmd: Cmd) {
        if self.to.send(cmd).is_ok() {
            let door = hwnd(self.common.door.load(Ordering::Relaxed));
            let _ = unsafe { PostMessageW(door, RUN, WPARAM(0), LPARAM(0)) };
        }
    }
    fn pointer(&self) -> Option<(i32, i32)> {
        let mut p = POINT::default();
        unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            GetCursorPos(&mut p).ok()?
        }
        let c = &self.common;
        Some((
            p.x - c.x.load(Ordering::Relaxed),
            p.y - c.y.load(Ordering::Relaxed),
        ))
    }
    fn keymap(&mut self) -> Option<Keymap> {
        Some(layout(HKL(
            self.common.layout.load(Ordering::Relaxed) as *mut c_void
        )))
    }
}

/// The symbols of a Windows keyboard layout.
pub fn layout(hkl: HKL) -> Keymap {
    let mut k = Keymap::bare();
    let mut third = false;
    for scan in (2..=0x35).chain([0x56, 0x73, 0x7d]) {
        let Some(code) = keymap::from_scan(scan, false) else {
            continue;
        };
        if k.sym(code, 0) != 0 {
            continue;
        }
        let vk = unsafe { MapVirtualKeyExW(scan, MAPVK_VSC_TO_VK_EX, hkl) };
        if vk == 0 {
            continue;
        }
        let mut syms = [0; 4];
        for (level, sym) in syms.iter_mut().enumerate() {
            *sym = unsafe { symbol(vk, scan, level, hkl) }
        }
        third |= syms[2] != 0 || syms[3] != 0;
        if syms[1] == 0 {
            syms[1] = syms[0]
        }
        k.syms[code as usize] = syms
    }
    let decimal = unsafe { symbol(VK_DECIMAL.0 as u32, 0x53, 0, hkl) };
    if decimal == ',' as u32 {
        k.syms[91][1] = 0xffac
    }
    if third {
        k.alt_gr()
    }
    k
}
unsafe fn symbol(vk: u32, scan: u32, level: usize, hkl: HKL) -> u32 {
    let mut keys = [0u8; 256];
    if level & 1 != 0 {
        keys[VK_SHIFT.0 as usize] = 0x80
    }
    if level & 2 != 0 {
        keys[VK_CONTROL.0 as usize] = 0x80;
        keys[VK_MENU.0 as usize] = 0x80
    }
    let mut out = [0u16; 8];
    // Flag 4 leaves a dead key that the user is typing elsewhere alone.
    let n = ToUnicodeEx(vk, scan, &keys, &mut out, 4, hkl);
    let c = char::decode_utf16(out).next().and_then(Result::ok);
    match (n, c) {
        (-1, Some(c)) => keymap::dead(c),
        (1.., Some(c)) if !c.is_control() => keymap::keysym(c),
        _ => 0,
    }
}

fn run(
    from: Receiver<Cmd>,
    to: Sender<Msg>,
    common: Arc<Common>,
    name: String,
    ready: mpsc::SyncSender<()>,
) {
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let module = GetModuleHandleW(None).unwrap_or_default();
        static CLASS: Once = Once::new();
        CLASS.call_once(|| {
            let icon = LoadIconW(module, PCWSTR(1 as *const u16)).unwrap_or_default();
            let class = WNDCLASSW {
                lpfnWndProc: Some(window),
                hInstance: module.into(),
                lpszClassName: w!("SignalmastX11"),
                hIcon: icon,
                ..Default::default()
            };
            RegisterClassW(&class);
        });
        let hkl = GetKeyboardLayout(0).0 as isize;
        common.layout.store(hkl, Ordering::Relaxed);
        let desk = Rc::new(Desk {
            from,
            to,
            common: common.clone(),
            name,
            wins: Default::default(),
            door: Default::default(),
            look: RefCell::new(Look::ARROW),
            cursor: Cell::new(LoadCursorW(None, IDC_ARROW).unwrap_or_default()),
            made: Default::default(),
            buttons: Default::default(),
            wheel: Default::default(),
            tracking: Default::default(),
            packet: Default::default(),
            surrogate: Default::default(),
            focus: Default::default(),
            offered: Default::default(),
            bell: Default::default(),
        });
        DESK.with(|d| *d.borrow_mut() = Some(desk.clone()));
        // Not a message-only window, because those hear nothing about changed monitors.
        let door = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("SignalmastX11"),
            w!(""),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            module,
            None,
        );
        let Ok(door) = door else { return };
        desk.door.set(door);
        common.door.store(door.0 as isize, Ordering::Relaxed);
        let _ = AddClipboardFormatListener(door);
        let _ = ready.send(());
        // Work that arrived before the window existed.
        let _ = PostMessageW(door, RUN, WPARAM(0), LPARAM(0));
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = RemoveClipboardFormatListener(door);
        let wins: Vec<_> = desk.wins.borrow_mut().drain().collect();
        for (_, w) in wins {
            let _ = DestroyWindow(w.hwnd);
            let _ = DestroyIcon(w.icon.get());
        }
        let _ = DestroyWindow(door);
        let _ = DestroyCursor(desk.made.get());
        DESK.with(|d| *d.borrow_mut() = None);
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.chars()
        .filter(|c| *c != '\0')
        .collect::<String>()
        .encode_utf16()
        .chain([0])
        .collect()
}
/// Window styles, and whether Windows draws the frame.
fn styles(s: &Style, full: bool) -> (WINDOW_STYLE, WINDOW_EX_STYLE) {
    let mut a = WS_POPUP | WS_CLIPSIBLINGS;
    let mut b = WINDOW_EX_STYLE(0);
    if s.popup {
        return (a, WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST);
    }
    if !full {
        if s.frame {
            a = WS_OVERLAPPED | WS_CLIPSIBLINGS | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX
        } else {
            a |= WS_SYSMENU | WS_MINIMIZEBOX
        }
        if !s.fixed {
            a |= WS_THICKFRAME | WS_MAXIMIZEBOX
        }
    }
    b |= if s.tool {
        WS_EX_TOOLWINDOW
    } else if s.owner.is_none() {
        WS_EX_APPWINDOW
    } else {
        b
    };
    if s.above {
        b |= WS_EX_TOPMOST
    }
    (a, b)
}
/// Name of the standard pointer for a shape of the X cursor font.
fn pointer_name(n: u8) -> PCWSTR {
    match n {
        150 => IDC_WAIT,
        152 => IDC_IBEAM,
        58 | 60 => IDC_HAND,
        30..=36 | 90 | 128 | 130 => IDC_CROSS,
        92 => IDC_HELP,
        52 => IDC_SIZEALL,
        24 | 88 => IDC_NO,
        14 | 134 | 120 => IDC_SIZENWSE,
        12 | 136 => IDC_SIZENESW,
        16 | 138 | 116 | 42 => IDC_SIZENS,
        70 | 96 | 108 => IDC_SIZEWE,
        22 | 114 => IDC_UPARROW,
        _ => IDC_ARROW,
    }
}
/// Make a pointer or icon from premultiplied colors.
unsafe fn picture(w: i32, h: i32, argb: &[u32], spot: Option<(i32, i32)>) -> Option<HICON> {
    if w <= 0 || h <= 0 || argb.len() != (w * h) as usize {
        return None;
    }
    let straight = |p: &u32| {
        let a = p >> 24;
        if a == 0 {
            return 0;
        }
        let part = |s: u32| ((p >> s & 0xff) * 255 / a).min(255) << s;
        a << 24 | part(16) | part(8) | part(0)
    };
    let bits: Vec<u32> = match spot {
        Some(_) => argb.iter().map(straight).collect(),
        None => argb.to_vec(),
    };
    let row = (w as usize).div_ceil(16) * 2;
    let mut mask = vec![0u8; row * h as usize];
    for (i, p) in bits.iter().enumerate() {
        if p >> 24 == 0 {
            mask[i / w as usize * row + i % w as usize / 8] |= 0x80 >> (i % w as usize % 8)
        }
    }
    let color = CreateBitmap(w, h, 1, 32, Some(bits.as_ptr().cast()));
    let mask = CreateBitmap(w, h, 1, 1, Some(mask.as_ptr().cast()));
    let (x, y) = spot.unwrap_or_default();
    let info = ICONINFO {
        fIcon: spot.is_none().into(),
        xHotspot: x.clamp(0, w - 1) as u32,
        yHotspot: y.clamp(0, h - 1) as u32,
        hbmMask: mask,
        hbmColor: color,
    };
    let icon = CreateIconIndirect(&info).ok();
    let _ = DeleteObject(color);
    let _ = DeleteObject(mask);
    icon
}

impl Desk {
    fn send(&self, i: Input) {
        let _ = self.to.send(Msg::Input(i));
    }
    fn win(&self, id: u32) -> Option<Rc<Win>> {
        self.wins.borrow().get(&id).cloned()
    }
    fn find(&self, h: HWND) -> Option<Rc<Win>> {
        self.wins.borrow().values().find(|w| w.hwnd == h).cloned()
    }
    fn origin(&self) -> (i32, i32) {
        let c = &self.common;
        (c.x.load(Ordering::Relaxed), c.y.load(Ordering::Relaxed))
    }
    /// The whole window for a client area on the X screen.
    unsafe fn outer(&self, r: Rect, s: &Style, full: bool) -> RECT {
        let (ox, oy) = self.origin();
        let mut o = RECT {
            left: r.x1 + ox,
            top: r.y1 + oy,
            right: r.x2 + ox,
            bottom: r.y2 + oy,
        };
        if s.frame && !full {
            let (a, b) = styles(s, full);
            let m = MonitorFromRect(&o, MONITOR_DEFAULTTONEAREST);
            let (mut x, mut y) = (96, 96);
            let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y);
            let _ = AdjustWindowRectExForDpi(&mut o, a, false, b, x);
        }
        o
    }
    fn full_title(&self, t: &str) -> Vec<u16> {
        wide(&if self.name.is_empty() {
            t.to_owned()
        } else {
            format!("{t} ({})", self.name)
        })
    }
    /// Whether a window may take the keyboard: only from Signalmast itself, and not while the
    /// user is typing.
    unsafe fn may_activate(&self) -> bool {
        let front = GetForegroundWindow();
        let mut process = 0;
        GetWindowThreadProcessId(front, Some(&mut process));
        if process != GetCurrentProcessId() {
            return false;
        }
        if self.find(front).is_some() {
            return true;
        }
        let mut last = LASTINPUTINFO {
            cbSize: size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        let known = GetLastInputInfo(&mut last).as_bool();
        let now = windows::Win32::System::SystemInformation::GetTickCount();
        known && now.wrapping_sub(last.dwTime) > 400
    }

    unsafe fn work(&self) {
        // One at a time: a command can run a modal loop that comes here again.
        while let Ok(c) = self.from.try_recv() {
            self.command(c)
        }
    }
    unsafe fn command(&self, c: Cmd) {
        match c {
            Cmd::Open {
                id,
                frame,
                title,
                style,
                area,
                show,
                active,
                ..
            } => {
                let (a, b) = styles(&style, false);
                let r = self.outer(area, &style, false);
                let owner = style.owner.and_then(|o| self.win(o)).map(|o| o.hwnd);
                let module = GetModuleHandleW(None).unwrap_or_default();
                let made = CreateWindowExW(
                    b,
                    w!("SignalmastX11"),
                    PCWSTR(self.full_title(&title).as_ptr()),
                    a,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    owner.unwrap_or_default(),
                    None,
                    module,
                    None,
                );
                let Ok(h) = made else { return };
                let popup = style.popup;
                let win = Rc::new(Win {
                    id,
                    hwnd: h,
                    frame,
                    style: RefCell::new(style),
                    show: Cell::new(Show::Normal),
                    known: Cell::new(area),
                    quiet: Cell::new(true),
                    before: Cell::new(None),
                    icon: Default::default(),
                    title: RefCell::new(title),
                    shape: Default::default(),
                });
                self.wins.borrow_mut().insert(id, win.clone());
                if !popup {
                    // Take effect of the frame that this program leaves out.
                    let flags = SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER;
                    let _ = SetWindowPos(h, None, 0, 0, 0, 0, flags | SWP_NOACTIVATE);
                }
                let take = active && self.may_activate();
                match show {
                    Show::Minimized => {
                        let _ = ShowWindow(h, SW_SHOWMINNOACTIVE);
                    }
                    _ if take => {
                        let _ = ShowWindow(h, SW_SHOW);
                        let _ = SetForegroundWindow(h);
                    }
                    _ => {
                        let _ = ShowWindow(h, SW_SHOWNA);
                        if !popup {
                            let _ = FlashWindow(h, true);
                        }
                    }
                }
                win.quiet.set(false);
                if matches!(show, Show::Maximized | Show::Full) {
                    self.present(&win, show)
                }
                self.moved(&win)
            }
            Cmd::Close(id) => {
                let win = self.wins.borrow_mut().remove(&id);
                if let Some(w) = win {
                    // Windows would pick any window of any program as the next active one.
                    if GetForegroundWindow() == w.hwnd {
                        let next = w.style.borrow().owner.and_then(|o| self.win(o));
                        if let Some(n) = next {
                            let _ = SetForegroundWindow(n.hwnd);
                        }
                    }
                    let _ = DestroyWindow(w.hwnd);
                    let _ = DestroyIcon(w.icon.get());
                    if self.focus.get() == id {
                        self.focus.set(0)
                    }
                }
            }
            Cmd::Place(id, r) => {
                let Some(w) = self.win(id) else { return };
                let full = w.show.get() == Show::Full;
                let o = self.outer(r, &w.style.borrow(), full);
                w.quiet.set(true);
                w.known.set(r);
                let _ = SetWindowPos(
                    w.hwnd,
                    None,
                    o.left,
                    o.top,
                    o.right - o.left,
                    o.bottom - o.top,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
                w.quiet.set(false);
                // Windows can refuse a size. The program has to know.
                self.moved(&w)
            }
            Cmd::Title(id, t) => {
                if let Some(w) = self.win(id) {
                    let _ = SetWindowTextW(w.hwnd, PCWSTR(self.full_title(&t).as_ptr()));
                    *w.title.borrow_mut() = t
                }
            }
            Cmd::Icon(id, w, h, p) => {
                let Some(win) = self.win(id) else { return };
                if let Some(i) = picture(w, h, &p, None) {
                    for size in [ICON_SMALL, ICON_BIG] {
                        SendMessageW(
                            win.hwnd,
                            WM_SETICON,
                            WPARAM(size as usize),
                            LPARAM(i.0 as isize),
                        );
                    }
                    let _ = DestroyIcon(win.icon.replace(i));
                }
            }
            Cmd::Style(id, s) => {
                let Some(w) = self.win(id) else { return };
                let owner = s.owner.and_then(|o| self.win(o)).map(|o| o.hwnd);
                let old = std::mem::replace(&mut *w.style.borrow_mut(), s.clone());
                let full = w.show.get() == Show::Full;
                let looks = |s: &Style| {
                    let (a, b) = styles(s, full);
                    (a.0, b.0)
                };
                w.quiet.set(true);
                if old.owner != s.owner {
                    let owner = owner.map_or(0, |o| o.0 as isize);
                    SetWindowLongPtrW(w.hwnd, GWLP_HWNDPARENT, owner);
                }
                if looks(&old) != looks(&s) {
                    self.restyle(&w)
                }
                w.quiet.set(false);
                self.moved(&w)
            }
            Cmd::Shape(id, s) => {
                let Some(w) = self.win(id) else { return };
                // A window with a frame of Windows keeps its own shape.
                let bare = !w.style.borrow().frame;
                if bare {
                    let region = s.map(|s| region(&s));
                    SetWindowRgn(w.hwnd, region.unwrap_or_default(), true);
                } else {
                    *w.shape.borrow_mut() = s;
                    let _ = InvalidateRect(w.hwnd, None, false);
                }
            }
            Cmd::Raise(id) => self.stack(id, HWND_TOP),
            Cmd::Lower(id) => self.stack(id, HWND_BOTTOM),
            Cmd::Activate(id) => {
                let Some(w) = self.win(id) else { return };
                if IsIconic(w.hwnd).as_bool() {
                    let _ = ShowWindow(w.hwnd, SW_RESTORE);
                }
                let _ = SetForegroundWindow(w.hwnd);
            }
            Cmd::Show(id, s) => {
                if let Some(w) = self.win(id) {
                    self.present(&w, s)
                }
            }
            Cmd::Look(l) => {
                self.set_look(l);
                let mut p = POINT::default();
                let _ = GetCursorPos(&mut p);
                let over = WindowFromPoint(p);
                if self.find(over).is_some() && client_has(over, p) {
                    SetCursor(self.cursor.get());
                }
            }
            Cmd::Dirty(id) => {
                let Some(w) = self.win(id) else { return };
                let dirty = std::mem::take(&mut lock(&w.frame).dirty);
                for r in dirty {
                    let r = RECT {
                        left: r.x1,
                        top: r.y1,
                        right: r.x2,
                        bottom: r.y2,
                    };
                    let _ = InvalidateRect(w.hwnd, Some(&r), false);
                }
                // Show it now: an animation must not wait for a quiet moment.
                let _ = UpdateWindow(w.hwnd);
            }
            Cmd::Drag(id, way) => {
                let Some(w) = self.win(id) else { return };
                let hit = match way {
                    0 => HTTOPLEFT,
                    1 => HTTOP,
                    2 => HTTOPRIGHT,
                    3 => HTRIGHT,
                    4 => HTBOTTOMRIGHT,
                    5 => HTBOTTOM,
                    6 => HTBOTTOMLEFT,
                    7 => HTLEFT,
                    8 => HTCAPTION,
                    _ => return,
                };
                if GetAsyncKeyState(VK_LBUTTON.0 as i32) >= 0 || self.buttons.get() == 0 {
                    return;
                }
                self.buttons.set(0);
                let _ = ReleaseCapture();
                let mut p = POINT::default();
                let _ = GetCursorPos(&mut p);
                SendMessageW(
                    w.hwnd,
                    WM_NCLBUTTONDOWN,
                    WPARAM(hit as usize),
                    LPARAM(pack(p.x, p.y)),
                );
            }
            Cmd::Warp(x, y) => {
                // Only while the user works with this display.
                if self.find(GetForegroundWindow()).is_some() {
                    let (ox, oy) = self.origin();
                    let _ = SetCursorPos(x + ox, y + oy);
                }
            }
            Cmd::Bell => {
                let now = Instant::now();
                let quiet = self
                    .bell
                    .get()
                    .is_some_and(|b| now - b < Duration::from_millis(300));
                if !quiet {
                    self.bell.set(Some(now));
                    let _ = windows::Win32::System::Diagnostics::Debug::MessageBeep(MB_OK);
                }
            }
            Cmd::Clipboard(t) => self.set_clipboard(&t),
            Cmd::Resized | Cmd::Changed => {}
        }
    }
    unsafe fn stack(&self, id: u32, after: HWND) {
        let Some(w) = self.win(id) else { return };
        let flags = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE;
        let _ = SetWindowPos(w.hwnd, after, 0, 0, 0, 0, flags);
    }
    /// Apply the styles while the picture stays where it is.
    unsafe fn restyle(&self, w: &Win) {
        let full = w.show.get() == Show::Full;
        let s = w.style.borrow().clone();
        let (a, b) = styles(&s, full);
        let keep = GetWindowLongPtrW(w.hwnd, GWL_STYLE) as u32
            & (WS_VISIBLE | WS_MINIMIZE | WS_MAXIMIZE).0;
        SetWindowLongPtrW(w.hwnd, GWL_STYLE, (a.0 | keep) as isize);
        SetWindowLongPtrW(w.hwnd, GWL_EXSTYLE, b.0 as isize);
        let after = if b.0 & WS_EX_TOPMOST.0 != 0 {
            HWND_TOPMOST
        } else {
            HWND_NOTOPMOST
        };
        let flags = SWP_NOACTIVATE | SWP_FRAMECHANGED;
        if IsZoomed(w.hwnd).as_bool() || full {
            let flags = flags | SWP_NOMOVE | SWP_NOSIZE;
            let _ = SetWindowPos(w.hwnd, after, 0, 0, 0, 0, flags);
            return;
        }
        let o = self.outer(w.known.get(), &s, full);
        let (cx, cy) = (o.right - o.left, o.bottom - o.top);
        let _ = SetWindowPos(w.hwnd, after, o.left, o.top, cx, cy, flags);
    }
    unsafe fn present(&self, w: &Win, s: Show) {
        let old = w.show.get();
        if old == s {
            return;
        }
        if old == Show::Full {
            w.show.set(Show::Normal);
            w.quiet.set(true);
            self.restyle(w);
            if let Some(p) = w.before.take() {
                let _ = SetWindowPlacement(w.hwnd, &p);
            }
            w.quiet.set(false)
        }
        match s {
            Show::Full => {
                let mut p = WINDOWPLACEMENT {
                    length: size_of::<WINDOWPLACEMENT>() as u32,
                    ..Default::default()
                };
                let _ = GetWindowPlacement(w.hwnd, &mut p);
                w.before.set(Some(p));
                w.quiet.set(true);
                if IsZoomed(w.hwnd).as_bool() || IsIconic(w.hwnd).as_bool() {
                    let _ = ShowWindow(w.hwnd, SW_SHOWNOACTIVATE);
                }
                w.show.set(Show::Full);
                self.restyle(w);
                let r = monitor_of(w.hwnd).0;
                let (cx, cy) = (r.right - r.left, r.bottom - r.top);
                let _ = SetWindowPos(w.hwnd, None, r.left, r.top, cx, cy, SWP_NOZORDER);
                w.quiet.set(false)
            }
            Show::Maximized => {
                let _ = ShowWindow(w.hwnd, SW_MAXIMIZE);
            }
            Show::Minimized => {
                let _ = ShowWindow(w.hwnd, SW_MINIMIZE);
            }
            Show::Normal => {
                let _ = ShowWindow(w.hwnd, SW_RESTORE);
            }
        }
        self.moved(w)
    }
    /// Report a new place or state to the display.
    unsafe fn moved(&self, w: &Win) {
        if w.quiet.get() {
            return;
        }
        let show = if IsIconic(w.hwnd).as_bool() {
            Show::Minimized
        } else if w.show.get() == Show::Full {
            Show::Full
        } else if IsZoomed(w.hwnd).as_bool() {
            Show::Maximized
        } else {
            Show::Normal
        };
        if show != Show::Full && w.show.replace(show) != show || show == Show::Full {
            self.send(Input::Shown(w.id, show))
        }
        if show == Show::Minimized {
            return;
        }
        let mut r = RECT::default();
        let mut p = POINT::default();
        let _ = GetClientRect(w.hwnd, &mut r);
        let _ = ClientToScreen(w.hwnd, &mut p);
        let (ox, oy) = self.origin();
        let r = Rect::new(p.x - ox, p.y - oy, r.right, r.bottom);
        if r.w() > 0 && r.h() > 0 && r != w.known.get() {
            w.known.set(r);
            self.send(Input::Placed(w.id, r))
        }
    }
    unsafe fn set_look(&self, l: Look) {
        let (cursor, made) = match &l {
            Look::Named(n) => (LoadCursorW(None, pointer_name(*n)).ok(), None),
            Look::Hidden => (Some(HCURSOR::default()), None),
            Look::Image { w, h, hx, hy, argb } => {
                let c = picture(*w, *h, argb, Some((*hx, *hy))).map(|i| HCURSOR(i.0));
                (c, c)
            }
        };
        let Some(c) = cursor else { return };
        self.cursor.set(c);
        *self.look.borrow_mut() = l;
        let old = self.made.replace(made.unwrap_or_default());
        if !old.is_invalid() {
            // The old pointer may be visible until this one replaces it.
            if GetCursor() == old {
                SetCursor(c);
            }
            let _ = DestroyCursor(old);
        }
    }

    unsafe fn paint(&self, w: &Win) {
        let mut p = PAINTSTRUCT::default();
        let dc = BeginPaint(w.hwnd, &mut p);
        let r = Rect {
            x1: p.rcPaint.left,
            y1: p.rcPaint.top,
            x2: p.rcPaint.right,
            y2: p.rcPaint.bottom,
        };
        {
            let f = lock(&w.frame);
            let have = r.and(&Rect::new(0, 0, f.w as i32, f.h as i32));
            if !have.empty() {
                let info = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: f.w as i32,
                        biHeight: -have.h(),
                        biPlanes: 1,
                        biBitCount: 32,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                SetDIBitsToDevice(
                    dc,
                    have.x1,
                    have.y1,
                    have.w() as u32,
                    have.h() as u32,
                    have.x1,
                    0,
                    0,
                    have.h() as u32,
                    f.data[have.y1 as usize * f.w..].as_ptr().cast(),
                    &info,
                    DIB_RGB_COLORS,
                );
            }
            // While a window grows its program has not drawn the new part yet.
            for (left, top) in [(f.w as i32, 0), (0, f.h as i32)] {
                let rest = RECT {
                    left: left.max(r.x1),
                    top: top.max(r.y1),
                    right: r.x2,
                    bottom: r.y2,
                };
                if rest.left < rest.right && rest.top < rest.bottom {
                    FillRect(dc, &rest, HBRUSH(GetStockObject(WHITE_BRUSH).0));
                }
            }
        }
        if let Some(s) = &*w.shape.borrow() {
            // What the shape leaves out has no pixels of the program.
            let rest = CreateRectRgnIndirect(&p.rcPaint);
            let shape = region(s);
            CombineRgn(rest, rest, shape, RGN_DIFF);
            let _ = FillRgn(dc, rest, GetSysColorBrush(COLOR_3DFACE));
            let _ = DeleteObject(rest);
            let _ = DeleteObject(shape);
        }
        let _ = EndPaint(w.hwnd, &p);
    }

    /// Text of this computer for the programs, while one of their windows is active.
    unsafe fn offer_clipboard(&self) {
        if self.focus.get() == 0 {
            return;
        }
        let door = self.door.get();
        let number = GetClipboardSequenceNumber();
        if GetClipboardOwner().ok() == Some(door) || !open_clipboard(door) {
            return;
        }
        let mut text = None;
        if let Ok(h) = GetClipboardData(CF_UNICODETEXT) {
            let g = HGLOBAL(h.0);
            let n = GlobalSize(g) / 2;
            let p = GlobalLock(g).cast::<u16>();
            if !p.is_null() && n * 2 <= MOST_TEXT {
                let s = std::slice::from_raw_parts(p, n);
                let end = s.iter().position(|c| *c == 0).unwrap_or(n);
                text = Some(String::from_utf16_lossy(&s[..end]))
            }
            let _ = GlobalUnlock(g);
        }
        let _ = CloseClipboard();
        self.offered.set(number);
        self.send(Input::Clipboard(text))
    }
    unsafe fn set_clipboard(&self, text: &str) {
        let text = wide(&text.replace("\r\n", "\n").replace('\n', "\r\n"));
        let door = self.door.get();
        if !open_clipboard(door) {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, text.len() * 2) {
            let p = GlobalLock(g).cast::<u16>();
            if !p.is_null() {
                p.copy_from_nonoverlapping(text.as_ptr(), text.len());
                let _ = GlobalUnlock(g);
                let _ = SetClipboardData(CF_UNICODETEXT, HANDLE(g.0));
            }
        }
        let _ = CloseClipboard();
    }

    unsafe fn key(&self, w: &Win, m: u32, wp: WPARAM, lp: LPARAM) {
        let down = matches!(m, WM_KEYDOWN | WM_SYSKEYDOWN);
        let vk = VIRTUAL_KEY(wp.0 as u16);
        let scan = (lp.0 >> 16 & 0xff) as u32;
        let more = lp.0 >> 24 & 1 != 0;
        self.packet.set(vk == VK_PACKET);
        if vk == VK_PACKET {
            return;
        }
        if vk == VK_F4 && down && GetKeyState(VK_MENU.0 as i32) < 0 {
            self.send(Input::Close(w.id));
            return;
        }
        // Windows reports AltGr as the left Control key followed by the right Alt key.
        if vk == VK_CONTROL && !more {
            let mut next = MSG::default();
            let kinds = (WM_KEYFIRST, WM_KEYLAST);
            if PeekMessageW(&mut next, None, kinds.0, kinds.1, PM_NOREMOVE).as_bool()
                && next.wParam.0 as u16 == VK_MENU.0
                && next.lParam.0 >> 24 & 1 != 0
                && next.time == GetMessageTime() as u32
            {
                return;
            }
        }
        let scan = if scan == 0 {
            MapVirtualKeyW(vk.0 as u32, MAPVK_VK_TO_VSC) & 0xff
        } else {
            scan
        };
        let Some(code) = keymap::from_scan(scan, more) else {
            return;
        };
        if vk == VK_SNAPSHOT && !down {
            // Only the release of this key arrives.
            self.send(Input::Key(code, true))
        }
        self.send(Input::Key(code, down));
        if matches!(vk, VK_CAPITAL | VK_NUMLOCK) {
            self.locks()
        }
    }
    unsafe fn locks(&self) {
        let on = |k: VIRTUAL_KEY| GetKeyState(k.0 as i32) & 1 != 0;
        self.send(Input::Locks(on(VK_CAPITAL), on(VK_NUMLOCK)))
    }
    unsafe fn button(&self, w: &Win, b: u8, down: bool) {
        let bit = 1 << b.min(7);
        let old = self.buttons.get();
        let new = if down { old | bit } else { old & !bit };
        self.buttons.set(new);
        if old == 0 && new != 0 {
            SetCapture(w.hwnd);
        }
        self.send(Input::Button(b, down));
        if new == 0 && old != 0 {
            let _ = ReleaseCapture();
        }
    }
    unsafe fn motion(&self, w: &Win, x: i32, y: i32) {
        if self.tracking.get() != w.hwnd.0 as isize {
            let mut t = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: w.hwnd,
                dwHoverTime: 0,
            };
            let _ = TrackMouseEvent(&mut t);
            self.tracking.set(w.hwnd.0 as isize)
        }
        let mut p = POINT { x, y };
        if self.buttons.get() != 0 {
            // With a pressed button Windows reports to the first window, but a menu of the
            // program may be on top of it.
            let _ = ClientToScreen(w.hwnd, &mut p);
            let over = self.find(WindowFromPoint(p));
            let over = over.as_deref().unwrap_or(w);
            let _ = ScreenToClient(over.hwnd, &mut p);
            self.send(Input::Motion(over.id, p.x, p.y))
        } else {
            self.send(Input::Motion(w.id, x, y))
        }
    }
    fn wheel(&self, by: i32, flat: bool) {
        let (mut v, mut h) = self.wheel.get();
        let (sum, back, forth) = if flat { (&mut h, 6, 7) } else { (&mut v, 5, 4) };
        *sum += by;
        while sum.abs() >= 120 {
            let b = if *sum > 0 { forth } else { back };
            *sum -= 120 * sum.signum();
            self.send(Input::Button(b, true));
            self.send(Input::Button(b, false))
        }
        self.wheel.set((v, h))
    }
}
unsafe fn open_clipboard(door: HWND) -> bool {
    for _ in 0..10 {
        if OpenClipboard(door).is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5))
    }
    false
}
unsafe fn client_has(h: HWND, p: POINT) -> bool {
    let (mut p, mut r) = (p, RECT::default());
    let _ = ScreenToClient(h, &mut p);
    let _ = GetClientRect(h, &mut r);
    p.x >= 0 && p.y >= 0 && p.x < r.right && p.y < r.bottom
}
/// The whole monitor of a window, and the part without the taskbar.
unsafe fn monitor_of(h: HWND) -> (RECT, RECT) {
    let mut i = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let _ = GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut i);
    (i.rcMonitor, i.rcWork)
}
unsafe fn region(list: &[Rect]) -> HRGN {
    let head = size_of::<RGNDATAHEADER>();
    let mut b = vec![0u32; (head + list.len() * size_of::<RECT>()) / 4];
    let around = list.iter().fold(Rect::default(), |a, r| a.around(r));
    let rect = |r: &Rect| RECT {
        left: r.x1,
        top: r.y1,
        right: r.x2,
        bottom: r.y2,
    };
    let p = b.as_mut_ptr().cast::<u8>();
    p.cast::<RGNDATAHEADER>().write(RGNDATAHEADER {
        dwSize: head as u32,
        iType: RDH_RECTANGLES,
        nCount: list.len() as u32,
        nRgnSize: 0,
        rcBound: rect(&around),
    });
    for (i, r) in list.iter().enumerate() {
        p.add(head).cast::<RECT>().add(i).write(rect(r))
    }
    ExtCreateRegion(None, (b.len() * 4) as u32, p.cast())
}
fn pack(x: i32, y: i32) -> isize {
    ((y as u16 as u32) << 16 | x as u16 as u32) as isize
}
fn unpack(l: LPARAM) -> (i32, i32) {
    ((l.0 as i16) as i32, ((l.0 >> 16) as i16) as i32)
}

unsafe extern "system" fn window(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let Some(d) = desk() else {
        return DefWindowProcW(h, m, wp, lp);
    };
    let door = d.door.get();
    if h == door && !door.is_invalid() {
        match m {
            RUN => d.work(),
            QUIT => PostQuitMessage(0),
            WM_CLIPBOARDUPDATE => d.offer_clipboard(),
            WM_DISPLAYCHANGE => {
                let s = screen();
                d.common.x.store(s.origin.0, Ordering::Relaxed);
                d.common.y.store(s.origin.1, Ordering::Relaxed);
                d.send(Input::Screen(s.size.0, s.size.1, s.monitors));
                let wins: Vec<_> = d.wins.borrow().values().cloned().collect();
                wins.iter().for_each(|w| d.moved(w))
            }
            _ => return DefWindowProcW(h, m, wp, lp),
        }
        return LRESULT(0);
    }
    let Some(w) = d.find(h) else {
        return DefWindowProcW(h, m, wp, lp);
    };
    let bare = !w.style.borrow().frame || w.show.get() == Show::Full;
    match m {
        WM_PAINT => d.paint(&w),
        WM_ERASEBKGND => return LRESULT(1),
        WM_NCCALCSIZE if bare && wp.0 != 0 => {
            // The program draws its own frame, or none.
            if IsZoomed(h).as_bool() {
                let p = &mut *(lp.0 as *mut NCCALCSIZE_PARAMS);
                p.rgrc[0] = monitor_of(h).1
            }
        }
        WM_NCACTIVATE if bare => return DefWindowProcW(h, m, wp, LPARAM(-1)),
        WM_MOUSEACTIVATE if w.style.borrow().popup => return LRESULT(wm::MA_NOACTIVATE as isize),
        WM_SETFOCUS => {
            d.focus.set(w.id);
            d.locks();
            d.send(Input::Focus(w.id));
            d.offer_clipboard()
        }
        WM_KILLFOCUS => {
            let next = d.find(hwnd(wp.0 as isize));
            if next.is_none() {
                d.focus.set(0);
                d.send(Input::Focus(0));
                d.send(Input::Clipboard(None))
            }
        }
        WM_CLOSE => d.send(Input::Close(w.id)),
        WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP => {
            if wp.0 as u16 == VK_SPACE.0 && m == WM_SYSKEYDOWN {
                return DefWindowProcW(h, m, wp, lp);
            }
            d.key(&w, m, wp, lp)
        }
        // Text from tools that type for the user. Real keys arrive as key codes.
        WM_CHAR | WM_SYSCHAR if d.packet.get() => {
            let unit = wp.0 as u16;
            let high = d.surrogate.replace(0);
            let units = if high != 0 {
                vec![high, unit]
            } else {
                vec![unit]
            };
            match char::decode_utf16(units).next() {
                Some(Ok(c)) => {
                    let sym = match c {
                        '\r' | '\n' => 0xff0d,
                        '\t' => 0xff09,
                        '\u{8}' => 0xff08,
                        c => keymap::keysym(c),
                    };
                    d.send(Input::Sym(true, sym));
                    d.send(Input::Sym(false, sym))
                }
                _ if (0xd800..0xdc00).contains(&unit) => d.surrogate.set(unit),
                _ => {}
            }
        }
        WM_CHAR | WM_DEADCHAR | WM_SYSDEADCHAR => {}
        WM_SYSCHAR if wp.0 as u16 != VK_SPACE.0 => {}
        WM_SYSCOMMAND if wp.0 as u32 & 0xfff0 == SC_KEYMENU && lp.0 != ' ' as isize => {}
        WM_MOUSEMOVE => {
            let (x, y) = unpack(lp);
            d.motion(&w, x, y)
        }
        WM_MOUSELEAVE => {
            d.tracking.set(0);
            if d.buttons.get() == 0 {
                d.send(Input::Leave)
            }
        }
        WM_LBUTTONDOWN | WM_MBUTTONDOWN | WM_RBUTTONDOWN | WM_XBUTTONDOWN | WM_LBUTTONUP
        | WM_MBUTTONUP | WM_RBUTTONUP | WM_XBUTTONUP => {
            let (x, y) = unpack(lp);
            d.motion(&w, x, y);
            let b = match m {
                WM_LBUTTONDOWN | WM_LBUTTONUP => 1,
                WM_MBUTTONDOWN | WM_MBUTTONUP => 2,
                WM_RBUTTONDOWN | WM_RBUTTONUP => 3,
                _ if wp.0 >> 16 & 1 != 0 => 8,
                _ => 9,
            };
            let down = matches!(
                m,
                WM_LBUTTONDOWN | WM_MBUTTONDOWN | WM_RBUTTONDOWN | WM_XBUTTONDOWN
            );
            d.button(&w, b, down)
        }
        WM_CAPTURECHANGED => {
            // Another window took the mouse. Its button releases will not arrive here.
            for b in 0..8 {
                if d.buttons.get() & 1 << b != 0 && lp.0 != h.0 as isize {
                    d.send(Input::Button(b, false));
                    if b == 7 {
                        d.send(Input::Button(8, false));
                        d.send(Input::Button(9, false))
                    }
                }
            }
            if lp.0 != h.0 as isize {
                d.buttons.set(0)
            }
        }
        WM_MOUSEWHEEL => d.wheel((wp.0 >> 16) as i16 as i32, false),
        WM_MOUSEHWHEEL => d.wheel((wp.0 >> 16) as i16 as i32, true),
        WM_SETCURSOR if lp.0 as u16 as u32 == HTCLIENT => {
            SetCursor(d.cursor.get());
            return LRESULT(1);
        }
        WM_INPUTLANGCHANGE => {
            if d.common.layout.swap(lp.0, Ordering::Relaxed) != lp.0 {
                d.send(Input::Keymap)
            }
            return DefWindowProcW(h, m, wp, lp);
        }
        WM_GETMINMAXINFO => {
            let i = &mut *(lp.0 as *mut MINMAXINFO);
            let s = w.style.borrow().clone();
            let mut r = RECT::default();
            if !bare {
                let (a, b) = styles(&s, false);
                let _ = AdjustWindowRectExForDpi(&mut r, a, false, b, GetDpiForWindow(h));
            }
            let (fx, fy) = (r.right - r.left, r.bottom - r.top);
            // A program may be smaller than Windows allows for its own windows.
            i.ptMinTrackSize = POINT { x: 1, y: 1 };
            if let Some((x, y)) = s.min {
                i.ptMinTrackSize = POINT {
                    x: (x + fx).max(1),
                    y: (y + fy).max(1),
                }
            }
            if let Some((x, y)) = s.max {
                i.ptMaxTrackSize = POINT {
                    x: x + fx,
                    y: y + fy,
                }
            }
        }
        WM_SIZING => {
            let Some((bw, bh, sw, sh)) = w.style.borrow().step else {
                return LRESULT(0);
            };
            let r = &mut *(lp.0 as *mut RECT);
            let (mut o, mut c) = (RECT::default(), RECT::default());
            let _ = GetWindowRect(h, &mut o);
            let _ = GetClientRect(h, &mut c);
            let extra = (o.right - o.left - c.right, o.bottom - o.top - c.bottom);
            let less = |size: i32, base: i32, step: i32| {
                if size > base {
                    (size - base) % step
                } else {
                    0
                }
            };
            let dx = less(r.right - r.left - extra.0, bw, sw);
            let dy = less(r.bottom - r.top - extra.1, bh, sh);
            let edge = wp.0 as u32;
            if matches!(edge, WMSZ_LEFT | WMSZ_TOPLEFT | WMSZ_BOTTOMLEFT) {
                r.left += dx
            } else {
                r.right -= dx
            }
            if matches!(edge, WMSZ_TOP | WMSZ_TOPLEFT | WMSZ_TOPRIGHT) {
                r.top += dy
            } else {
                r.bottom -= dy
            }
            return LRESULT(1);
        }
        WM_WINDOWPOSCHANGED => d.moved(&w),
        // Pixels of a program stay pixels. It learns the DPI when it starts.
        WM_DPICHANGED => {}
        _ => return DefWindowProcW(h, m, wp, lp),
    }
    LRESULT(0)
}

/// Looks at the windows of this process for tests, without touching the rest of the desktop.
#[cfg(any(test, feature = "testing"))]
pub mod probe {
    use super::*;
    use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};

    pub fn windows() -> Vec<(isize, String, Rect)> {
        unsafe extern "system" fn each(h: HWND, list: LPARAM) -> BOOL {
            let list = &mut *(list.0 as *mut Vec<(isize, String, Rect)>);
            let (mut process, mut name, mut title) = (0, [0u16; 32], [0u16; 256]);
            GetWindowThreadProcessId(h, Some(&mut process));
            let n = GetClassNameW(h, &mut name) as usize;
            let class = String::from_utf16_lossy(&name[..n]);
            if process == GetCurrentProcessId()
                && class == "SignalmastX11"
                && IsWindowVisible(h).as_bool()
            {
                let n = GetWindowTextW(h, &mut title) as usize;
                let mut r = RECT::default();
                let _ = GetWindowRect(h, &mut r);
                list.push((
                    h.0 as isize,
                    String::from_utf16_lossy(&title[..n]),
                    Rect {
                        x1: r.left,
                        y1: r.top,
                        x2: r.right,
                        y2: r.bottom,
                    },
                ))
            }
            TRUE
        }
        let mut list: Vec<(isize, String, Rect)> = vec![];
        unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = EnumWindows(Some(each), LPARAM(&mut list as *mut _ as isize));
        }
        list
    }
    /// The window as Windows shows it, with its frame.
    pub fn capture(h: isize) -> (i32, i32, Vec<u32>) {
        unsafe {
            let mut r = RECT::default();
            let _ = GetWindowRect(hwnd(h), &mut r);
            let (w, h2) = (r.right - r.left, r.bottom - r.top);
            let screen = GetDC(None);
            let dc = CreateCompatibleDC(screen);
            let map = CreateCompatibleBitmap(screen, w, h2);
            let old = SelectObject(dc, map);
            // Flag 2 includes the parts that the compositor draws.
            let _ = PrintWindow(hwnd(h), dc, PRINT_WINDOW_FLAGS(2));
            let mut info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h2,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut out = vec![0u32; (w * h2) as usize];
            SelectObject(dc, old);
            let to = Some(out.as_mut_ptr().cast());
            GetDIBits(dc, map, 0, h2 as u32, to, &mut info, DIB_RGB_COLORS);
            let _ = DeleteObject(map);
            let _ = DeleteDC(dc);
            ReleaseDC(None, screen);
            (w, h2, out)
        }
    }
    pub fn post(h: isize, m: u32, wp: usize, lp: isize) {
        let _ = unsafe { PostMessageW(hwnd(h), m, WPARAM(wp), LPARAM(lp)) };
    }
    pub fn mouse(h: isize, x: i32, y: i32, down: Option<bool>) {
        let m = match down {
            None => WM_MOUSEMOVE,
            Some(true) => WM_LBUTTONDOWN,
            Some(false) => WM_LBUTTONUP,
        };
        post(h, m, 0, pack(x, y))
    }
    pub fn key(h: isize, scan: u32) {
        let vk = unsafe { MapVirtualKeyW(scan, MAPVK_VSC_TO_VK_EX) } as usize;
        post(h, WM_KEYDOWN, vk, (scan << 16) as isize);
        post(h, WM_KEYUP, vk, (scan << 16) as isize)
    }
    pub fn focus(h: isize, on: bool) {
        post(h, if on { WM_SETFOCUS } else { WM_KILLFOCUS }, 0, 0)
    }
    pub fn close(h: isize) {
        post(h, WM_CLOSE, 0, 0)
    }
    pub fn size(h: isize, w: i32, h2: i32) {
        let flags = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOZORDER;
        let _ = unsafe { SetWindowPos(hwnd(h), None, 0, 0, w, h2, flags) };
    }

    #[test]
    fn x11_windows_layout_gives_letters_and_dead_keys() {
        let us = unsafe { LoadKeyboardLayoutW(w!("00020409"), KLF_NOTELLSHELL) };
        let Ok(us) = us else { return };
        if us.0 as usize >> 16 & 0xffff == 0x0409 {
            // Windows gave the plain layout, because the international one is not installed.
            assert_eq!(layout(us).syms[38][0], 'a' as u32);
            return;
        }
        let k = layout(us);
        assert_eq!(k.syms[38][..2], ['a' as u32, 'A' as u32]);
        assert_eq!(k.syms[48][0], 0xfe51, "dead acute");
        assert_eq!(k.syms[14][2], 0x20ac, "euro");
        assert_eq!(k.mods[108], 128)
    }
}
