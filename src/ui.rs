#![allow(unsafe_op_in_unsafe_fn)]
use crate::{
    agent::cursor,
    common::*,
    settings::{Settings, tr},
};
use std::cell::RefCell;
use windows_sys::Win32::{
    Graphics::Dwm::*,
    System::{DataExchange::*, Memory::*, SystemServices::SS_NOPREFIX},
    UI::{Controls::Dialogs::*, Shell::*},
};
pub const ACTION: u32 = WM_APP + 4;
pub const TRAY: u32 = WM_APP + 5;
pub const LAYOUT: u32 = WM_APP + 6;
pub const TIMER: u32 = WM_APP + 7;
pub const NOTICE: u32 = WM_APP + 8;
pub const CLOSE: u32 = 100;
pub const MAX: u32 = 101;
pub const PIN: u32 = 102;
pub const SMALL: u32 = 103;
pub const TOP: u32 = 104;
pub const HIDE: u32 = 105;
pub const WATCH: u32 = 106;
pub const MUTE: u32 = 107;
pub const START: u32 = 108;
pub const MENU: u32 = 109;
pub const SHOW: u32 = 110;
pub const MIN: u32 = 111;
pub const TASK: u32 = 112;
pub const SET: u32 = 113;

pub const DESK: u32 = 115;
pub const LAUNCH: u32 = 116;
pub const RES: u32 = 117;
pub const REL: u32 = 118;
pub const KEYS: u32 = 119;
pub const AUTO: u32 = 120;
pub const ADMIN: u32 = 121;
pub const ARGS: u32 = 122;
pub const DIAG: u32 = 123;
pub const DISABLE: u32 = 124;
pub const COPY: u32 = 125;
pub const FILES: u32 = 126;
pub const LOGS: u32 = 127;
pub const SMART: u32 = 128;
pub const FEED: u32 = 129;
pub const RECHECK: u32 = 130;
pub const QUICK: u32 = 131;
pub const LAST_ISSUE: u32 = 132;
pub const DROP_EXE: u32 = 133;
pub const QUICK_ADMIN: u32 = 134;
pub const GAME_STATUS: u32 = 135;
pub const TOGGLE_FPS: u32 = 136;
pub const SHOW_FPS: u32 = 137;

pub const RESOLUTIONS: [(i32, i32); 4] = [(1280, 720), (1600, 900), (1920, 1080), (2560, 1440)];
const CLASS: &str = "DesktopTwin.Rust";
const BAR: &str = "DesktopTwin.Tools";
#[derive(Copy, Clone)]
struct Layout {
    h: HWND,
    bar: HWND,
    view: HWND,
    full: bool,
    show: bool,
    size: (i32, i32),
}
thread_local! {
    static PAINT:RefCell<Visual>=RefCell::new(Visual::default());
    // DefWindowProc runs its own loop while moving a maximized window. It can
    // dispatch posted messages before the outer application loop regains control.
    static LAYOUT_STATE:std::cell::Cell<Option<Layout>>=const {std::cell::Cell::new(None)};
    static DROPPED:RefCell<Option<String>>=const {RefCell::new(None)};
}
pub fn take_drop() -> Option<String> {
    DROPPED.with_borrow_mut(Option::take)
}
fn resize_now(h: HWND) {
    if let Some(p) = LAYOUT_STATE.get().filter(|p| p.h == h) {
        position_children(p);
    }
}
#[derive(Default)]
struct Visual {
    status: String,
    rate: String,
    show_fps: bool,
    ready: bool,
    live: bool,
    actions: Vec<(u32, String, bool)>,
    hits: Vec<(RECT, u32)>,
    start: RECT,
    copy: RECT,
    detail: String,
    note: String,
    hover: u32,
}
pub fn dpi(h: HWND, n: i32) -> i32 {
    unsafe { (GetDpiForWindow(h) as i32 * n + 48) / 96 }
}
fn rect4(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}
unsafe fn fill(dc: HDC, r: &RECT, color: u32) {
    let b = CreateSolidBrush(color);
    FillRect(dc, r, b);
    DeleteObject(b);
}
unsafe fn round(dc: HDC, r: &RECT, c: u32, k: i32) {
    let b = CreateSolidBrush(c);
    let old = SelectObject(dc, b);
    let pen = SelectObject(dc, GetStockObject(NULL_PEN));
    RoundRect(dc, r.left, r.top, r.right, r.bottom, k, k);
    SelectObject(dc, pen);
    SelectObject(dc, old);
    DeleteObject(b);
}
unsafe fn txt(dc: HDC, s: &str, sz: i32, weight: i32, color: u32, mut r: RECT, align: u32) {
    let f = CreateFontW(
        -sz,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        1,
        0,
        0,
        5,
        0,
        w("Microsoft YaHei UI").as_ptr(),
    );
    let prev = SelectObject(dc, f);
    SetTextColor(dc, color);
    SetBkMode(dc, TRANSPARENT as _);
    DrawTextW(
        dc,
        w(s).as_ptr(),
        -1,
        &mut r,
        DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS | align,
    );
    SelectObject(dc, prev);
    DeleteObject(f);
}
unsafe fn paint(h: HWND, bar: bool) {
    let mut ps = zeroed();
    let raw = BeginPaint(h, &mut ps);
    let (width, height) = client(h);
    if width < 1 || height < 1 {
        EndPaint(h, &ps);
        return;
    }
    let dc = CreateCompatibleDC(raw);
    let bitmap = CreateCompatibleBitmap(raw, width, height);
    let old = SelectObject(dc, bitmap);
    let dp = |v| dpi(h, v);
    let full = rect4(0, 0, width, height);
    PAINT.with_borrow_mut(|v| {
        if bar {
            fill(dc, &full, 0x251d18);
            v.hits.clear();
            let mut right = width - dp(10);
            let left = if v.show_fps { dp(145) } else { dp(28) };
            for (cmd, label, on) in &v.actions {
                let bw = dp(20
                    + label
                        .chars()
                        .map(|c| if c.is_ascii() { 8 } else { 14 })
                        .sum::<i32>())
                .clamp(dp(42), dp(156));
                if right - bw < left && *cmd != MENU {
                    continue;
                }
                let r = rect4(right - bw, dp(8), bw, height - dp(16));
                let hover = v.hover == *cmd;
                if hover || *on || *cmd == MENU {
                    round(
                        dc,
                        &r,
                        if *cmd == MENU {
                            0xd3d067
                        } else if hover {
                            0x514339
                        } else {
                            0x413831
                        },
                        dp(12),
                    )
                }
                txt(
                    dc,
                    label,
                    dp(13),
                    500,
                    if *cmd == MENU {
                        0x231711
                    } else if *on {
                        0xd3d067
                    } else {
                        0xeeeae2
                    },
                    r,
                    DT_CENTER,
                );
                v.hits.push((r, *cmd));
                right -= bw + dp(4)
            }
            if v.show_fps {
                let badge = rect4(dp(10), dp(8), dp(126), height - dp(16));
                round(
                    dc,
                    &badge,
                    if v.hover == SHOW_FPS {
                        0x514339
                    } else {
                        0x403429
                    },
                    dp(12),
                );
                txt(
                    dc,
                    if v.rate.is_empty() {
                        "RDP … FPS"
                    } else {
                        &v.rate
                    },
                    dp(13),
                    600,
                    0xd3d067,
                    badge,
                    DT_CENTER,
                );
                v.hits.push((badge, SHOW_FPS));
                if right > left + dp(50) {
                    txt(
                        dc,
                        &v.status,
                        dp(13),
                        500,
                        0xd9cfc7,
                        rect4(left, 0, right - left - dp(8), height),
                        DT_LEFT,
                    )
                }
            } else if right > dp(48) {
                let dot = rect4(dp(17), height / 2 - dp(4), dp(8), dp(8));
                round(dc, &dot, if v.live { 0xbdda64 } else { 0x8e8177 }, dp(8));
                txt(
                    dc,
                    &v.status,
                    dp(13),
                    500,
                    0xd9cfc7,
                    rect4(dp(35), 0, right - dp(42), height),
                    DT_LEFT,
                )
            }
            fill(dc, &rect4(0, height - 1, width, 1), 0x392e26);
        } else if v.live {
            fill(dc, &full, 0)
        } else {
            fill(dc, &full, 0x19120e);
            let mid = width / 2;
            let spacious = height >= dp(480);
            let y = (height + dp(50)) / 2;
            let center = |dy, ht| rect4(dp(16), y + dp(dy), width - dp(32), dp(ht));
            if spacious {
                let ico = LoadImageW(
                    GetModuleHandleW(null()),
                    1 as _,
                    IMAGE_ICON,
                    dp(60),
                    dp(60),
                    LR_SHARED,
                );
                DrawIconEx(
                    dc,
                    mid - dp(30),
                    y - dp(164),
                    ico,
                    dp(60),
                    dp(60),
                    0,
                    null_mut(),
                    DI_NORMAL,
                );
            }
            let title_top = if spacious { -88 } else { -72 };
            txt(
                dc,
                &v.status,
                dp(if v.status.chars().count() > 20 {
                    16
                } else {
                    24
                }),
                650,
                0xf8f5ee,
                center(title_top, 36),
                DT_CENTER,
            );
            if spacious && width >= dp(610) {
                txt(
                    dc,
                    &v.note,
                    dp(13),
                    400,
                    0xbfb4a8,
                    center(-46, 25),
                    DT_CENTER,
                );
            }
            let info_width = dp(432).min(width - dp(36));
            let info = rect4(
                mid - info_width / 2,
                y + dp(if spacious { -3 } else { -28 }),
                info_width,
                dp(40),
            );
            round(dc, &info, 0x29211b, dp(14));
            txt(dc, &v.detail, dp(13), 400, 0xded1c2, info, DT_CENTER);
            let start_y = y + dp(if spacious { 61 } else { 25 });
            let bx = if v.ready { mid - dp(166) } else { mid - dp(86) };
            v.start = rect4(bx, start_y, dp(172), dp(42));
            v.copy = RECT::default();
            round(
                dc,
                &v.start,
                if v.ready {
                    if v.hover == START { 0xebe981 } else { 0xd3d067 }
                } else {
                    0x504740
                },
                dp(15),
            );
            txt(
                dc,
                &if v.ready {
                    tr("Startup.Connect")
                } else {
                    tr("Main.Status.Connecting")
                },
                dp(15),
                650,
                if v.ready { 0x281e0d } else { 0xeeeae2 },
                v.start,
                DT_CENTER,
            );
            if v.ready {
                v.copy = rect4(mid + dp(18), start_y, dp(148), dp(42));
                round(
                    dc,
                    &v.copy,
                    if v.hover == COPY { 0x493a31 } else { 0x302721 },
                    dp(15),
                );
                txt(
                    dc,
                    &tr("Startup.CopyDiagnostics"),
                    dp(14),
                    500,
                    0xf1e4d8,
                    v.copy,
                    DT_CENTER,
                )
            }
            if height >= dp(555) && width >= dp(605) {
                txt(
                    dc,
                    &tr("Startup.Hint.FirstLogin"),
                    dp(12),
                    400,
                    0xae9e91,
                    center(127, 24),
                    DT_CENTER,
                )
            }
            if height > dp(340) {
                txt(
                    dc,
                    &tr("Startup.Hint.Close"),
                    dp(12),
                    400,
                    0xafa297,
                    rect4(dp(12), height - dp(41), width - dp(24), dp(30)),
                    DT_CENTER,
                )
            }
        }
    });
    BitBlt(raw, 0, 0, width, height, dc, 0, 0, SRCCOPY);
    SelectObject(dc, old);
    DeleteObject(bitmap);
    DeleteDC(dc);
    EndPaint(h, &ps);
}
#[cfg(test)]
pub fn assert_launch_buttons(bar: HWND) {
    let (w, h) = client(bar);
    PAINT.with_borrow(|v| {
        for cmd in [MENU, QUICK, SHOW_FPS] {
            let r = &v
                .hits
                .iter()
                .find(|(_, id)| *id == cmd)
                .expect("action missing")
                .0;
            assert!(r.left >= 0 && r.right <= w && r.top >= 0 && r.bottom <= h);
        }
    });
}
fn hit(bar: bool, p: POINT) -> u32 {
    PAINT.with_borrow(|v| unsafe {
        if bar {
            v.hits
                .iter()
                .find(|(r, _)| PtInRect(r, p) != 0)
                .map_or(0, |x| x.1)
        } else if !v.live && v.ready && PtInRect(&v.copy, p) != 0 {
            COPY
        } else if !v.live && v.ready && PtInRect(&v.start, p) != 0 {
            START
        } else {
            0
        }
    })
}
pub fn update_rate(bar: HWND, rate: String) {
    PAINT.with_borrow_mut(|v| {
        if v.rate != rate {
            v.rate = rate;
            let r = rect4(0, 0, dpi(bar, 144), dpi(bar, 50));
            unsafe {
                InvalidateRect(bar, &r, 0);
            }
        }
    })
}
fn toolbar_actions(s: &Settings, live: bool, full: bool) -> Vec<(u32, String, bool)> {
    let a = &s.session;
    let mut items = vec![(MENU, tr("Main.ControlCenter"), false)];
    if live && !a.watch_mode {
        items.push((QUICK, tr("Main.QuickOpen"), false));
    }
    if full {
        items.extend([
            (MAX, tr("Fullscreen.Restore"), false),
            (
                PIN,
                if s.window.fullscreen_bar_pinned {
                    "◆"
                } else {
                    "◇"
                }
                .to_owned(),
                s.window.fullscreen_bar_pinned,
            ),
            (MIN, "−".into(), false),
        ])
    } else {
        items.push((HIDE, tr("Main.Hide"), false));
        items.push((
            SMALL,
            tr(if s.window.small_window_mode {
                "Main.SmallWindow.Restore"
            } else {
                "Main.SmallWindow.Enable"
            }),
            s.window.small_window_mode,
        ))
    }
    items.extend([
        (
            TOP,
            tr(if a.topmost {
                "Main.Topmost.Off"
            } else {
                "Main.Topmost.On"
            }),
            a.topmost,
        ),
        (
            MUTE,
            tr(if a.audio_muted {
                "Main.Audio.Unmute"
            } else {
                "Main.Audio.Mute"
            })
            .split(['，', ',', '；', ';'])
            .next()
            .unwrap_or_default()
            .to_owned(),
            a.audio_muted,
        ),
        (
            WATCH,
            tr(if a.watch_mode {
                "Main.WatchMode.Watch"
            } else {
                "Main.WatchMode.Control"
            }),
            a.watch_mode,
        ),
    ]);
    if live && !a.watch_mode {
        items.push((TASK, tr("Main.SwitchWindow"), false));
    }
    items
}
pub fn update(
    h: HWND,
    bar: HWND,
    s: &Settings,
    live: bool,
    ready: bool,
    full: bool,
    status: String,
) {
    let items = toolbar_actions(s, live, full);
    PAINT.with_borrow_mut(|v| {
        v.status = status;
        v.show_fps = live && !s.window.hide_live_fps;
        if !v.show_fps {
            v.rate.clear();
        }
        if !live {
            let child_id = child().ok().flatten();
            let feature = match enabled() {
                Ok(true) => "已启用",
                Ok(false) => "未启用",
                Err(_) => "未知",
            };
            let item = child_id.map_or_else(
                || tr("Main.Session.None"),
                |id| tr("Main.Session.Number").replace("{0}", &id.to_string()),
            );
            let rdp = if ready {
                "Main.Rdp.NotConnected"
            } else {
                "Main.Rdp.Connecting"
            };
            v.detail = format!(
                "{}    ·    {}    ·    Child Sessions {}",
                tr(rdp),
                item,
                feature
            );
            v.note = tr(if !ready {
                "Main.Status.Connecting.Description"
            } else if child_id.is_some() {
                "Main.Status.Started.Description"
            } else {
                "Main.Status.Description"
            });
            if ready && (v.status.is_empty() || v.status == tr("Main.Status.NotStarted")) {
                v.status = tr(if child_id.is_some() {
                    "Main.Status.Started"
                } else {
                    "Main.Status.NotStarted"
                });
            }
        }
        v.actions = items;
        v.live = live;
        v.ready = ready
    });
    unsafe {
        InvalidateRect(h, null(), 0);
        InvalidateRect(bar, null(), 0);
    }
}
unsafe extern "system" fn proc_(h: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    let parent = GetParent(h);
    let bar = !parent.is_null();
    let dest = if bar { parent } else { h };
    match msg {
        WM_PAINT => paint(h, bar),
        WM_ERASEBKGND => return 1,
        WM_GETMINMAXINFO if !bar => {
            let mi = &mut *(lp as *mut MINMAXINFO);
            mi.ptMinTrackSize = POINT {
                x: dpi(h, 480),
                y: dpi(h, 300),
            }
        }
        WM_MOUSEMOVE | WM_LBUTTONUP => {
            let at = POINT {
                x: lp as i16 as _,
                y: (lp >> 16) as i16 as _,
            };
            let hit = hit(bar, at);
            if hit > 0 {
                SetCursor(LoadCursorW(null_mut(), IDC_HAND));
            }
            if msg == WM_LBUTTONUP {
                if hit != 0 {
                    PostMessageW(dest, ACTION, hit as _, 0);
                }
            } else {
                PAINT.with_borrow_mut(|v| {
                    if v.hover != hit {
                        v.hover = hit;
                        InvalidateRect(h, null(), 0);
                    }
                })
            }
        }
        WM_RBUTTONUP => {
            PostMessageW(dest, ACTION, MENU as _, 0);
        }
        WM_SIZE if !bar => {
            if wp != SIZE_MINIMIZED as usize {
                resize_now(h);
            }
        }
        WM_EXITSIZEMOVE if !bar => {
            resize_now(h);
            PostMessageW(h, LAYOUT, 0, 0);
            SetTimer(h, 8, 380, None);
        }
        WM_MOVE if !bar => {
            SetTimer(h, 8, 380, None);
        }
        WM_DROPFILES => {
            let drop = wp as HDROP;
            let mut path = [0u16; 32768];
            let count = DragQueryFileW(drop, u32::MAX, null_mut(), 0);
            if count == 1 && DragQueryFileW(drop, 0, path.as_mut_ptr(), path.len() as _) > 0 {
                DROPPED.with_borrow_mut(|p| *p = Some(un(&path)));
                PostMessageW(dest, ACTION, DROP_EXE as _, 0);
            }
            DragFinish(drop);
        }
        WM_DPICHANGED if !bar => {
            let r = *(lp as *const RECT);
            position(h, r);
            PostMessageW(h, LAYOUT, 1, 0);
        }
        WM_MOVING if !bar => {
            let proposed = &mut *(lp as *mut RECT);
            let landed = fit(*proposed);
            if proposed.top < landed.top
                || proposed.top - landed.top > proposed.bottom - proposed.top - 30
                || (proposed.left - landed.left).abs() > proposed.right - proposed.left - 90
            {
                *proposed = landed;
            }
            return 1;
        }
        WM_DISPLAYCHANGE if !bar => {
            PostMessageW(h, LAYOUT, 1, 0);
        }
        WM_ACTIVATE if !bar => {
            PostMessageW(h, NOTICE, wp & 65535, 0);
        }
        WM_CLOSE => {
            PostMessageW(dest, ACTION, CLOSE as _, 0);
        }
        WM_SYSCOMMAND if wp & 0xfff0 == SC_MAXIMIZE as usize => {
            PostMessageW(dest, ACTION, MAX as _, 0);
        }
        WM_DESTROY if !bar => {
            LAYOUT_STATE.set(None);
            PostQuitMessage(0);
        }
        WM_TIMER if !bar => {
            KillTimer(h, wp);
            PostMessageW(h, TIMER, wp, 0);
        }
        TRAY => {
            if lp as u32 == WM_RBUTTONUP {
                PostMessageW(h, ACTION, MENU as _, 1);
            } else if lp as u32 == WM_LBUTTONUP {
                PostMessageW(h, ACTION, SHOW as _, 0);
            }
        }
        _ => return DefWindowProcW(h, msg, wp, lp),
    }
    0
}
pub fn create() -> Result<(HWND, HWND)> {
    unsafe {
        let module = GetModuleHandleW(null());
        let icon = LoadIconW(module, 1 as _);
        for name in [CLASS, BAR] {
            let cls = w(name);
            let wc = WNDCLASSW {
                lpfnWndProc: Some(proc_),
                hInstance: module,
                hIcon: icon,
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                lpszClassName: cls.as_ptr(),
                style: CS_HREDRAW | CS_VREDRAW,
                ..Default::default()
            };
            RegisterClassW(&wc);
        }
        let h = CreateWindowExW(
            0,
            w(CLASS).as_ptr(),
            w(format!("{}  ·  DesktopTwin", tr("Main.Title"))).as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1280,
            810,
            null_mut(),
            null_mut(),
            module,
            null(),
        );
        ensure!(!h.is_null(), "CreateWindow {}", err());
        let dark = 1i32;
        DwmSetWindowAttribute(h, 20, (&dark as *const i32).cast(), 4);
        let b = CreateWindowExW(
            0,
            w(BAR).as_ptr(),
            null(),
            WS_VISIBLE | WS_CHILD | WS_CLIPSIBLINGS,
            0,
            0,
            1280,
            dpi(h, 50),
            h,
            null_mut(),
            module,
            null(),
        );
        ensure!(!b.is_null());
        DragAcceptFiles(h, 1);
        DragAcceptFiles(b, 1);
        Ok((h, b))
    }
}
pub fn tray(h: HWND, op: u32) {
    unsafe {
        let mut d = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as _,
            hWnd: h,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: TRAY,
            hIcon: LoadIconW(GetModuleHandleW(null()), 1 as _),
            ..Default::default()
        };
        let title = w(format!("DesktopTwin · {}", tr("Main.Title")));
        for (x, y) in d.szTip.iter_mut().take(127).zip(title) {
            *x = y;
        }
        Shell_NotifyIconW(op, &d);
    }
}
pub fn monitor(h: HWND, full: bool) -> RECT {
    unsafe {
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as _,
            ..Default::default()
        };
        GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi);
        if full { mi.rcMonitor } else { mi.rcWork }
    }
}
pub fn position(h: HWND, r: RECT) {
    unsafe {
        SetWindowPos(
            h,
            null_mut(),
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}
pub fn fit(mut r: RECT) -> RECT {
    unsafe {
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as _,
            ..Default::default()
        };
        GetMonitorInfoW(MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST), &mut mi);
        let a = mi.rcWork;
        let x = (r.right - r.left).min(a.right - a.left);
        let y = (r.bottom - r.top).min(a.bottom - a.top);
        r.left = r.left.clamp(a.left, a.right - x);
        r.top = r.top.clamp(a.top, a.bottom - y);
        rect4(r.left, r.top, x, y)
    }
}
pub fn reset(h: HWND, s: &Settings) {
    let small = s.window.small_window_mode;
    let p = if small {
        &s.window.small_position
    } else {
        &s.window.normal_position
    };
    let a = monitor(h, false);
    let width = dpi(h, if small { 750 } else { 1280 });
    let height = (width * 9 / 16) + dpi(h, 88);
    let (x, y) = p.as_ref().map(|p| (p.left, p.top)).unwrap_or((
        (a.left + a.right - width) / 2,
        (a.top + a.bottom - height) / 2,
    ));
    position(h, fit(rect4(x, y, width, height)))
}
pub fn aspect(wi: i32, he: i32, (x, y): (i32, i32)) -> (i32, i32, i32, i32) {
    if wi <= 0 || he <= 0 {
        return (0, 0, 0, 0);
    }
    let dst = (wi * y / x).min(he);
    let width = if dst == he { (he * x / y).min(wi) } else { wi };
    ((wi - width) / 2, (he - dst) / 2, width, dst)
}
pub fn place(h: HWND, bar: HWND, view: HWND, full: bool, show: bool, sz: (i32, i32)) {
    let layout = Layout {
        h,
        bar,
        view,
        full,
        show,
        size: sz,
    };
    LAYOUT_STATE.set(Some(layout));
    position_children(layout)
}
fn position_children(
    Layout {
        h,
        bar,
        view,
        full,
        show,
        size: sz,
    }: Layout,
) {
    unsafe {
        let (wi, he) = client(h);
        if wi < 1 || he < 1 {
            return;
        }
        let bh = dpi(h, 50);
        let offset = if full { 0 } else { bh };
        let (x, y, width, height) = aspect(wi, he - offset, sz);
        SetWindowPos(
            view,
            HWND_BOTTOM,
            x,
            y + offset,
            width,
            height,
            SWP_NOACTIVATE,
        );
        SetWindowPos(
            bar,
            HWND_TOP,
            0,
            0,
            wi,
            bh,
            SWP_NOACTIVATE
                | if !full || show {
                    SWP_SHOWWINDOW
                } else {
                    SWP_HIDEWINDOW
                },
        );
    }
}
pub fn choose(h: HWND) -> Option<PathBuf> {
    unsafe {
        let mut path = [0u16; 32768];
        let filter = w("Windows (*.exe)\0*.exe\0");
        let title = w(tr("Dialog.SelectProgram.Title"));
        let mut o = OPENFILENAMEW {
            lStructSize: size_of::<OPENFILENAMEW>() as _,
            hwndOwner: h,
            lpstrFile: path.as_mut_ptr(),
            nMaxFile: path.len() as _,
            lpstrTitle: title.as_ptr(),
            lpstrFilter: filter.as_ptr(),
            Flags: OFN_PATHMUSTEXIST | OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR | OFN_DONTADDTORECENT,
            ..Default::default()
        };
        (GetOpenFileNameW(&mut o) != 0).then(|| PathBuf::from(un(&path)))
    }
}
pub fn clipboard(h: HWND, s: &str) -> Result<()> {
    unsafe {
        let s = w(s);
        let n = s.len() * 2;
        let a = GlobalAlloc(GMEM_MOVEABLE, n);
        ensure!(!a.is_null());
        let p = GlobalLock(a);
        if p.is_null() {
            GlobalFree(a);
            bail!("GlobalLock")
        }
        std::ptr::copy_nonoverlapping(s.as_ptr(), p.cast(), s.len());
        GlobalUnlock(a);
        if OpenClipboard(h) == 0 {
            GlobalFree(a);
            return Err(err());
        }
        EmptyClipboard();
        let r = SetClipboardData(13, a);
        CloseClipboard();
        if r.is_null() {
            GlobalFree(a);
            bail!("Copy failed")
        }
        Ok(())
    }
}
pub fn open(h: HWND, s: &str) {
    unsafe {
        ShellExecuteW(
            h,
            w("open").as_ptr(),
            w(s).as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        );
    }
}

pub fn menu(h: HWND, bar: HWND, s: &Settings, from_tray: bool, live: bool, full: bool) -> u32 {
    unsafe {
        let m = CreatePopupMenu();
        let a = &s.session;
        let l = &s.launch;
        let wi = &s.window;
        fn add(m: HMENU, id: u32, k: &str, on: bool) {
            let text = tr(k);
            unsafe {
                AppendMenuW(
                    m,
                    if on { MF_CHECKED } else { 0 },
                    id as _,
                    w(text.replace('&', "&&")).as_ptr(),
                );
            }
        }
        fn sub(m: HMENU, k: &str) -> HMENU {
            unsafe {
                let mm = CreatePopupMenu();
                AppendMenuW(m, MF_POPUP, mm as _, w(tr(k)).as_ptr());
                mm
            }
        }
        fn sep(m: HMENU) {
            unsafe {
                AppendMenuW(m, MF_SEPARATOR, 0, null());
            }
        }
        if from_tray {
            add(m, SHOW, "Tray.Show", false)
        }
        if !live {
            add(m, START, "Startup.Connect", false)
        }
        add(
            m,
            MAX,
            if full {
                "Fullscreen.Restore"
            } else {
                "Tray.Fullscreen"
            },
            false,
        );
        add(m, HIDE, "Tray.Hide", false);
        sep(m);
        let can_control = live && !a.watch_mode;
        if can_control {
            add(m, QUICK, "Main.QuickOpen", false);
            add(m, QUICK_ADMIN, "Menu.QuickOpenAdmin", false);
        }
        add(m, SET, "Menu.SelectTarget", false);
        if let Some(file) = &l.target_path {
            if can_control {
                add(
                    m,
                    LAUNCH,
                    if l.run_as_administrator {
                        "Menu.LaunchElevated"
                    } else {
                        "Menu.LaunchTarget"
                    },
                    false,
                );
            }
            let label = format!("{}   {}", file, l.target_arguments);
            AppendMenuW(m, MF_GRAYED, 0, w(label.replace('&', "&&")).as_ptr());
            add(m, ARGS, "启动参数…", false)
        }
        if !l.recent_targets.is_empty() {
            let targets = sub(m, "最近使用");
            for (i, p) in l.recent_targets.iter().enumerate() {
                add(
                    targets,
                    200 + i as u32,
                    p,
                    l.target_path.as_ref() == Some(p),
                )
            }
        }
        add(m, ADMIN, "Menu.RunAsAdmin", l.run_as_administrator);
        add(
            m,
            AUTO,
            if l.run_as_administrator {
                "Menu.AutoLaunchElevated"
            } else {
                "Menu.AutoLaunch"
            },
            l.auto_launch_on_connect,
        );
        sep(m);
        let rs = sub(m, "Menu.Resolution");
        for (i, &(x, y)) in RESOLUTIONS.iter().enumerate() {
            add(
                rs,
                210 + i as u32,
                &format!("{x} × {y}"),
                a.size() == (x, y),
            )
        }
        add(
            rs,
            RES,
            "Menu.Resolution.Custom",
            !RESOLUTIONS.contains(&a.size()),
        );
        add(m, TOGGLE_FPS, "显示 RDP 帧率", !wi.hide_live_fps);
        if live && !wi.hide_live_fps {
            add(m, SHOW_FPS, "最近的帧率统计…", false);
        }
        add(m, SMART, "Menu.Adaptive", a.smart_sizing);
        add(m, REL, "Menu.RelativeMouseMode", a.relative_mouse_mode);
        let mm = sub(m, "Menu.Window");
        add(mm, SMALL, "Main.SmallWindow.Enable", wi.small_window_mode);
        add(mm, TOP, "Main.Topmost.On", a.topmost);
        add(mm, MUTE, "Main.Audio.Mute", a.audio_muted);
        add(mm, WATCH, "Main.WatchMode.Watch", a.watch_mode);
        add(mm, PIN, "固定全屏工具栏", wi.fullscreen_bar_pinned);
        let keys = sub(m, "Menu.Shortcuts");
        add(
            keys,
            KEYS,
            "Menu.SendSystemShortcuts",
            a.send_system_shortcuts_to_remote,
        );
        if can_control {
            add(keys, DESK, "Menu.SendWinD", false);
            add(keys, TASK, "Menu.SendWinTab", false);
        }
        sep(m);
        let diag = sub(m, "Menu.Diagnostics");
        add(diag, LAST_ISSUE, "Menu.LastIssue", false);
        if live {
            add(diag, GAME_STATUS, "原神与 BetterGI 权限检查", false);
        }
        add(diag, DIAG, "Menu.Diagnostics.Open", false);
        add(diag, RECHECK, "Diag.Button.Recheck", false);
        add(diag, COPY, "Menu.Diagnostics.CopyEnv", false);
        add(diag, LOGS, "Menu.Diagnostics.Logs", false);
        add(diag, FILES, "Menu.Diagnostics.Settings", false);
        add(diag, FEED, "Diag.Button.Feedback", false);
        sep(diag);
        add(
            diag,
            DISABLE,
            "Menu.Diagnostics.DisableChildSessions",
            false,
        );
        add(m, CLOSE, "Tray.Exit", false);
        SetForegroundWindow(h);
        let p = cursor();
        let r = rect(bar);
        let (x, y) = if from_tray {
            (p.x, p.y)
        } else {
            (r.right - dpi(h, 10), r.bottom)
        };
        let res = TrackPopupMenu(
            m,
            TPM_RETURNCMD | TPM_RIGHTALIGN | TPM_RIGHTBUTTON,
            x,
            y,
            0,
            h,
            null(),
        );
        DestroyMenu(m);
        res as u32
    }
}
unsafe extern "system" fn dlg(h: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    match msg {
        WM_CLOSE => {
            PostMessageW(h, ACTION, 2, 0);
            0
        }
        WM_COMMAND if wp & 65535 <= 9 => {
            PostMessageW(h, ACTION, wp & 65535, 0);
            0
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}
pub fn prompt(
    owner: HWND,
    caption: &str,
    text: &str,
    initial: &str,
    report: bool,
    actions: &[&str],
) -> (u32, String) {
    unsafe {
        let module = GetModuleHandleW(null());
        let cls = w("DesktopTwin.Prompt");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(dlg),
            hInstance: module,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: (COLOR_BTNFACE + 1) as _,
            lpszClassName: cls.as_ptr(),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let dp = |n| dpi(owner, n);
        let size = if report { (760, 570) } else { (525, 202) };
        let a = monitor(owner, false);
        let width = dp(size.0).min(a.right - a.left);
        let height = dp(size.1).min(a.bottom - a.top);
        let win = CreateWindowExW(
            WS_EX_DLGMODALFRAME,
            cls.as_ptr(),
            w(caption).as_ptr(),
            WS_POPUP | WS_CAPTION | WS_SYSMENU,
            (a.left + a.right - width) / 2,
            (a.top + a.bottom - height) / 2,
            width,
            height,
            owner,
            null_mut(),
            module,
            null(),
        );
        if win.is_null() {
            return (2, String::new());
        }
        let font = CreateFontW(
            -dp(14),
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            w("Microsoft YaHei UI").as_ptr(),
        );
        let make = |id: usize, cls: &str, s: &str, style: u32, r: RECT| {
            let c = CreateWindowExW(
                0,
                w(cls).as_ptr(),
                w(s).as_ptr(),
                WS_CHILD | WS_VISIBLE | style,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                win,
                id as _,
                module,
                null(),
            );
            SendMessageW(c, WM_SETFONT, font as _, 1);
            c
        };
        let (cw, ch) = client(win);
        make(
            11,
            "STATIC",
            text,
            SS_NOPREFIX as u32,
            rect4(dp(17), dp(12), cw - dp(34), dp(24)),
        );
        let edit = make(
            10,
            "EDIT",
            initial,
            WS_TABSTOP
                | WS_BORDER
                | if report {
                    WS_VSCROLL | ES_MULTILINE as u32 | ES_READONLY as u32 | ES_AUTOVSCROLL as u32
                } else {
                    ES_AUTOHSCROLL as u32
                },
            rect4(dp(17), dp(43), cw - dp(34), ch - dp(108)),
        );
        for (i, label) in actions.iter().enumerate() {
            make(
                if i == 0 { 1 } else { 2 + i },
                "BUTTON",
                label,
                WS_TABSTOP | if i == 0 { BS_DEFPUSHBUTTON as u32 } else { 0 },
                rect4(dp(17 + 114 * i as i32), ch - dp(49), dp(108), dp(33)),
            );
        }
        make(
            2,
            "BUTTON",
            &tr(if report {
                "Common.Close"
            } else {
                "Common.Cancel"
            }),
            WS_TABSTOP,
            rect4(cw - dp(115), ch - dp(49), dp(98), dp(33)),
        );
        EnableWindow(owner, 0);
        ShowWindow(win, SW_SHOW);
        SetFocus(edit);
        SendMessageW(edit, 0xb1, 0, if report { 0 } else { -1 });
        let mut m: MSG = zeroed();
        let ans = loop {
            if GetMessageW(&mut m, null_mut(), 0, 0) <= 0 {
                PostQuitMessage(0);
                break 2;
            }
            if m.hwnd == win && m.message == ACTION {
                break m.wParam as u32;
            }
            if m.message == WM_KEYDOWN {
                if m.wParam == 27 {
                    break 2;
                }
                // Let IsDialogMessage activate the focused button, including Cancel.
                if m.wParam == 13 && !report && m.hwnd == edit {
                    break 1;
                }
            }
            if IsDialogMessageW(win, &m) == 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        };
        let mut value = vec![0u16; GetWindowTextLengthW(edit) as usize + 1];
        GetWindowTextW(edit, value.as_mut_ptr(), value.len() as i32);
        EnableWindow(owner, 1);
        DestroyWindow(win);
        DeleteObject(font);
        SetForegroundWindow(owner);
        PostMessageW(owner, LAYOUT, 0, 0);
        (ans, un(&value))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn toolbar_only_offers_remote_input_in_control_mode() {
        let mut cfg = Settings::default();
        for (live, watch) in [(false, false), (true, true), (true, false)] {
            cfg.session.watch_mode = watch;
            let items = toolbar_actions(&cfg, live, false);
            for id in [QUICK, TASK] {
                assert_eq!(items.iter().any(|a| a.0 == id), live && !watch);
            }
        }
    }
    #[test]
    fn ratios() {
        assert_eq!(aspect(1920, 1080, (1920, 1080)), (0, 0, 1920, 1080));
        assert_eq!(aspect(1920, 1200, (1920, 1080)), (0, 60, 1920, 1080));
        assert_eq!(aspect(1920, 1080, (640, 480)), (240, 0, 1440, 1080));
    }
}
