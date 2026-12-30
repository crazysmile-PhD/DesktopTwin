#![allow(unsafe_op_in_unsafe_fn)]
use crate::{
    agent::cursor,
    common::*,
    settings::{HISTORY_LIMIT, Settings, tr},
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
pub const RECENTS: u32 = 138;
pub const CLEAR_RECENTS: u32 = 139;
pub const SHOW_LAUNCH: u32 = 140;
pub const LAUNCH_LIST: u32 = 141;
pub const QUICK_FIRST: u32 = 220;
pub const QUICK_LAST: u32 = QUICK_FIRST + HISTORY_LIMIT as u32 - 1;

pub const RESOLUTIONS: [(i32, i32); 4] = [(1280, 720), (1600, 900), (1920, 1080), (2560, 1440)];
const CLASS: &str = "DesktopTwin.Rust";
const BAR: &str = "DesktopTwin.Tools";
#[derive(Copy, Clone)]
struct Layout {
    h: HWND,
    bar: HWND,
    view: HWND,
    placement: Placement,
    size: (i32, i32),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Placement {
    Docked,
    Overlay,
    Hidden,
}
impl Placement {
    fn new(full: bool, show: bool) -> Self {
        match (full, show) {
            (false, _) => Self::Docked,
            (true, true) => Self::Overlay,
            (true, false) => Self::Hidden,
        }
    }
}
#[derive(Clone, Copy)]
enum LayoutState {
    Detached,
    Bound(Layout),
}
impl LayoutState {
    fn current(self, h: HWND) -> Option<Layout> {
        match self {
            Self::Bound(layout) if layout.h == h => Some(layout),
            _ => None,
        }
    }
    fn detach(self, h: HWND) -> Self {
        if self.current(h).is_some() {
            Self::Detached
        } else {
            self
        }
    }
}
thread_local! {
    static PAINT:RefCell<Visual>=RefCell::new(Visual::default());
    // DefWindowProc runs its own loop while moving a maximized window. It can
    // dispatch posted messages before the outer application loop regains control.
    static LAYOUT_STATE:std::cell::Cell<LayoutState>=const {std::cell::Cell::new(LayoutState::Detached)};
    static DROPPED:RefCell<Drops>=RefCell::new(Drops::default());
}
#[derive(Default)]
enum DropSlot {
    #[default]
    Empty,
    Pending {
        owner: HWND,
        path: String,
    },
}
#[derive(Default)]
struct Drops {
    revision: isize,
    slot: DropSlot,
}
impl Drops {
    fn offer(&mut self, owner: HWND, path: String, post: impl FnOnce(isize) -> bool) {
        let revision = self.revision.wrapping_add(1);
        if post(revision) {
            self.revision = revision;
            self.slot = DropSlot::Pending { owner, path };
        }
    }
    fn current(&self, revision: isize) -> bool {
        matches!(self.slot, DropSlot::Pending { .. }) && self.revision == revision
    }
    fn take(&mut self, h: HWND) -> Option<String> {
        if matches!(self.slot,DropSlot::Pending{owner,..} if owner==h)
            && let DropSlot::Pending { path, .. } = std::mem::take(&mut self.slot)
        {
            return Some(path);
        }
        None
    }
}
pub fn take_drop(h: HWND) -> Option<String> {
    DROPPED.with_borrow_mut(|s| s.take(h))
}
fn resize_now(h: HWND) {
    if let Some(p) = LAYOUT_STATE.get().current(h) {
        position_children(p);
    }
}
#[derive(Clone, Copy, PartialEq)]
struct ButtonHit {
    id: u32,
    revision: isize,
    bounds: [i32; 4],
}
#[derive(Default)]
enum Press {
    #[default]
    Up,
    Down(ButtonHit),
}
impl Press {
    fn begin(&mut self, button: Option<ButtonHit>) {
        *self = button.map_or(Self::Up, Self::Down)
    }
    fn release(&mut self, button: Option<ButtonHit>) -> bool {
        matches!(std::mem::take(self),Self::Down(start) if Some(start)==button)
    }
}
#[derive(Default)]
struct Visual {
    status: String,
    launch: String,
    rate: String,
    show_fps: bool,
    ready: bool,
    live: bool,
    watch: bool,
    actions: Vec<(u32, String, bool)>,
    quick_paths: Vec<String>,
    pressed: Press,
    quick_revision: isize,
    hits: Vec<(RECT, u32)>,
    start: RECT,
    copy: RECT,
    detail: String,
    note: String,
    hover: Option<u32>,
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
pub(super) unsafe fn text_font(sz: i32, weight: i32) -> HFONT {
    CreateFontW(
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
    )
}
unsafe fn txt(dc: HDC, s: &str, sz: i32, weight: i32, color: u32, mut r: RECT, align: u32) {
    let f = text_font(sz, weight);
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
fn button_width(label: &str) -> i32 {
    20 + label
        .chars()
        .map(|c| if c.is_ascii() { 8 } else { 14 })
        .sum::<i32>()
}
// Keep room for primary actions even on narrow or highly scaled displays.
fn toolbar_inset(v: &Visual, width: i32, dp: impl Fn(i32) -> i32) -> i32 {
    if v.launch.is_empty() {
        return dp(if v.show_fps { 145 } else { 28 });
    }
    let primary: i32 = v
        .actions
        .iter()
        .take_while(|(id, _, _)| matches!(*id, MENU | QUICK | LAUNCH_LIST))
        .map(|(_, label, _)| dp(button_width(label).clamp(42, 156)) + dp(4))
        .sum();
    (width - dp(10) - primary).clamp(dp(28), dp(244))
}
// A clipped filename can turn two different executables into identical shortcuts.
unsafe fn fits_shortcut(dc: HDC, label: &str, size: i32, width: i32) -> bool {
    let font = text_font(size, 500);
    let old = SelectObject(dc, font);
    let mut bounds = RECT::default();
    let measured = DrawTextW(
        dc,
        w(label).as_ptr(),
        -1,
        &mut bounds,
        DT_CALCRECT | DT_NOPREFIX | DT_SINGLELINE,
    );
    SelectObject(dc, old);
    DeleteObject(font);
    measured > 0 && bounds.right <= width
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
            let left = toolbar_inset(v, width, dp);
            let launching = !v.launch.is_empty();
            for &(cmd, ref label, on) in &v.actions {
                let bw = dp(button_width(label).clamp(42, 156));
                if right - bw < left && cmd != MENU {
                    continue;
                }
                let recent = shortcut(cmd);
                if recent && !fits_shortcut(dc, label, dp(13), bw - dp(8)) {
                    continue;
                }
                let r = rect4(right - bw, dp(8), bw, height - dp(16));
                let fg = match cmd {
                    MENU => 0x231711,
                    LAUNCH_LIST => 0x9adeff,
                    _ if on => 0xd3d067,
                    _ => 0xeeeae2,
                };
                let bg = match (cmd, v.hover == Some(cmd)) {
                    (MENU, _) => Some(0xd3d067),
                    (LAUNCH_LIST, true) => Some(0x405869),
                    (LAUNCH_LIST, false) => Some(0x293d4e),
                    (_, true) => Some(0x514339),
                    _ => (on || recent).then_some(0x413831),
                };
                if let Some(color) = bg {
                    round(dc, &r, color, dp(12));
                }
                txt(dc, label, dp(13), 500, fg, r, DT_CENTER);
                v.hits.push((r, cmd));
                right -= bw + dp(4)
            }
            if launching && left > dp(48) {
                let badge = rect4(dp(10), dp(8), left - dp(16), height - dp(16));
                round(
                    dc,
                    &badge,
                    if v.hover == Some(SHOW_LAUNCH) {
                        0xb1eeff
                    } else {
                        0x8be3ff
                    },
                    dp(12),
                );
                txt(
                    dc,
                    &v.launch,
                    dp(13),
                    600,
                    0x231711,
                    RECT {
                        left: badge.left + dp(9),
                        right: badge.right - dp(19),
                        ..badge
                    },
                    DT_LEFT,
                );
                txt(
                    dc,
                    "›",
                    dp(18),
                    600,
                    0x231711,
                    RECT {
                        left: badge.right - dp(18),
                        ..badge
                    },
                    DT_CENTER,
                );
                v.hits.push((badge, SHOW_LAUNCH));
            }
            if v.show_fps && (!launching || right >= left + dp(130)) {
                let badge = rect4(
                    if launching { left } else { dp(10) },
                    dp(8),
                    dp(126),
                    height - dp(16),
                );
                round(
                    dc,
                    &badge,
                    if v.hover == Some(SHOW_FPS) {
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
                if !launching && right > left + dp(50) {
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
            } else if !launching && right > dp(48) {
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
                    if v.hover == Some(START) {
                        0xebe981
                    } else {
                        0xd3d067
                    }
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
                    if v.hover == Some(COPY) {
                        0x493a31
                    } else {
                        0x302721
                    },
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
        for cmd in [MENU, LAUNCH_LIST, QUICK, SHOW_FPS] {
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
fn hit(bar: bool, lp: isize) -> Option<ButtonHit> {
    let p = POINT {
        x: lp as i16 as _,
        y: (lp >> 16) as i16 as _,
    };
    PAINT.with_borrow(|v| unsafe {
        let buttons = if bar {
            v.hits.as_slice()
        } else if !v.live && v.ready {
            &[(v.copy, COPY), (v.start, START)]
        } else {
            return None;
        };
        let &(r, id) = buttons.iter().find(|(r, _)| PtInRect(r, p) != 0)?;
        Some(ButtonHit {
            id,
            revision: v.quick_revision,
            bounds: [r.left, r.top, r.right, r.bottom],
        })
    })
}
pub fn update_rate(bar: HWND, rate: String) {
    PAINT.with_borrow_mut(|v| {
        if v.rate != rate {
            v.rate = rate;
            let end = if v.launch.is_empty() { 144 } else { 378 };
            let r = rect4(0, 0, dpi(bar, end), dpi(bar, 50));
            unsafe {
                InvalidateRect(bar, &r, 0);
            }
        }
    })
}
pub fn update_launch(bar: HWND, label: String) {
    PAINT.with_borrow_mut(|v| {
        if v.launch != label {
            v.launch = label;
            v.hits.clear();
            unsafe {
                InvalidateRect(bar, null(), 0);
            }
        }
    });
}
fn recent_actions(paths: &[String]) -> Vec<(u32, String, bool)> {
    let stems: Vec<_> = paths
        .iter()
        .take(HISTORY_LIMIT)
        .enumerate()
        .filter_map(|(i, path)| {
            let name = Path::new(path).file_stem()?.to_str()?;
            Some((i, name, name.to_lowercase()))
        })
        .collect();
    let mut shortcuts: Vec<_> = stems
        .iter()
        .filter(|(i, name, key)| {
            !name.trim().is_empty()
                && button_width(name) <= 156
                && !stems.iter().any(|(j, _, other)| j != i && other == key)
        })
        .take(2)
        .map(|(i, name, _)| (QUICK_FIRST + *i as u32, (*name).to_owned(), false))
        .collect();
    // Keep the same two shortcuts under the pointer when MRU order changes.
    shortcuts.sort_by(|a, b| a.1.cmp(&b.1));
    shortcuts
}
fn toolbar_actions(s: &Settings, live: bool, full: bool) -> Vec<(u32, String, bool)> {
    let a = &s.session;
    let can_control = live && !a.watch_mode;
    let mut items = vec![(MENU, tr("Main.ControlCenter"), false)];
    if can_control {
        let count = s.launch.items().iter().filter(|item| item.checked).count();
        items.push((
            LAUNCH_LIST,
            if count > 0 {
                format!("启动清单 ({count})")
            } else {
                "启动清单".into()
            },
            false,
        ));
        items.push((QUICK, tr("Main.QuickOpen"), false));
        if !s.launch.quick_targets.is_empty() {
            items.push((RECENTS, "最近".into(), false));
            items.extend(recent_actions(&s.launch.quick_targets));
        }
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
    if can_control {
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
            v.launch.clear();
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
        let access_changed = v.live != live || v.watch != s.session.watch_mode;
        if access_changed {
            v.watch = s.session.watch_mode;
            // A posted drop cannot authorize an action in a later control interval.
            take_drop(h);
        }
        if access_changed || v.quick_paths != s.launch.quick_targets {
            v.quick_paths.clone_from(&s.launch.quick_targets);
            v.quick_revision = v.quick_revision.wrapping_add(1);
            v.hits.clear();
        }
        if access_changed || v.ready != ready {
            v.pressed = Press::Up;
        }
        if v.actions != items {
            v.hits.clear();
            v.actions = items;
        }
        v.live = live;
        v.ready = ready
    });
    unsafe {
        InvalidateRect(h, null(), 0);
        InvalidateRect(bar, null(), 0);
    }
}
fn shortcut(id: u32) -> bool {
    matches!(id, QUICK_FIRST..=QUICK_LAST)
}
pub fn action_current(id: u32, revision: isize) -> bool {
    if id == DROP_EXE {
        return DROPPED.with_borrow(|s| s.current(revision));
    }
    !shortcut(id) || PAINT.with_borrow(|v| v.quick_revision == revision)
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
        WM_CAPTURECHANGED | WM_CANCELMODE => {
            PAINT.with_borrow_mut(|v| v.pressed = Press::Up);
            return DefWindowProcW(h, msg, wp, lp);
        }
        WM_LBUTTONDOWN => {
            let press = hit(bar, lp);
            if press.is_some() {
                SetCapture(h);
            }
            PAINT.with_borrow_mut(|v| v.pressed.begin(press));
            if !bar && press.is_none() {
                return DefWindowProcW(h, msg, wp, lp);
            }
        }
        WM_MOUSEMOVE | WM_LBUTTONUP => {
            let button = hit(bar, lp);
            if button.is_some() {
                SetCursor(LoadCursorW(null_mut(), IDC_HAND));
            }
            if msg == WM_LBUTTONUP {
                let confirmed = PAINT.with_borrow_mut(|v| v.pressed.release(button));
                if GetCapture() == h {
                    ReleaseCapture();
                }
                if !confirmed {
                    return 0;
                }
                if let Some(button) = button {
                    let revision = if shortcut(button.id) {
                        button.revision
                    } else {
                        0
                    };
                    PostMessageW(dest, ACTION, button.id as _, revision);
                }
            } else {
                let hit = button.map(|button| button.id);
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
            crate::timers::set(
                h,
                crate::timers::Timer::Position,
                crate::settings::POSITION_DELAY,
            );
        }
        WM_MOVE if !bar => {
            crate::timers::set(
                h,
                crate::timers::Timer::Position,
                crate::settings::POSITION_DELAY,
            );
        }
        WM_DROPFILES => {
            let drop = wp as HDROP;
            let mut path = [0u16; 32768];
            let count = DragQueryFileW(drop, u32::MAX, null_mut(), 0);
            if count == 1 && DragQueryFileW(drop, 0, path.as_mut_ptr(), path.len() as _) > 0 {
                DROPPED.with_borrow_mut(|s| {
                    s.offer(dest, un(&path), |rev| {
                        PostMessageW(dest, ACTION, DROP_EXE as _, rev) != 0
                    })
                });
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
            LAYOUT_STATE.set(LAYOUT_STATE.get().detach(h));
            take_drop(h);
            PostQuitMessage(0);
        }
        WM_TIMER if !bar && crate::timers::fired(h, wp) => {}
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
        placement: Placement::new(full, show),
        size: sz,
    };
    LAYOUT_STATE.set(LayoutState::Bound(layout));
    position_children(layout)
}
fn position_children(
    Layout {
        h,
        bar,
        view,
        placement,
        size: sz,
    }: Layout,
) {
    unsafe {
        let (wi, he) = client(h);
        if wi < 1 || he < 1 {
            return;
        }
        let bh = dpi(h, 50);
        let offset = if placement == Placement::Docked {
            bh
        } else {
            0
        };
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
                | if placement != Placement::Hidden {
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

unsafe fn show_menu(h: HWND, menu: HMENU, at: POINT) -> u32 {
    SetForegroundWindow(h);
    let id = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_RIGHTALIGN | TPM_RIGHTBUTTON,
        at.x,
        at.y,
        0,
        h,
        null(),
    );
    DestroyMenu(menu);
    id as u32
}
pub fn recent_menu(h: HWND, bar: HWND, s: &Settings) -> u32 {
    let paths = &s.launch.quick_targets;
    if s.session.watch_mode || paths.is_empty() {
        return 0;
    }
    unsafe {
        let m = CreatePopupMenu();
        if m.is_null() {
            return 0;
        }
        AppendMenuW(m, MF_GRAYED, 0, w("打开或切换程序 · 普通权限").as_ptr());
        for (i, path) in paths.iter().take(HISTORY_LIMIT).enumerate() {
            AppendMenuW(
                m,
                MF_STRING,
                QUICK_FIRST as usize + i,
                w(path.replace('&', "&&")).as_ptr(),
            );
        }
        AppendMenuW(m, MF_SEPARATOR, 0, null());
        AppendMenuW(
            m,
            MF_STRING,
            CLEAR_RECENTS as usize,
            w("清空最近打开记录").as_ptr(),
        );
        let mut at = cursor();
        if IsWindowVisible(bar) != 0 {
            let r = rect(bar);
            at.x = PAINT.with_borrow(|v| {
                v.hits
                    .iter()
                    .find(|(_, id)| *id == RECENTS)
                    .map_or(r.right - dpi(h, 10), |(button, _)| r.left + button.right)
            });
            at.y = r.bottom;
        }
        show_menu(h, m, at)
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
        let admin = elevated();
        if admin {
            add(m, LAUNCH_LIST, "立即以管理员权限启动以下程序…", false);
        }
        if can_control {
            add(m, QUICK, "Main.QuickOpen", false);
            if !l.quick_targets.is_empty() {
                add(m, RECENTS, "最近打开或切换…", false);
            }
            if admin {
                add(m, QUICK_ADMIN, "Menu.QuickOpenAdmin", false);
            }
        }
        // Keep the optional single-program automation settings away from the checklist.
        {
            let m = sub(m, "单个程序与自动启动");
            let elevated = l.run_as_administrator;
            let can_launch = admin || !elevated;
            add(m, SET, "Menu.SelectTarget", false);
            if let Some(file) = &l.target_path {
                if can_control && can_launch {
                    let text = if elevated {
                        "仅启动此目标（管理员）"
                    } else {
                        "Menu.LaunchTarget"
                    };
                    add(m, LAUNCH, text, false);
                }
                let label = format!("{}   {}", file, l.target_arguments);
                AppendMenuW(m, MF_GRAYED, 0, w(label.replace('&', "&&")).as_ptr());
                add(m, ARGS, "启动参数…", false)
            }
            if !l.recent_targets.is_empty() {
                let targets = sub(m, "选择历史启动目标");
                for (i, p) in l.recent_targets.iter().enumerate() {
                    add(
                        targets,
                        200 + i as u32,
                        p,
                        l.target_path.as_ref() == Some(p),
                    )
                }
            }
            if admin || elevated {
                add(m, ADMIN, "Menu.RunAsAdmin", elevated);
            }
            if can_launch || l.auto_launch_on_connect {
                let text = if elevated {
                    "Menu.AutoLaunchElevated"
                } else {
                    "Menu.AutoLaunch"
                };
                add(m, AUTO, text, l.auto_launch_on_connect);
            }
        }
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
        if admin {
            sep(diag);
            add(
                diag,
                DISABLE,
                "Menu.Diagnostics.DisableChildSessions",
                false,
            );
        }
        add(m, CLOSE, "Tray.Exit", false);
        let at = if from_tray {
            cursor()
        } else {
            let r = rect(bar);
            POINT {
                x: r.right - dpi(h, 10),
                y: r.bottom,
            }
        };
        show_menu(h, m, at)
    }
}
pub(super) unsafe fn dialog_control(
    parent: HWND,
    font: HFONT,
    id: i32,
    class: &str,
    text: &str,
    style: u32,
    (x, y, width, height): (i32, i32, i32, i32),
) -> HWND {
    let control = CreateWindowExW(
        if class == "SysListView32" {
            WS_EX_CLIENTEDGE
        } else {
            0
        },
        w(class).as_ptr(),
        w(text).as_ptr(),
        WS_CHILD | WS_VISIBLE | style,
        x,
        y,
        width,
        height,
        parent,
        id as HMENU,
        GetModuleHandleW(null()),
        null(),
    );
    if !control.is_null() {
        SendMessageW(control, WM_SETFONT, font as _, 0);
    }
    control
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
#[derive(Debug, Eq, PartialEq)]
enum Prompt {
    Dispatch,
    Answer(u32),
    Quit,
}
impl Prompt {
    fn route(status: i32, m: &MSG, window: HWND, edit: HWND, report: bool) -> Self {
        if status <= 0 {
            return Self::Quit;
        }
        match m.message {
            ACTION if m.hwnd == window => Self::Answer(m.wParam as u32),
            WM_KEYDOWN if m.wParam == 27 => Self::Answer(2),
            // IsDialogMessage handles Enter on a focused button, including Cancel.
            WM_KEYDOWN if m.wParam == 13 && !report && m.hwnd == edit => Self::Answer(1),
            _ => Self::Dispatch,
        }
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
        let font = text_font(dp(14), 400);
        let make = |id, class, text, style, bounds| {
            dialog_control(win, font, id, class, text, style, bounds)
        };
        let (cw, ch) = client(win);
        make(
            11,
            "STATIC",
            text,
            SS_NOPREFIX,
            (dp(17), dp(12), cw - dp(34), dp(24)),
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
            (dp(17), dp(43), cw - dp(34), ch - dp(108)),
        );
        for (i, label) in actions.iter().enumerate() {
            make(
                if i == 0 { 1 } else { 2 + i as i32 },
                "BUTTON",
                label,
                WS_TABSTOP | if i == 0 { BS_DEFPUSHBUTTON as u32 } else { 0 },
                (dp(17 + 114 * i as i32), ch - dp(49), dp(108), dp(33)),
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
            (cw - dp(115), ch - dp(49), dp(98), dp(33)),
        );
        let restore_owner = EnableWindow(owner, 0) == 0;
        ShowWindow(win, SW_SHOW);
        SetFocus(edit);
        SendMessageW(edit, 0xb1, 0, if report { 0 } else { -1 });
        let mut m: MSG = zeroed();
        let ans = loop {
            let status = GetMessageW(&mut m, null_mut(), 0, 0);
            match Prompt::route(status, &m, win, edit, report) {
                Prompt::Quit => {
                    PostQuitMessage(if status == 0 { m.wParam as i32 } else { 0 });
                    break 2;
                }
                Prompt::Answer(id) => break id,
                Prompt::Dispatch => {}
            }
            if IsDialogMessageW(win, &m) == 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        };
        let mut value = vec![0u16; GetWindowTextLengthW(edit) as usize + 1];
        GetWindowTextW(edit, value.as_mut_ptr(), value.len() as i32);
        if restore_owner {
            EnableWindow(owner, 1);
        }
        DestroyWindow(win);
        DeleteObject(font);
        if restore_owner {
            SetForegroundWindow(owner);
        }
        PostMessageW(owner, LAYOUT, 0, 0);
        (ans, un(&value))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn layout_binding_is_window_specific_and_never_hides_a_docked_bar() {
        assert_eq!(Placement::new(false, false), Placement::Docked);
        assert_eq!(Placement::new(true, false), Placement::Hidden);
        assert_eq!(Placement::new(true, true), Placement::Overlay);
        let h = std::ptr::dangling_mut();
        let state = LayoutState::Bound(Layout {
            h,
            bar: null_mut(),
            view: null_mut(),
            placement: Placement::Overlay,
            size: (1280, 720),
        });
        assert!(state.current(null_mut()).is_none());
        assert!(state.detach(null_mut()).current(h).is_some());
        assert!(state.detach(h).current(h).is_none());
    }
    #[test]
    fn toolbar_only_offers_remote_input_in_control_mode() {
        let mut cfg = Settings::default();
        assert!(
            !toolbar_actions(&cfg, true, false)
                .iter()
                .any(|a| a.0 == RECENTS)
        );
        cfg.launch.quick_targets.push(r"C:\Apps\Demo.exe".into());
        for (live, watch) in [(false, false), (true, true), (true, false)] {
            cfg.session.watch_mode = watch;
            for full in [false, true] {
                let items = toolbar_actions(&cfg, live, full);
                for id in [QUICK, TASK, RECENTS, QUICK_FIRST, LAUNCH_LIST] {
                    assert_eq!(items.iter().any(|a| a.0 == id), live && !watch);
                }
                if live && !watch {
                    assert_eq!(
                        items[..5].iter().map(|a| a.0).collect::<Vec<_>>(),
                        [MENU, LAUNCH_LIST, QUICK, RECENTS, QUICK_FIRST]
                    );
                }
            }
        }
    }
    #[test]
    fn shortcuts_keep_history_indices_and_skip_ambiguous_stems() {
        let paths = [
            r"C:\Apps\Game.exe",
            r"C:\Other\game.EXE",
            r"C:\Apps\VeryLongApplicationName.exe",
            r"C:\Apps\工具.exe",
            r"C:\Apps\A&B.exe",
            r"C:\Apps\Other.exe",
        ]
        .map(str::to_owned);
        assert_eq!(
            recent_actions(&paths),
            [
                (QUICK_FIRST + 4, "A&B".to_owned(), false),
                (QUICK_FIRST + 3, "工具".to_owned(), false),
            ]
        );
    }
    #[test]
    fn prompt_routes_edit_enter_cancel_and_quit_without_stealing_button_enter() {
        let h = std::ptr::dangling_mut();
        let edit = null_mut();
        let mut m = MSG {
            message: WM_KEYDOWN,
            wParam: 13,
            hwnd: edit,
            ..Default::default()
        };
        assert_eq!(Prompt::route(1, &m, h, edit, false), Prompt::Answer(1));
        assert_eq!(Prompt::route(1, &m, h, edit, true), Prompt::Dispatch);
        m.hwnd = h;
        assert_eq!(Prompt::route(1, &m, h, edit, false), Prompt::Dispatch);
        m.wParam = 27;
        assert_eq!(Prompt::route(1, &m, h, edit, true), Prompt::Answer(2));
        m.message = ACTION;
        m.wParam = 4;
        assert_eq!(Prompt::route(1, &m, h, edit, true), Prompt::Answer(4));
        assert_eq!(Prompt::route(0, &m, h, edit, true), Prompt::Quit);
        assert_eq!(Prompt::route(-1, &m, h, edit, true), Prompt::Quit);
    }
    #[test]
    fn press_requires_the_same_button_bounds_and_revision_and_is_consumed_once() {
        let mut press = Press::default();
        let hit = ButtonHit {
            id: QUICK_FIRST,
            revision: 2,
            bounds: [0, 0, 45, 25],
        };
        for end in [
            None,
            Some(ButtonHit {
                id: QUICK_FIRST + 1,
                ..hit
            }),
            Some(ButtonHit { revision: 3, ..hit }),
            Some(ButtonHit {
                bounds: [0, 0, 50, 25],
                ..hit
            }),
        ] {
            press.begin(Some(hit));
            assert!(!press.release(end));
            assert!(!press.release(Some(hit)));
        }
        press.begin(Some(hit));
        assert!(press.release(Some(hit)));
        assert!(!press.release(Some(hit)));
        press.begin(Some(hit));
        press.begin(None);
        assert!(!press.release(Some(hit)));
    }
    #[test]
    fn newest_successfully_posted_drop_is_taken_once_by_its_own_window() {
        let mut drops = Drops::default();
        let h = std::ptr::dangling_mut();
        drops.offer(h, "one".into(), |_| true);
        let old = drops.revision;
        drops.offer(h, "two".into(), |_| true);
        assert!(!drops.current(old));
        drops.offer(h, "lost".into(), |_| false);
        assert!(drops.current(drops.revision));
        assert!(drops.take(null_mut()).is_none());
        assert_eq!(drops.take(h).as_deref(), Some("two"));
        assert!(drops.take(h).is_none());
        assert!(!drops.current(drops.revision));
    }
    #[test]
    #[ignore = "Drives the hidden Win32 window procedure without launching a command"]
    fn host_buttons_and_queued_actions_cannot_outlive_their_press_or_control_interval() -> Result<()>
    {
        unsafe {
            let (h, bar) = create()?;
            PAINT.with_borrow_mut(|v| {
                v.ready = true;
                v.live = false;
                v.start = rect4(1, 1, 32, 32);
                v.copy = rect4(40, 1, 32, 32);
            });
            let at = 2 | (2 << 16);
            let next = || {
                let mut m = MSG::default();
                (PeekMessageW(&mut m, h, ACTION, ACTION, PM_REMOVE) != 0).then_some(m.wParam as u32)
            };
            SendMessageW(h, WM_LBUTTONUP, 0, at);
            assert_eq!(next(), None);
            SendMessageW(h, WM_LBUTTONDOWN, 0, at);
            SendMessageW(h, WM_CANCELMODE, 0, 0);
            SendMessageW(h, WM_LBUTTONUP, 0, at);
            assert_eq!(next(), None);
            SendMessageW(h, WM_LBUTTONDOWN, 0, at);
            SendMessageW(h, WM_LBUTTONUP, 0, at);
            SendMessageW(h, WM_LBUTTONUP, 0, at);
            assert_eq!(next(), Some(START));
            assert_eq!(next(), None);

            let mut cfg = Settings::default();
            cfg.session.watch_mode = false;
            cfg.launch.quick_targets = vec![r"C:\Apps\A.exe".into()];
            update(h, bar, &cfg, true, false, false, String::new());
            let before = PAINT.with_borrow(|v| v.quick_revision);
            let drop = DROPPED.with_borrow_mut(|d| {
                d.offer(h, "old.exe".into(), |_| true);
                d.revision
            });
            for watch in [true, false] {
                cfg.session.watch_mode = watch;
                update(h, bar, &cfg, true, false, false, String::new());
            }
            assert!(!action_current(QUICK_FIRST, before));
            assert!(!action_current(DROP_EXE, drop));
            assert!(take_drop(h).is_none());
            yes(DestroyWindow(h))?;
        }
        Ok(())
    }
    #[test]
    fn a_quick_launch_never_retargets_a_pending_click() {
        let mut files = [r"C:\Apps\B.exe", r"C:\Apps\A.exe"].map(str::to_owned);
        let before = recent_actions(&files);
        files.swap(0, 1);
        let after = recent_actions(&files);
        assert_eq!(before[0].1, after[0].1);
        assert_ne!(before[0].0, after[0].0);
        PAINT.with_borrow_mut(|v| {
            v.hits = vec![(rect4(0, 0, 42, 30), QUICK_FIRST)];
            v.quick_revision = 1;
        });
        let press = hit(true, 0).unwrap();
        PAINT.with_borrow_mut(|v| v.quick_revision = 2);
        assert!(hit(true, 0) != Some(press));
        assert!(!action_current(before[0].0, 1));
        assert!(action_current(after[0].0, 2));
        assert!(action_current(MENU, 1));
    }
    #[test]
    fn launch_badge_yields_to_primary_actions_and_releases_space_when_cleared() {
        let mut v = Visual {
            actions: vec![
                (MENU, "控制中心".into(), false),
                (QUICK, "打开程序…".into(), false),
            ],
            show_fps: true,
            launch: "正在打开".into(),
            ..Default::default()
        };
        for scale in [1, 2] {
            let dp = |n| n * scale;
            assert_eq!(toolbar_inset(&v, dp(900), dp), dp(244));
            assert_eq!(toolbar_inset(&v, dp(400), dp), dp(400 - 10 - 80 - 94));
        }
        v.launch.clear();
        assert_eq!(toolbar_inset(&v, 400, |n| n), 145);
        v.show_fps = false;
        assert_eq!(toolbar_inset(&v, 400, |n| n), 28);
    }
    #[test]
    fn ratios() {
        assert_eq!(aspect(1920, 1080, (1920, 1080)), (0, 0, 1920, 1080));
        assert_eq!(aspect(1920, 1200, (1920, 1080)), (0, 60, 1920, 1080));
        assert_eq!(aspect(1920, 1080, (640, 480)), (240, 0, 1440, 1080));
    }
}
