//! Microsoft's Remote Desktop control in a child window.
use super::*;
use anyhow::Context;
use std::{
    cell::Cell,
    ffi::c_void,
    rc::Rc,
    time::{Duration, Instant},
};
use windows::{
    core::{s, w, IUnknown, IUnknown_Vtbl, Interface, BSTR, GUID, HRESULT, PCWSTR, VARIANT},
    Win32::{
        Foundation::{E_NOINTERFACE, E_NOTIMPL, HWND, S_OK},
        Graphics::Gdi::*,
        System::{
            Com::*,
            LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32},
            Ole::{OleInitialize, OleUninitialize},
        },
        UI::{HiDpi::GetDpiForWindow, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
};

/// MsRdpClient 10, 9 and 8, all "not safe for scripting" so that settings can be changed.
/// Version 9 added live resizing.
const CONTROLS: [PCWSTR; 3] = [
    w!("{A0C63C30-F08D-4AB4-907C-34905D770C7D}"),
    w!("{8B918B82-7985-4C24-89DF-C33AD2BBFBCD}"),
    w!("{A3BC03A0-041D-42E3-AD22-882B7865C9C5}"),
];
const EVENTS: GUID = GUID::from_u128(0x336d5562_efa8_482e_8cb3_c5c0fc7a7db6);
/// IMsRdpClientNonScriptable5. Its properties exist in the vtable only.
const HIDDEN: GUID = GUID::from_u128(0x4f6996d5_d7b1_412c_b0ff_063718566907);
const PUT_CONNECTION_BAR_TEXT: usize = 35;
const PUT_USE_MULTIMON: usize = 53;
const PUT_ALLOW_PROMPTING: usize = 63;
const EXTENDED: GUID = GUID::from_u128(0x302d8188_0052_4807_806a_362b628f9ac5);

#[derive(Default)]
struct Events {
    ended: Cell<Option<i32>>,
    login: Cell<bool>,
    retrying: Cell<bool>,
    full: Cell<bool>,
    /// The user pressed the shortcut that leaves the remote desktop.
    released: Cell<bool>,
    ui: egui::Context,
}
impl Events {
    fn receive(&self, id: i32, code: i32) {
        match id {
            1 => self.ended.set(None),
            2 | 33 => self.retrying.set(false),
            3 => {
                self.retrying.set(false);
                self.login.set(true)
            }
            4 => self.ended.set(Some(code)),
            5 => self.full.set(true),
            6 => self.full.set(false),
            17 | 34 => self.retrying.set(true),
            23 => self.released.set(true),
            _ => return,
        }
        // The control calls this between two frames, and any window can show it.
        crate::wake::all(&self.ui)
    }
}

/// Receives IMsTscAxEvents. The control only calls it on the thread that created it.
#[repr(C)]
struct Sink {
    vtable: *const IDispatch_Vtbl,
    references: Cell<u32>,
    events: Rc<Events>,
}
impl Sink {
    const VTABLE: IDispatch_Vtbl = IDispatch_Vtbl {
        base__: IUnknown_Vtbl {
            QueryInterface: Self::query,
            AddRef: Self::add,
            Release: Self::release,
        },
        GetTypeInfoCount: Self::type_count,
        GetTypeInfo: Self::type_info,
        GetIDsOfNames: Self::names,
        Invoke: Self::invoke,
    };
    fn create(events: Rc<Events>) -> IUnknown {
        let sink = Box::new(Self {
            vtable: &Self::VTABLE,
            references: Cell::new(1),
            events,
        });
        // SAFETY: the first field is a valid vtable and the box starts with one reference.
        unsafe { IUnknown::from_raw(Box::into_raw(sink).cast()) }
    }
    unsafe extern "system" fn query(
        this: *mut c_void,
        id: *const GUID,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if [IUnknown::IID, IDispatch::IID, EVENTS].contains(&*id) {
            Self::add(this);
            *out = this;
            S_OK
        } else {
            *out = std::ptr::null_mut();
            E_NOINTERFACE
        }
    }
    unsafe extern "system" fn add(this: *mut c_void) -> u32 {
        let sink = &*this.cast::<Self>();
        sink.references.set(sink.references.get() + 1);
        sink.references.get()
    }
    unsafe extern "system" fn release(this: *mut c_void) -> u32 {
        let left = {
            let sink = &*this.cast::<Self>();
            sink.references.set(sink.references.get() - 1);
            sink.references.get()
        };
        if left == 0 {
            drop(Box::from_raw(this.cast::<Self>()));
        }
        left
    }
    unsafe extern "system" fn type_count(_: *mut c_void, count: *mut u32) -> HRESULT {
        *count = 0;
        S_OK
    }
    unsafe extern "system" fn type_info(
        _: *mut c_void,
        _: u32,
        _: u32,
        _: *mut *mut c_void,
    ) -> HRESULT {
        E_NOTIMPL
    }
    unsafe extern "system" fn names(
        _: *mut c_void,
        _: *const GUID,
        _: *const PCWSTR,
        _: u32,
        _: u32,
        _: *mut i32,
    ) -> HRESULT {
        E_NOTIMPL
    }
    unsafe extern "system" fn invoke(
        this: *mut c_void,
        id: i32,
        _: *const GUID,
        _: u32,
        _: DISPATCH_FLAGS,
        params: *const DISPPARAMS,
        _: *mut std::mem::MaybeUninit<VARIANT>,
        _: *mut EXCEPINFO,
        _: *mut u32,
    ) -> HRESULT {
        // Arguments arrive in reverse order. Only the single disconnect code matters.
        let code = params
            .as_ref()
            .filter(|p| p.cArgs == 1 && !p.rgvarg.is_null())
            .and_then(|p| i32::try_from(&*p.rgvarg).ok())
            .unwrap_or(0);
        (*this.cast::<Self>()).events.receive(id, code);
        S_OK
    }
}

#[repr(C)]
struct ExtendedVtbl {
    base: IUnknown_Vtbl,
    put: unsafe extern "system" fn(*mut c_void, *mut c_void, *const VARIANT) -> HRESULT,
    get: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut VARIANT) -> HRESULT,
}
/// IMsRdpExtendedSettings, which has no IDispatch.
struct Extended(IUnknown);
impl Extended {
    fn of(control: &IDispatch) -> Option<Self> {
        let mut out = std::ptr::null_mut();
        unsafe {
            control.query(&EXTENDED, &mut out).ok().ok()?;
            (!out.is_null()).then(|| Self(IUnknown::from_raw(out)))
        }
    }
    fn table(&self) -> &ExtendedVtbl {
        // SAFETY: QueryInterface returned this interface, whose layout is fixed.
        unsafe { &**self.0.as_raw().cast::<*const ExtendedVtbl>() }
    }
    fn set(&self, name: &str, value: u32) -> Result<()> {
        let name = BSTR::from(name);
        unsafe {
            (self.table().put)(self.0.as_raw(), name.as_ptr() as _, &VARIANT::from(value)).ok()?
        }
        Ok(())
    }
    #[cfg(test)]
    fn get(&self, name: &str) -> Result<u32> {
        let name = BSTR::from(name);
        let mut value = VARIANT::default();
        unsafe { (self.table().get)(self.0.as_raw(), name.as_ptr() as _, &mut value).ok()? }
        Ok(u32::try_from(&value)?)
    }
}

/// IMsRdpClientNonScriptable5, which has no IDispatch either.
struct Hidden(IUnknown);
impl Hidden {
    fn of(control: &IDispatch) -> Option<Self> {
        let mut out = std::ptr::null_mut();
        unsafe {
            control.query(&HIDDEN, &mut out).ok().ok()?;
            (!out.is_null()).then(|| Self(IUnknown::from_raw(out)))
        }
    }
    /// SAFETY: `slot` and `T` must describe a property of this interface.
    unsafe fn method<T: Copy>(&self, slot: usize) -> T {
        let table = *self.0.as_raw().cast::<*const *const c_void>();
        std::mem::transmute_copy(&*table.add(slot))
    }
    fn set(&self, slot: usize, on: bool) -> Result<()> {
        type Put = unsafe extern "system" fn(*mut c_void, i16) -> HRESULT;
        unsafe { self.method::<Put>(slot)(self.0.as_raw(), -(on as i16)).ok()? }
        Ok(())
    }
    fn text(&self, slot: usize, text: &str) -> Result<()> {
        type Put = unsafe extern "system" fn(*mut c_void, *const u16) -> HRESULT;
        let text = BSTR::from(text);
        unsafe { self.method::<Put>(slot)(self.0.as_raw(), text.as_ptr()).ok()? }
        Ok(())
    }
    #[cfg(test)]
    fn get(&self, slot: usize) -> Result<bool> {
        type Get = unsafe extern "system" fn(*mut c_void, *mut i16) -> HRESULT;
        let mut on = 0;
        unsafe { self.method::<Get>(slot + 1)(self.0.as_raw(), &mut on).ok()? }
        Ok(on != 0)
    }
}

/// Remote desktop size in pixels and its scale in percent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Size {
    width: i32,
    height: i32,
    scale: i32,
}
impl Size {
    fn new(width: i32, height: i32, dpi: u32) -> Self {
        Self {
            // The control sends widths in steps of four. Another width gives a blurred picture.
            width: width.clamp(200, 8192) & !3,
            height: height.clamp(200, 8192),
            scale: (dpi.max(96) as i32 * 100 / 96).clamp(100, 500),
        }
    }
    /// Windows accepts only these three values.
    fn device_scale(self) -> i32 {
        match self.scale {
            180.. => 180,
            140.. => 140,
            _ => 100,
        }
    }
    /// Physical length in millimeters.
    fn length(self, pixels: i32) -> i32 {
        (pixels * 254 / (self.scale * 96 / 10)).clamp(10, 10000)
    }
}
struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { OleUninitialize() }
    }
}
struct Window(HWND);
impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            if IsWindow(self.0).as_bool() {
                let _ = DestroyWindow(self.0);
            }
        }
    }
}
pub struct Host {
    control: IDispatch,
    events: Rc<Events>,
    point: IConnectionPoint,
    cookie: u32,
    size: Size,
    wanted: Size,
    changed: Instant,
    attempts: u8,
    /// Size chosen in the session settings.
    fixed: Option<(i32, i32)>,
    /// Go to full screen after the login.
    fill: bool,
    all_monitors: bool,
    parent: HWND,
    window: Window,
    _apt: Apartment,
}
/// Arguments are passed in reverse order, as IDispatch requires.
fn invoke(
    d: &IDispatch,
    name: &str,
    flag: DISPATCH_FLAGS,
    args: &mut [VARIANT],
) -> Result<VARIANT> {
    let wide: Vec<_> = name.encode_utf16().chain([0]).collect();
    let mut id = 0;
    let mut named = -3; // DISPID_PROPERTYPUT
    let mut params = DISPPARAMS {
        rgvarg: args.as_mut_ptr(),
        cArgs: args.len() as u32,
        ..Default::default()
    };
    if flag == DISPATCH_PROPERTYPUT {
        params.rgdispidNamedArgs = &mut named;
        params.cNamedArgs = 1;
    }
    let mut out = VARIANT::default();
    unsafe {
        d.GetIDsOfNames(&GUID::zeroed(), &PCWSTR(wide.as_ptr()), 1, 0x409, &mut id)
            .with_context(|| format!("Looking up {name}"))?;
        d.Invoke(
            id,
            &GUID::zeroed(),
            0x409,
            flag,
            &params,
            Some(&mut out),
            None,
            None,
        )
        .with_context(|| format!("RDP {name}"))?;
    }
    Ok(out)
}
fn set(d: &IDispatch, k: &str, v: impl Into<VARIANT>) -> Result<()> {
    invoke(d, k, DISPATCH_PROPERTYPUT, &mut [v.into()])?;
    Ok(())
}
fn get(d: &IDispatch, k: &str) -> Result<VARIANT> {
    invoke(d, k, DISPATCH_PROPERTYGET, &mut [])
}
fn child(d: &IDispatch, k: &str) -> Result<IDispatch> {
    Ok(IDispatch::try_from(&get(d, k)?)?)
}
fn number(d: &IDispatch, k: &str) -> Result<i32> {
    Ok(i32::try_from(&get(d, k)?)?)
}
/// Replace the codes that people meet most often. Windows describes the others.
fn explain(code: i32, extended: i32, described: &str) -> String {
    let text = match (code, extended) {
        (_, 5) => "Another user or computer took over this session.",
        (_, 3) => "The session was idle for too long, so the server ended it.",
        (_, 4) => "Signing in took too long, so the server ended the session.",
        (_, 11 | 12) | (2, _) => "You signed out or the session was closed on the server.",
        (1, _) => "The connection was closed.",
        (260 | 520, _) => "The host name was not found. Check the host, your network and your VPN.",
        (516 | 1028 | 2308, _) => "The server refused or closed the connection. Check the host and port, that Remote Desktop is on, and that a firewall or VPN does not block it.",
        (2055 | 2567, _) => "The user name or password is not correct. If the account belongs to a domain, use DOMAIN\\user.",
        (2823, _) => "This account is disabled on the server.",
        (3335, _) => "This account is locked on the server. Wait, or ask the administrator.",
        (3591 | 3847 | 4615, _) => "The password or account has expired. Change the password first.",
        (264 | 1796, _) => "The connection timed out. Check your network and VPN.",
        _ if !described.is_empty() => described,
        _ => "The connection ended.",
    };
    format!("{text} (code {code}, {extended})")
}
fn handle(parent: RawWindowHandle) -> Result<HWND> {
    let RawWindowHandle::Win32(win) = parent else {
        bail!("Expected Win32 window")
    };
    Ok(HWND(win.hwnd.get() as _))
}
impl Host {
    pub fn new(
        parent: RawWindowHandle,
        p: &Profile,
        b: [i32; 4],
        password: Option<&str>,
        ui: &egui::Context,
    ) -> Result<Self> {
        let h = Self::create(handle(parent)?, p, b, password, ui)?;
        invoke(&h.control, "Connect", DISPATCH_METHOD, &mut [])?;
        Ok(h)
    }
    /// Move to another native window. True when the place changed.
    pub fn attach(&mut self, parent: RawWindowHandle) -> bool {
        let Ok(parent) = handle(parent) else {
            return false;
        };
        if parent == self.parent {
            return false;
        }
        self.release();
        // It works again at the same size. A new scale is noticed by settle.
        let moved = unsafe { SetParent(self.window.0, parent) }.is_ok();
        if moved {
            self.parent = parent;
        }
        moved
    }
    /// Windows destroys children together with their parent, so stay with a hidden window.
    pub fn park(&mut self) -> Result<()> {
        thread_local!(static PARKING: Cell<Option<isize>> = const { Cell::new(None) });
        let lot = match PARKING.get() {
            Some(lot) => HWND(lot as _),
            None => {
                let lot = unsafe {
                    CreateWindowExW(
                        WINDOW_EX_STYLE::default(),
                        w!("STATIC"),
                        None,
                        WS_POPUP,
                        0,
                        0,
                        0,
                        0,
                        None,
                        None,
                        None,
                        None,
                    )
                }
                .context("Windows could not keep the remote desktop without its window")?;
                PARKING.set(Some(lot.0 as isize));
                lot
            }
        };
        self.park_in(lot)
    }
    fn park_in(&mut self, lot: HWND) -> Result<()> {
        // The keyboard must not go along to a hidden window.
        let focused = self.focused();
        self.release();
        if let Err(e) = unsafe { SetParent(self.window.0, lot) } {
            if focused {
                self.focus();
            }
            return Err(e).context("Windows could not move the remote desktop out of its window");
        }
        self.parent = lot;
        self.hide();
        Ok(())
    }
    pub fn focused(&self) -> bool {
        unsafe {
            let f = GetFocus();
            !f.is_invalid() && (f == self.window.0 || IsChild(self.window.0, f).as_bool())
        }
    }
    /// The user asked for the keyboard back with Ctrl+Alt+Left or Right arrow.
    pub fn released(&self) -> bool {
        self.events.released.take()
    }
    pub fn release(&self) {
        if self.focused() {
            let _ = unsafe { SetFocus(self.parent) };
        }
    }
    pub fn focus(&self) {
        // Not while another program or a Windows dialog is in front.
        unsafe {
            if self.events.login.get()
                && !self.events.full.get()
                && GetActiveWindow() == GetAncestor(self.parent, GA_ROOT)
            {
                if let Ok(control) = GetWindow(self.window.0, GW_CHILD) {
                    let _ = SetFocus(control);
                }
            }
        }
    }
    /// Clicks on a disabled window go to its parent, so that egui can close a menu.
    pub fn enable(&self, on: bool) {
        unsafe {
            if IsWindowEnabled(self.window.0).as_bool() != on {
                let _ = EnableWindow(self.window.0, on);
            }
        }
    }
    /// Leave `holes` to the parent. The other parts keep showing the remote desktop.
    pub fn cut(&self, holes: &[[i32; 4]]) {
        unsafe {
            if holes.is_empty() {
                SetWindowRgn(self.window.0, None, true);
                return;
            }
            let mut r = Default::default();
            if GetClientRect(self.window.0, &mut r).is_err() {
                return;
            }
            let all = CreateRectRgn(0, 0, r.right, r.bottom);
            for h in holes {
                let hole = CreateRectRgn(h[0], h[1], h[2], h[3]);
                CombineRgn(all, all, hole, RGN_DIFF);
                let _ = DeleteObject(hole);
            }
            // The window owns the region from now on.
            SetWindowRgn(self.window.0, all, true);
        }
    }
    pub fn state(&mut self) -> State {
        if !unsafe { IsWindow(self.window.0) }.as_bool() {
            return State::Ended("The window of this session was closed.".into());
        }
        if let Some(code) = self.events.ended.get() {
            let extended = number(&self.control, "ExtendedDisconnectReason").unwrap_or(0);
            let described = invoke(
                &self.control,
                "GetErrorDescription",
                DISPATCH_METHOD,
                &mut [VARIANT::from(extended), VARIANT::from(code)],
            )
            .and_then(|v| Ok(BSTR::try_from(&v)?.to_string()))
            .unwrap_or_default();
            return State::Ended(explain(code, extended, described.trim()));
        }
        if self.events.retrying.get() {
            return State::Retrying;
        }
        match number(&self.control, "Connected") {
            Ok(1) => State::Connected,
            _ => State::Connecting,
        }
    }
    pub fn full_screen(&mut self) -> Result<()> {
        set(&self.control, "FullScreen", !self.events.full.get())
    }
    /// The size that the remote desktop should have now.
    fn target(&self, width: i32, height: i32) -> Size {
        unsafe {
            let dpi = GetDpiForWindow(self.window.0);
            if self.events.full.get() {
                let mut info = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                let monitor = MonitorFromWindow(self.window.0, MONITOR_DEFAULTTONEAREST);
                if GetMonitorInfoW(monitor, &mut info).as_bool() {
                    let r = info.rcMonitor;
                    return Size::new(r.right - r.left, r.bottom - r.top, dpi);
                }
            }
            let (width, height) = self.fixed.unwrap_or((width, height));
            Size::new(width, height, dpi)
        }
    }
    /// Resize the remote desktop once the tab keeps its size. Until then, and on servers
    /// without this feature, SmartSizing scales the picture. True while a change waits.
    pub fn settle(&mut self) -> bool {
        if self.fill && self.events.login.get() {
            self.fill = self.full_screen().is_err();
        }
        // The control follows the monitors by itself then.
        if self.all_monitors && self.events.full.get() {
            return false;
        }
        let mut r = Default::default();
        if unsafe { GetClientRect(self.window.0, &mut r) }.is_err() {
            return false;
        }
        let wanted = self.target(r.right, r.bottom);
        if wanted != self.wanted {
            self.wanted = wanted;
            self.changed = Instant::now();
            self.attempts = 0;
        }
        if wanted == self.size || self.attempts >= 3 {
            return false;
        }
        if self.changed.elapsed() < Duration::from_millis(500)
            || !self.events.login.get()
            || self.state() != State::Connected
        {
            return true;
        }
        // The server can refuse this shortly after login. Try again a little later.
        self.attempts += 1;
        self.changed = Instant::now() + Duration::from_secs(1);
        if self.resize(wanted).is_ok() {
            self.size = wanted;
        }
        self.size != wanted
    }
    fn resize(&self, size: Size) -> Result<()> {
        let mut args = [
            size.width,
            size.height,
            size.length(size.width),
            size.length(size.height),
            0, // landscape
            size.scale,
            size.device_scale(),
        ]
        .map(VARIANT::from);
        args.reverse();
        invoke(
            &self.control,
            "UpdateSessionDisplaySettings",
            DISPATCH_METHOD,
            &mut args,
        )?;
        Ok(())
    }
    fn create(
        parent: HWND,
        p: &Profile,
        [x, y, w, h]: [i32; 4],
        password: Option<&str>,
        ui: &egui::Context,
    ) -> Result<Self> {
        // ATL's system DLL owns the registered window class, keep it loaded for process life.
        unsafe {
            OleInitialize(None)?;
            let apt = Apartment;
            type Create =
                unsafe extern "system" fn(PCWSTR, HWND, *mut c_void, *mut *mut c_void) -> HRESULT;
            type Control = unsafe extern "system" fn(HWND, *mut *mut c_void) -> HRESULT;
            static ATL: std::sync::OnceLock<(Create, Control)> = std::sync::OnceLock::new();
            if ATL.get().is_none() {
                let dll = LoadLibraryExW(w!("atl.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)?;
                let create = GetProcAddress(dll, s!("AtlAxCreateControl"))
                    .context("ATL host not installed")?;
                let get = GetProcAddress(dll, s!("AtlAxGetControl"))
                    .context("ATL control not installed")?;
                let _ = ATL.set((
                    std::mem::transmute::<_, Create>(create),
                    std::mem::transmute::<_, Control>(get),
                ));
            }
            let (create, get) = ATL.get().unwrap();
            let win = Window(CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                None,
                WS_CHILD | WS_CLIPSIBLINGS | WS_CLIPCHILDREN,
                x,
                y,
                w,
                h,
                parent,
                None,
                None,
                None,
            )?);
            let mut ptr = std::ptr::null_mut();
            let mut created = E_NOTIMPL;
            for class in CONTROLS {
                created = create(class, win.0, std::ptr::null_mut(), std::ptr::null_mut());
                if created.is_ok() {
                    break;
                }
            }
            created
                .ok()
                .context("Windows Remote Desktop could not start. Try External client instead")?;
            get(win.0, &mut ptr).ok()?;
            if ptr.is_null() {
                bail!("No Remote Desktop control")
            }
            let d = IUnknown::from_raw(ptr).cast::<IDispatch>()?;
            set(&d, "Server", p.host.trim().trim_matches(['[', ']']))?;
            if !p.user.is_empty() {
                if let Some((domain, user)) = p.user.split_once('\\') {
                    set(&d, "Domain", domain)?;
                    set(&d, "UserName", user)?;
                } else {
                    set(&d, "UserName", p.user.as_str())?;
                }
            }
            let events = Rc::new(Events {
                ui: ui.clone(),
                ..Default::default()
            });
            let point = d
                .cast::<IConnectionPointContainer>()?
                .FindConnectionPoint(&EVENTS)?;
            let cookie = point.Advise(&Sink::create(events.clone()))?;
            let fixed = (p.rdp_width >= 200 && p.rdp_height >= 200)
                .then_some((p.rdp_width as i32, p.rdp_height as i32));
            let (width, height) = fixed.unwrap_or((w.max(640), h.max(480)));
            let size = Size::new(width, height, GetDpiForWindow(win.0));
            set(&d, "DesktopWidth", size.width)?;
            set(&d, "DesktopHeight", size.height)?;
            // Quality settings are optional. An older control works without them.
            let colors = match p.rdp_colors {
                n @ (15 | 16 | 24) => n as i32,
                _ => 32,
            };
            let _ = set(&d, "ColorDepth", colors);
            if let Some(hidden) = Hidden::of(&d) {
                // Signalmast explains a wrong password and asks again. Without a password
                // Windows asks for the login, which also allows smart cards.
                // A gateway has a login of its own, which only Windows can ask for.
                let ask = password.is_none() || !p.rdp_gateway.trim().is_empty();
                let _ = hidden.set(PUT_ALLOW_PROMPTING, ask);
                let _ = hidden.set(PUT_USE_MULTIMON, p.rdp_all_monitors);
                let title = if p.name.is_empty() { &p.host } else { &p.name };
                let _ = hidden.text(PUT_CONNECTION_BAR_TEXT, title);
            }
            if let Some(extended) = Extended::of(&d) {
                let _ = extended.set("DesktopScaleFactor", size.scale as u32);
                let _ = extended.set("DeviceScaleFactor", size.device_scale() as u32);
            }
            let advanced = child(&d, "AdvancedSettings9")?;
            for (name, value) in [
                ("BitmapPersistence", 1i32),
                ("CachePersistenceActive", 1),
                // Font smoothing and desktop composition. A slow connection does without
                // composition, wallpaper, window contents while dragging and animation.
                (
                    "PerformanceFlags",
                    if p.rdp_simple { 0x87 } else { 0x80 | 0x100 },
                ),
                ("MaxReconnectAttempts", 20),
            ] {
                let _ = set(&advanced, name, value);
            }
            if p.rdp_simple {
                // Otherwise the measured speed decides about these effects.
                let _ = set(&advanced, "BandwidthDetection", false);
                let _ = set(&advanced, "NetworkConnectionType", 2i32);
            }
            // A tab that connects in the background must not take the keyboard.
            let _ = set(&advanced, "GrabFocusOnConnect", false);
            let _ = set(&advanced, "RedirectPorts", p.rdp_ports);
            let _ = set(&advanced, "AudioCaptureRedirectionMode", p.rdp_microphone);
            let _ = set(&advanced, "EnableAutoReconnect", true);
            set(
                &advanced,
                "RDPPort",
                if p.port == 0 { 3389 } else { p.port as i32 },
            )?;
            set(&advanced, "EnableCredSspSupport", true)?;
            set(&advanced, "AuthenticationLevel", 2i32)?;
            set(&advanced, "SmartSizing", true)?;
            set(&advanced, "RedirectClipboard", p.rdp_clipboard)?;
            set(&advanced, "RedirectDrives", p.rdp_drives)?;
            set(&advanced, "RedirectPrinters", p.rdp_printers)?;
            set(&advanced, "RedirectSmartCards", p.rdp_smartcards)?;
            let gateway = p.rdp_gateway.trim();
            if !gateway.is_empty() {
                let transport = child(&d, "TransportSettings2")
                    .context("This Windows version cannot use a Remote Desktop Gateway")?;
                set(&transport, "GatewayHostname", gateway)?;
                // Always use the gateway, with these settings and any sign-in method.
                set(&transport, "GatewayUsageMethod", 1i32)?;
                set(&transport, "GatewayProfileUsageMethod", 1i32)?;
                set(&transport, "GatewayCredsSource", 4i32)?;
                // The password belongs to the server. Windows asks for the gateway login.
                set(&transport, "GatewayCredSharing", 0i32)?;
            }
            if p.rdp_admin {
                set(&advanced, "ConnectToAdministerServer", true)?;
            }
            let secured = child(&d, "SecuredSettings2")?;
            // Send Alt+Tab, the Windows key and similar shortcuts to the remote desktop.
            let _ = set(
                &secured,
                "KeyboardHookMode",
                if p.rdp_local_keys { 0i32 } else { 1i32 },
            );
            for (name, value) in [("StartProgram", &p.rdp_program), ("WorkDir", &p.rdp_folder)] {
                if !value.trim().is_empty() {
                    set(&secured, name, value.trim())?;
                }
            }
            set(
                &secured,
                "AudioRedirectionMode",
                if p.rdp_audio { 0i32 } else { 2i32 },
            )?;
            if let Some(secret) = password {
                use zeroize::{Zeroize, Zeroizing};
                anyhow::ensure!(
                    !secret.contains('\0'),
                    "Embedded RDP cannot use passwords containing NUL"
                );
                let utf16 = Zeroizing::new(secret.encode_utf16().collect::<Vec<_>>());
                let mut arg = [VARIANT::from(BSTR::from_wide(&utf16)?)];
                let result = invoke(
                    &advanced,
                    "ClearTextPassword",
                    DISPATCH_PROPERTYPUT,
                    &mut arg,
                );
                // This input-only VARIANT owns the BSTR until VariantClear at drop.
                if !utf16.is_empty() {
                    let ptr = arg[0].as_raw().Anonymous.Anonymous.Anonymous.bstrVal;
                    std::slice::from_raw_parts_mut(ptr as *mut u16, utf16.len()).zeroize();
                }
                result?;
            }
            Ok(Self {
                control: d,
                events,
                point,
                cookie,
                size,
                wanted: size,
                changed: Instant::now(),
                attempts: 0,
                fixed,
                fill: p.fullscreen || p.rdp_all_monitors,
                all_monitors: p.rdp_all_monitors,
                parent,
                window: win,
                _apt: apt,
            })
        }
    }
    pub fn place(&mut self, [x, y, w, h]: [i32; 4]) {
        unsafe {
            let _ = SetWindowPos(
                self.window.0,
                HWND_TOP,
                x,
                y,
                w,
                h,
                SWP_SHOWWINDOW | SWP_NOACTIVATE,
            );
        }
    }
    pub fn hide(&mut self) {
        // A hidden window would keep the keyboard.
        self.release();
        self.cut(&[]);
        unsafe {
            let _ = ShowWindow(self.window.0, SW_HIDE);
        }
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        self.release();
        let _ = unsafe { self.point.Unadvise(self.cookie) };
        let _ = invoke(&self.control, "Disconnect", DISPATCH_METHOD, &mut []);
    }
}
#[cfg(test)]
mod live;
#[cfg(test)]
fn parent_window() -> Result<Window> {
    Ok(Window(unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("STATIC"),
            None,
            WS_POPUP,
            0,
            0,
            800,
            600,
            None,
            None,
            None,
            None,
        )?
    }))
}
#[test]
fn windows_control_without_network() -> Result<()> {
    let parent = parent_window()?;
    let p = Profile {
        host: "example.invalid".into(),
        user: "EXAMPLE\\example".into(),
        rdp_admin: true,
        rdp_audio: true,
        rdp_clipboard: true,
        rdp_printers: true,
        rdp_gateway: "gateway.example.invalid".into(),
        rdp_colors: 16,
        rdp_microphone: true,
        rdp_ports: true,
        rdp_simple: true,
        rdp_all_monitors: true,
        rdp_local_keys: true,
        rdp_program: "notepad.exe".into(),
        rdp_folder: r"C:\Example".into(),
        port: 3391,
        ..Default::default()
    };
    let mut h = Host::create(
        parent.0,
        &p,
        [0, 0, 801, 600],
        Some("test-only-é🔒"),
        &Default::default(),
    )?;
    h.place([0, 0, 740, 500]);
    h.settle();
    h.hide();
    assert_eq!(h.state(), State::Connecting);
    let d = &h.control;
    assert_eq!(number(d, "Connected")?, 0);
    assert_eq!(number(d, "DesktopWidth")?, 800);
    let advanced = child(d, "AdvancedSettings9")?;
    for (name, value) in [
        ("AuthenticationLevel", 2),
        ("RDPPort", 3391),
        ("PerformanceFlags", 0x87),
        ("NetworkConnectionType", 2),
        ("MaxReconnectAttempts", 20),
    ] {
        assert_eq!(number(&advanced, name)?, value, "{name}");
    }
    for (name, value) in [
        ("RedirectPrinters", true),
        ("RedirectSmartCards", false),
        ("RedirectDrives", false),
        ("EnableAutoReconnect", true),
        ("SmartSizing", true),
        ("RedirectPorts", true),
        ("AudioCaptureRedirectionMode", true),
        ("GrabFocusOnConnect", false),
    ] {
        assert_eq!(bool::try_from(&get(&advanced, name)?)?, value, "{name}");
    }
    let secured = child(d, "SecuredSettings2")?;
    assert_eq!(number(&secured, "KeyboardHookMode")?, 0);
    let program = BSTR::try_from(&get(&secured, "StartProgram")?)?;
    assert_eq!(program.to_string(), "notepad.exe");
    assert_eq!(number(d, "ColorDepth")?, 16);
    let hidden = Hidden::of(d).context("No hidden settings")?;
    assert!(hidden.get(PUT_USE_MULTIMON)?);
    // Windows has to ask for the gateway login. Without a gateway Signalmast asks again.
    assert!(hidden.get(PUT_ALLOW_PROMPTING)?);
    let direct = Profile {
        rdp_gateway: String::new(),
        ..p.clone()
    };
    let direct = Host::create(parent.0, &direct, [0; 4], Some("x"), &Default::default())?;
    assert!(!Hidden::of(&direct.control)
        .unwrap()
        .get(PUT_ALLOW_PROMPTING)?);
    // The same connection can move to another window and survives the loss of the first.
    let other = parent_window()?;
    let raw = |w: &Window| {
        let n = std::num::NonZeroIsize::new(w.0 .0 as isize).expect("a window");
        RawWindowHandle::Win32(raw_window_handle::Win32WindowHandle::new(n))
    };
    assert!(h.attach(raw(&other)) && !h.attach(raw(&other)));
    // A failed move leaves the remote desktop where it is, and visible.
    h.place([0, 0, 740, 500]);
    let style = |h: &Host| unsafe { GetWindowLongW(h.window.0, GWL_STYLE) } as u32;
    let gone = parent_window()?;
    let lot = gone.0;
    drop(gone);
    assert!(h.park_in(lot).is_err());
    assert_eq!(unsafe { GetParent(h.window.0) }?, other.0);
    assert!(h.parent == other.0 && style(&h) & WS_VISIBLE.0 != 0);
    h.park()?;
    assert_eq!(style(&h) & WS_VISIBLE.0, 0);
    drop(other);
    assert!(unsafe { IsWindow(h.window.0) }.as_bool());
    assert!(h.attach(raw(&parent)));
    let d = &h.control;
    let transport = child(d, "TransportSettings2")?;
    let gateway = BSTR::try_from(&get(&transport, "GatewayHostname")?)?;
    assert_eq!(gateway.to_string(), "gateway.example.invalid");
    assert_eq!(number(&transport, "GatewayUsageMethod")?, 1);
    assert_eq!(number(&transport, "GatewayCredSharing")?, 0);
    let extended = Extended::of(d).context("No extended settings")?;
    assert_eq!(extended.get("DesktopScaleFactor")?, h.size.scale as u32);
    // Known to the control, refused because there is no session.
    let error = format!("{:#}", h.resize(h.size).unwrap_err());
    assert!(error.starts_with("RDP UpdateSession"), "{error}");
    Ok(())
}
#[test]
fn a_failed_connection_reports_a_reason() -> Result<()> {
    // This server closes every connection at once, so nothing leaves the computer.
    let server = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = server.local_addr()?.port();
    std::thread::spawn(move || {
        for socket in server.incoming() {
            drop(socket);
        }
    });
    let parent = parent_window()?;
    let p = Profile {
        host: "127.0.0.1".into(),
        user: "example".into(),
        port,
        ..Default::default()
    };
    let mut h = Host::create(
        parent.0,
        &p,
        [0, 0, 800, 600],
        Some("test-only"),
        &Default::default(),
    )?;
    invoke(&h.control, "Connect", DISPATCH_METHOD, &mut [])?;
    let end = Instant::now() + Duration::from_secs(8);
    let reason = loop {
        unsafe {
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        if let State::Ended(reason) = h.state() {
            break reason;
        }
        anyhow::ensure!(Instant::now() < end, "No disconnect event");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(reason.contains("code"), "{reason}");
    assert!(!reason.contains("test-only"));
    println!("{reason}");
    // The sink is released with the control.
    let events = h.events.clone();
    drop(h);
    assert_eq!(Rc::strong_count(&events), 1);
    Ok(())
}
#[test]
fn remote_sizes_stay_within_the_limits() {
    let s = Size::new(1923, 1080, 144);
    assert_eq!((s.width, s.height, s.scale), (1920, 1080, 150));
    // 200 percent. Windows knows 180 as the largest device scale.
    let s2 = Size::new(3840, 2160, 192);
    assert_eq!(
        (s2.scale, s2.device_scale(), s2.length(3840)),
        (200, 180, 508)
    );
    assert_eq!(s.device_scale(), 140);
    assert_eq!(s.length(1920), 338);
    let s = Size::new(10, 99_999, 0);
    assert_eq!((s.width, s.height, s.scale), (200, 8192, 100));
    assert_eq!(Size::new(3840, 2160, 960).scale, 500);
    assert!(explain(516, 0, "").contains("refused or closed"));
    assert!(explain(2055, 0, "").contains("password is not correct"));
    assert!(explain(7, 0, "Detail").starts_with("Detail"));
}
