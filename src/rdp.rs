#![allow(unsafe_op_in_unsafe_fn)]
use crate::{com::*, common::*, settings::Session};
use std::sync::atomic::AtomicU32;
use windows_sys::core::{GUID, s};

const EVENTS: GUID = GUID::from_u128(0x336d5562efa8482e8cb3c5c0fc7a7db6);
const IGNORE_SERVER_MOVES: &str = "IgnoreServerGeneratedMouseMoves";
// MsTscAx raises IDispatch events on the STA. Publish values only, never release an OCX in its callback.
#[repr(C)]
struct Sink {
    table: *const VTable,
    refs: AtomicU32,
    mail: Mail,
    epoch: u64,
}
#[repr(C)]
struct VTable {
    query: unsafe extern "system" fn(*mut Sink, *const GUID, *mut Ptr) -> i32,
    add: unsafe extern "system" fn(*mut Sink) -> u32,
    release: unsafe extern "system" fn(*mut Sink) -> u32,
    count: unsafe extern "system" fn(*mut Sink, *mut u32) -> i32,
    info: unsafe extern "system" fn(*mut Sink, u32, u32, Ptr) -> i32,
    names: unsafe extern "system" fn(*mut Sink, Ptr, Ptr, u32, u32, Ptr) -> i32,
    invoke: unsafe extern "system" fn(
        *mut Sink,
        i32,
        Ptr,
        u32,
        u16,
        *const windows_sys::Win32::System::Com::DISPPARAMS,
        Ptr,
        Ptr,
        Ptr,
    ) -> i32,
}
unsafe extern "system" fn add(p: *mut Sink) -> u32 {
    (*p).refs.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "system" fn release(p: *mut Sink) -> u32 {
    let n = (*p).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if n == 0 {
        drop(Box::from_raw(p))
    }
    n
}
unsafe extern "system" fn query(p: *mut Sink, i: *const GUID, out: *mut Ptr) -> i32 {
    if out.is_null() || i.is_null() {
        return E_POINTER;
    }
    *out = null_mut();
    if [EVENTS, crate::com::UNKNOWN, DISP].iter().any(|v| {
        std::ptr::read_unaligned((v as *const GUID).cast::<u128>())
            == std::ptr::read_unaligned(i.cast::<u128>())
    }) {
        *out = p.cast();
        add(p);
        0
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "system" fn count(_: *mut Sink, n: *mut u32) -> i32 {
    if !n.is_null() {
        *n = 0
    }
    0
}
unsafe extern "system" fn info0(_: *mut Sink, _: u32, _: u32, _: Ptr) -> i32 {
    E_NOTIMPL
}
unsafe extern "system" fn names(_: *mut Sink, _: Ptr, _: Ptr, _: u32, _: u32, _: Ptr) -> i32 {
    E_NOTIMPL
}
unsafe extern "system" fn invoke(
    p: *mut Sink,
    id: i32,
    _: Ptr,
    _: u32,
    _: u16,
    d: *const windows_sys::Win32::System::Com::DISPPARAMS,
    _: Ptr,
    _: Ptr,
    _: Ptr,
) -> i32 {
    if !d.is_null() {
        let arg = |j: u32| {
            if j < (*d).cArgs {
                (*(*d).rgvarg.cast::<Var>().add(((*d).cArgs - 1 - j) as usize)).int()
            } else {
                0
            }
        };
        if matches!(id, 2 | 3 | 4 | 10 | 12 | 33 | 22) {
            (*p).mail.post(Event::Rdp((*p).epoch, id, arg(0), arg(1)))
        }
        if id == 17 && (*d).cArgs > 0 {
            let v = &*(*d).rgvarg.cast::<Var>();
            if v.tag == 0x4003 && v.val != 0 {
                *(v.val as *mut i32) = 1
            }
        }
        if matches!(id, 15 | 16) && (*d).cArgs > 0 {
            let v = &*(*d).rgvarg.cast::<Var>();
            if v.tag == 0x400b && v.val != 0 {
                *(v.val as *mut i16) = -1
            }
        }
    }
    0
}
const VT: VTable = VTable {
    query,
    add,
    release,
    count,
    info: info0,
    names,
    invoke,
};
struct Subscription(Obj, u32);
impl Subscription {
    fn new(c: &Obj, mail: Mail, epoch: u64) -> Result<Self> {
        unsafe {
            let bag = c.query(GUID::from_u128(0xb196b284bab4101ab69c00aa00341d07))?;
            let mut cp = null_mut();
            hr(slot::<
                unsafe extern "system" fn(Ptr, *const GUID, *mut Ptr) -> i32,
            >(bag.0, 4)(bag.0, &EVENTS, &mut cp))?;
            ensure!(!cp.is_null());
            let cp = Obj(cp);
            let sink = Box::into_raw(Box::new(Sink {
                table: &VT,
                refs: AtomicU32::new(1),
                mail,
                epoch,
            }));
            let mut cookie = 0;
            let status = slot::<unsafe extern "system" fn(Ptr, *mut Sink, *mut u32) -> i32>(
                cp.0, 5,
            )(cp.0, sink, &mut cookie);
            release(sink);
            hr(status)?;
            Ok(Self(cp, cookie))
        }
    }
}
impl Drop for Subscription {
    fn drop(&mut self) {
        unsafe {
            slot::<unsafe extern "system" fn(Ptr, u32) -> i32>(self.0.0, 6)(self.0.0, self.1);
        }
    }
}
/// Remote size belongs to this control. Replacement starts from the
/// configured dimensions until the new subscription supplies a valid event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DesktopSize {
    #[default]
    Configured,
    Reported(i32, i32),
}
impl DesktopSize {
    pub fn observe(&mut self, x: i32, y: i32) -> bool {
        if !(1..=8192).contains(&x) || !(1..=8192).contains(&y) {
            return false;
        }
        *self = Self::Reported(x, y);
        true
    }
    pub fn current(self, configured: (i32, i32)) -> (i32, i32) {
        match self {
            Self::Configured => configured,
            Self::Reported(x, y) => (x, y),
        }
    }
}
pub struct Rdp {
    pub h: HWND,
    pub c: Obj,
    subscription: Option<Subscription>,
    pub epoch: u64,
    pub abs: bool,
    pub ignore_server_moves: Option<bool>,
    pub desktop: DesktopSize,
}
impl Drop for Rdp {
    fn drop(&mut self) {
        self.subscription.take();
        unsafe {
            DestroyWindow(self.h);
        }
    }
}
impl Rdp {
    pub fn new(parent: HWND, mail: Mail, epoch: u64) -> Result<Self> {
        unsafe {
            static ATL: OnceLock<usize> = OnceLock::new();
            let atl = *ATL.get_or_init(|| {
                LoadLibraryExW(
                    w("atl.dll").as_ptr(),
                    null_mut(),
                    LOAD_LIBRARY_SEARCH_SYSTEM32,
                ) as usize
            }) as HMODULE;
            ensure!(!atl.is_null(), "atl.dll unavailable");
            let init: unsafe extern "system" fn() -> i32 = std::mem::transmute(
                GetProcAddress(atl, s!("AtlAxWinInit")).context("AtlAxWinInit")?,
            );
            let get: unsafe extern "system" fn(HWND, *mut Ptr) -> i32 = std::mem::transmute(
                GetProcAddress(atl, s!("AtlAxGetControl")).context("AtlAxGetControl")?,
            );
            yes(init())?;
            let h = CreateWindowExW(
                0,
                w("AtlAxWin").as_ptr(),
                w("{A0C63C30-F08D-4AB4-907C-34905D770C7D}").as_ptr(),
                WS_CHILD | WS_CLIPSIBLINGS | WS_CLIPCHILDREN,
                0,
                0,
                1280,
                720,
                parent,
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            ensure!(!h.is_null(), "ActiveX: {}", err());
            let r = (|| {
                let mut raw = null_mut();
                hr(get(h, &mut raw))?;
                ensure!(!raw.is_null(), "Remote Desktop ActiveX missing");
                let c = Obj(raw).query(DISP)?;
                let sub = Subscription::new(&c, mail, epoch)?;
                Ok(Self {
                    h,
                    c,
                    subscription: Some(sub),
                    epoch,
                    abs: false,
                    ignore_server_moves: None,
                    desktop: DesktopSize::default(),
                })
            })();
            if r.is_err() {
                DestroyWindow(h);
            }
            r
        }
    }
    pub fn state(&self) -> i32 {
        self.c.get("Connected").map(|v| v.int()).unwrap_or(-1)
    }
    pub fn scale(&self, b: bool) -> Result<()> {
        self.c.obj("AdvancedSettings7")?.set("SmartSizing", b)
    }
    pub fn setup(&mut self, s: &Session, agent: bool) -> Result<(bool, bool)> {
        let c = &self.c;
        c.set("Server", "127.0.0.1")?;
        c.set("DesktopWidth", s.desktop_width)?;
        c.set("DesktopHeight", s.desktop_height)?;
        c.set("ColorDepth", 32)?;
        let sec = c.obj("SecuredSettings2")?;
        sec.set("KeyboardHookMode", s.send_system_shortcuts_to_remote as i32)?;
        sec.set("AudioRedirectionMode", if s.audio_muted { 2 } else { 0 })?;
        let adv = c.obj("AdvancedSettings7")?;
        adv.set("EnableAutoReconnect", false)?;
        adv.set("EnableCredSspSupport", true)?;
        adv.set("EnableWindowsKey", 1)?;
        adv.set(
            "RDPPort",
            numreg(
                r"SYSTEM\CurrentControlSet\Control\Terminal Server\WinStations\RDP-Tcp",
                "PortNumber",
            )
            .filter(|p| (1..=65535).contains(p))
            .unwrap_or(3389) as i32,
        )?;
        adv.set("SmartSizing", s.smart_sizing)?;
        let ext = c.query(GUID::from_u128(0x302d818800524807806a362b628f9ac5))?;
        self.abs = ext.extended("AllowRelativeMouseMode", false).is_ok()
            & adv.set("RelativeMouseMode", false).is_ok();
        let _ = ext.extended("EnableZoom", true);
        let _ = ext.extended(
            "DesktopScaleFactor",
            ((unsafe { GetDpiForWindow(self.h) } * 100 + 48) / 96).clamp(100, 500),
        );
        let _ = ext.extended("DeviceScaleFactor", 100u32);
        let fb = ext.extended("EnableFrameBufferRedirection", true).is_ok();
        let hw = ext.extended("EnableHardwareMode", true).is_ok();
        ext.extended("ConnectToChildSession", true)?;
        // This property is fixed at Connect. Watch mode can change without a
        // reconnect. Camera deltas travel to the child over our input pipe.
        self.ignore_server_moves = match ext
            .extended(IGNORE_SERVER_MOVES, true)
            .and_then(|()| ext.extended_bool(IGNORE_SERVER_MOVES))
        {
            Ok(true) => Some(true),
            Ok(false) => {
                log(format!(
                    "{IGNORE_SERVER_MOVES} 读回关闭，分身可能移动主桌面光标。"
                ));
                Some(false)
            }
            Err(e) => {
                // Older controls may lack this setting. Keep the session usable.
                log(format!("无法确认分身光标隔离，继续连接：{e:#}"));
                None
            }
        };
        if agent {
            let a = c.query(GUID::from_u128(0x4f6996d5d7b1412cb0ff063718566907))?;
            unsafe {
                let mut b = -1i16;
                hr(slot::<unsafe extern "system" fn(Ptr, i16) -> i32>(a.0, 63)(
                    a.0, 0,
                ))?;
                hr(slot::<unsafe extern "system" fn(Ptr, *mut i16) -> i32>(
                    a.0, 64,
                )(a.0, &mut b))?;
                ensure!(b == 0, "Cannot suppress credential prompts")
            }
        }
        Ok((fb, hw))
    }
    pub fn connect(&self) -> Result<()> {
        self.c.call("Connect", &mut [])?;
        Ok(())
    }
    pub fn disconnect(&self) {
        if self.state() > 0 {
            let _ = self.c.call("Disconnect", &mut []);
        }
    }
    pub fn shortcut(&self, tab: bool) -> Result<()> {
        let c = self
            .c
            .query(GUID::from_u128(0x2f079c4c87b24afd97ab20cdb43038ae))
            .context("查询 IMsRdpClientNonScriptable 接口")?;
        let code = if tab { 0xf } else { 0x20 };
        let scan = [0x15bi32, code, code, 0x15b];
        let up = [0i16, 0, -1, -1];
        unsafe {
            crate::com::clear_error();
            crate::com::detailed(
                slot::<unsafe extern "system" fn(Ptr, i32, *const i16, *const i32) -> i32>(c.0, 14)(
                    c.0,
                    4,
                    up.as_ptr(),
                    scan.as_ptr(),
                ),
                Default::default(),
            )
            .context("RDP 控件 SendKeys")
        }
    }
    pub fn input(&self) -> HWND {
        unsafe {
            unsafe extern "system" fn find(h: HWND, l: isize) -> i32 {
                let mut title = [0u16; 64];
                GetWindowTextW(h, title.as_mut_ptr(), 64);
                if un(&title) == "Input Capture Window" {
                    *(l as *mut HWND) = h;
                    return 0;
                }
                1
            }
            let mut v: HWND = null_mut();
            EnumChildWindows(self.h, Some(find), &mut v as *mut _ as isize);
            if v.is_null() { self.h } else { v }
        }
    }
    pub fn focus(&self) -> bool {
        unsafe {
            let h = self.input();
            SetFocus(h);
            let f = GetFocus();
            f == h || IsChild(h, f) != 0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn desktop_reports_override_only_the_current_control_and_ignore_invalid_sizes() {
        let fallback = (1280, 720);
        let mut size = DesktopSize::default();
        assert_eq!(size.current(fallback), fallback);
        assert!(size.observe(8192, 1));
        assert!(!size.observe(0, 1080));
        assert!(!size.observe(1024, 8193));
        assert_eq!(size.current(fallback), (8192, 1));
        assert_eq!(DesktopSize::default().current(fallback), fallback);
    }
}
