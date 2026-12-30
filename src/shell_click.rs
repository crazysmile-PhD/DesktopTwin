//! Desktop-only mouse handling in the normal child worker. Never inspects
//! keyboard input, rewrites shell verbs, or executes a program on its own.
use crate::{
    common::*,
    quick_open::class,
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

struct State {
    tx: SyncSender<(usize, SyncSender<Option<Target>>)>,
    down: Option<Down>,
    paired_up: bool,
    request: Option<Json>,
}
thread_local! {
    static CURRENT: RefCell<Option<State>> = const {RefCell::new(None)};
}
fn pair(state: &mut State, event: &MSLLHOOKSTRUCT) -> bool {
    let last = state.down.take();
    state.paired_up = false;
    let Some(click) = capture(event) else {
        return false;
    };
    if !last.is_some_and(|prev| unsafe {
        click.follows(
            prev,
            GetDoubleClickTime(),
            GetSystemMetrics(SM_CXDOUBLECLK),
            GetSystemMetrics(SM_CYDOUBLECLK),
        )
    }) {
        state.down = Some(click);
        return false;
    }
    if state.request.is_some()
        || unsafe {
            [VK_CONTROL, VK_MENU, VK_SHIFT]
                .iter()
                .any(|k| GetAsyncKeyState(*k as i32) < 0)
        }
    {
        return false;
    }
    // The first click has selected the actual item. Shell calls are kept off
    // the mouse thread. On a timeout Explorer receives the original click.
    let (reply, rx) = mpsc::sync_channel(1);
    if state.tx.try_send((click.root, reply)).is_err() {
        return false;
    }
    let Ok(Some(t)) = rx.recv_timeout(ms(150)) else {
        return false;
    };
    if !t.needs_admin {
        return false;
    }
    let request = json!({"desktopOpen":true,"file":t.file,"args":t.args,"cwd":t.cwd});
    if unsafe { PostThreadMessageW(GetCurrentThreadId(), OPEN, 0, 0) } == 0 {
        return false;
    }
    state.request = Some(request);
    state.paired_up = true;
    true
}

unsafe extern "system" fn mouse(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lp != 0 && matches!(wp as u32, WM_LBUTTONDOWN | WM_LBUTTONUP) {
        let consumed = CURRENT.with(|cell| {
            let Ok(mut guard) = cell.try_borrow_mut() else {
                return false;
            };
            let Some(s) = guard.as_mut() else {
                return false;
            };
            if wp as u32 == WM_LBUTTONUP {
                return std::mem::take(&mut s.paired_up);
            }
            pair(s, unsafe { &*(lp as *const MSLLHOOKSTRUCT) })
        });
        if consumed {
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
    let (tx, rx) = mpsc::sync_channel::<(usize, SyncSender<Option<Target>>)>(1);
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
            down: None,
            paired_up: false,
            request: None,
        })
    });
    Ok(Listener(hook))
}
pub fn take() -> Option<Json> {
    CURRENT.with_borrow_mut(|s| s.as_mut()?.request.take())
}

// A message from a lower-integrity worker is always just a suggestion.
pub fn validated(msg: &Json) -> Option<Target> {
    let file = msg["file"].as_str()?;
    let args = msg["args"].as_str()?;
    let cwd = msg["cwd"].as_str()?;
    if !shell_target::valid_request(file, args, cwd) {
        return None;
    }
    Some(Target {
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
