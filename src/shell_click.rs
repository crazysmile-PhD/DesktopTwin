//! Desktop-only mouse handling in the normal child worker. Never inspects
//! keyboard input, rewrites shell verbs, or executes a program on its own.
use crate::{
    agent::class,
    common::*,
    shell_selection,
    shell_target::{self, Target},
};
use std::{
    cell::RefCell,
    sync::mpsc::{self, SyncSender},
};
pub const OPEN: u32 = WM_APP + 77;

#[derive(Clone, Copy)]
struct Down {
    root: usize,
    view: usize,
    x: i32,
    y: i32,
    tick: u32,
}
impl Down {
    fn follows(self, prev: Self, limit: u32, w: i32, h: i32) -> bool {
        self.root == prev.root
            && self.view == prev.view
            && self.tick.wrapping_sub(prev.tick) <= limit
            && self.x.abs_diff(prev.x) <= w.max(1) as u32 / 2
            && self.y.abs_diff(prev.y) <= h.max(1) as u32 / 2
    }
}
fn capture(event: &MSLLHOOKSTRUCT) -> Option<Down> {
    unsafe {
        let view = WindowFromPoint(event.pt);
        let root = GetAncestor(view, GA_ROOT);
        if root.is_null()
            || !matches!(
                class(root).as_str(),
                "Progman" | "WorkerW" | "CabinetWClass"
            )
            || !matches!(class(view).as_str(), "SysListView32" | "DirectUIHWND")
        {
            return None;
        }
        Some(Down {
            root: root as _,
            view: view as _,
            x: event.pt.x,
            y: event.pt.y,
            tick: event.time,
        })
    }
}

type Lookup = (usize, SyncSender<Option<Target>>);
#[derive(Default)]
enum Gesture {
    #[default]
    Idle,
    First(Down),
    SuppressUp,
}
#[derive(Default)]
struct Clicks {
    gesture: Gesture,
    // OPEN and the matching button-up are delivered independently.
    request: Option<Target>,
}
impl Clicks {
    fn press(
        &mut self,
        click: Option<Down>,
        follows: impl FnOnce(Down, Down) -> bool,
        modified: impl FnOnce() -> bool,
        lookup: impl FnOnce(usize) -> Option<Target>,
        post: impl FnOnce() -> bool,
    ) -> Option<()> {
        let prior = std::mem::take(&mut self.gesture);
        let click = click?;
        if !matches!(prior,Gesture::First(prev) if follows(click,prev)) {
            self.gesture = Gesture::First(click);
            return None;
        }
        if self.request.is_some() || modified() {
            return None;
        }
        let target = lookup(click.root).filter(|t| t.needs_admin)?;
        if !post() {
            return None;
        }
        self.request = Some(target);
        self.gesture = Gesture::SuppressUp;
        Some(())
    }
    fn release(&mut self) -> Option<()> {
        if !matches!(self.gesture, Gesture::SuppressUp) {
            return None;
        }
        self.gesture = Gesture::Idle;
        Some(())
    }
}
struct State {
    tx: SyncSender<Lookup>,
    clicks: Clicks,
}
thread_local! {
    static CURRENT: RefCell<Option<State>> = const {RefCell::new(None)};
}
fn pair(state: &mut State, event: &MSLLHOOKSTRUCT) -> Option<()> {
    state.clicks.press(
        capture(event),
        |click, prev| unsafe {
            click.follows(
                prev,
                GetDoubleClickTime(),
                GetSystemMetrics(SM_CXDOUBLECLK),
                GetSystemMetrics(SM_CYDOUBLECLK),
            )
        },
        || unsafe {
            [VK_CONTROL, VK_MENU, VK_SHIFT]
                .iter()
                .any(|k| GetAsyncKeyState(*k as i32) < 0)
        },
        |root| {
            // Shell calls stay off the mouse thread. Explorer retains the
            // original click if the selection cannot be resolved in time.
            let (reply, rx) = mpsc::sync_channel(1);
            state.tx.try_send((root, reply)).ok()?;
            rx.recv_timeout(ms(150)).ok()?
        },
        || unsafe { PostThreadMessageW(GetCurrentThreadId(), OPEN, 0, 0) != 0 },
    )
}

unsafe extern "system" fn mouse(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lp != 0 && matches!(wp as u32, WM_LBUTTONDOWN | WM_LBUTTONUP) {
        let consumed = CURRENT.with(|cell| {
            let mut guard = cell.try_borrow_mut().ok()?;
            let s = guard.as_mut()?;
            if wp as u32 == WM_LBUTTONUP {
                return s.clicks.release();
            }
            pair(s, unsafe { &*(lp as *const MSLLHOOKSTRUCT) })
        });
        if consumed.is_some() {
            return 1;
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, wp, lp) }
}

pub struct Listener(HHOOK);
impl Drop for Listener {
    fn drop(&mut self) {
        unsafe {
            UnhookWindowsHookEx(self.0);
        }
        CURRENT.with_borrow_mut(|s| *s = None);
    }
}

pub fn install(id: u32) -> Result<Listener> {
    ensure!(!elevated() && session(pid())? == id);
    let (tx, rx) = mpsc::sync_channel::<Lookup>(1);
    thread::spawn(move || {
        let Ok(_apt) = crate::com::Apartment::new() else {
            return;
        };
        while let Ok((root, reply)) = rx.recv() {
            let selected = shell_selection::selected(root as HWND);
            let result = selected.as_deref().and_then(shell_target::resolve);
            let _ = reply.send(result);
        }
    });
    let hook = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), GetModuleHandleW(null()), 0) };
    if hook.is_null() {
        return Err(err());
    }
    CURRENT.with_borrow_mut(|s| {
        *s = Some(State {
            tx,
            clicks: Clicks::default(),
        })
    });
    Ok(Listener(hook))
}
pub fn take() -> Option<Json> {
    let t = CURRENT.with_borrow_mut(|s| s.as_mut()?.clicks.request.take())?;
    Some(json!({"desktopOpen":true,"file":t.file,"args":t.args,"cwd":t.cwd}))
}

// A message from a lower-integrity worker is always just a suggestion.
pub fn validated(msg: &Json) -> Option<Target> {
    let file = msg["file"].as_str()?;
    let args = msg["args"].as_str()?;
    let cwd = msg["cwd"].as_str()?;
    shell_target::valid_request(file, args, cwd).then(|| Target {
        file: file.into(),
        args: args.into(),
        cwd: cwd.into(),
        needs_admin: true,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn click_delivery_and_release_are_independent_one_shot_events() {
        let click = Down {
            root: 1,
            view: 2,
            x: 0,
            y: 0,
            tick: 2,
        };
        let press = |s: &mut Clicks, modified, admin: Option<bool>, posted| {
            s.press(
                Some(click),
                |_, _| true,
                || modified,
                |_| {
                    admin.map(|needs_admin| Target {
                        file: "a".into(),
                        args: String::new(),
                        cwd: String::new(),
                        needs_admin,
                    })
                },
                || posted,
            )
        };
        for (modified, admin, posted) in [
            (true, Some(true), true),
            (false, None, true),
            (false, Some(false), true),
            (false, Some(true), false),
        ] {
            let mut s = Clicks::default();
            assert!(press(&mut s, false, None, false).is_none());
            assert!(s.release().is_none());
            assert!(press(&mut s, modified, admin, posted).is_none());
            assert!(s.request.is_none() && s.release().is_none());
        }
        for take_first in [true, false] {
            let mut s = Clicks::default();
            assert!(press(&mut s, false, None, false).is_none());
            assert!(press(&mut s, false, Some(true), true).is_some());
            if take_first {
                assert!(s.request.take().is_some())
            }
            assert_eq!(s.release(), Some(()));
            assert_eq!(s.release(), None);
            if !take_first {
                assert!(press(&mut s, false, Some(true), true).is_none());
                assert!(press(&mut s, false, Some(true), true).is_none());
                assert!(s.request.take().is_some());
            }
            assert!(s.request.take().is_none());
        }
    }
    #[test]
    fn double_click_must_be_same_item_area_and_view() {
        let a = Down {
            root: 1,
            view: 4,
            x: 100,
            y: 100,
            tick: u32::MAX - 40,
        };
        let b = Down { tick: 26, ..a };
        assert!(b.follows(a, 500, 4, 4));
        for c in [
            Down { root: 2, ..b },
            Down { view: 5, ..b },
            Down { x: 110, ..b },
            Down { y: 103, ..b },
            Down { tick: 800, ..b },
        ] {
            assert!(!c.follows(a, 500, 4, 4));
        }
    }
    #[test]
    fn desktop_message_cannot_supply_unvalidated_command_text() {
        assert!(validated(&json!({"file":"other.exe","args":"","cwd":"."})).is_none());
        assert!(validated(&json!({"file":system("charmap.exe"),"args":"one\nhidden","cwd":system("charmap.exe").parent()})).is_none());
    }
}
