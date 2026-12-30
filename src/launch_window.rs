//! Runs on the launch worker's desktop. Never export HWNDs, titles or class names.
use crate::{agent::owner, common::*};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};

// Prefer a responsive window over a stalled secondary window or splash screen.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum State {
    Waiting,
    Unknown,
    Hung,
    Offscreen,
    Minimized,
    Visible,
}

fn state(h: HWND) -> State {
    unsafe {
        if IsWindowVisible(h) == 0
            || IsWindowEnabled(h) == 0
            || GetWindowLongW(h, GWL_STYLE) as u32 & WS_CHILD != 0
            || GetWindowLongW(h, GWL_EXSTYLE) as u32 & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) != 0
        {
            return State::Waiting;
        }
        let r = rect(h);
        if r.right <= r.left || r.bottom <= r.top {
            return State::Waiting;
        }
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(
            h,
            DWMWA_CLOAKED as u32,
            (&mut cloaked as *mut u32).cast(),
            size_of::<u32>() as u32,
        ) < 0
        {
            return State::Unknown;
        }
        if cloaked != 0 {
            State::Waiting
        } else if IsHungAppWindow(h) != 0 {
            State::Hung
        } else if IsIconic(h) != 0 {
            State::Minimized
        } else if MonitorFromRect(&r, MONITOR_DEFAULTTONULL).is_null() {
            State::Offscreen
        } else {
            State::Visible
        }
    }
}

fn windows() -> Result<Vec<HWND>> {
    unsafe extern "system" fn collect(h: HWND, data: isize) -> i32 {
        unsafe { &mut *(data as *mut Vec<HWND>) }.push(h);
        1
    }
    let mut out = Vec::new();
    unsafe { yes(EnumWindows(Some(collect), &mut out as *mut _ as _))? };
    Ok(out)
}

fn same_user_session(p: &Handle, id: u32, session_id: u32, user: &str) -> bool {
    session(id).ok() == Some(session_id)
        && p.token().and_then(|t| sid_of(t.0)).is_ok_and(|s| s == user)
}

fn request_front(h: HWND) {
    unsafe {
        if SetForegroundWindow(h) == 0 {
            // Windows can refuse activation after input in another app. Ask
            // for visibility only, without changing focus or topmost status.
            SetWindowPos(
                h,
                HWND_TOP,
                0,
                0,
                0,
                0,
                SWP_NOSIZE | SWP_NOMOVE | SWP_ASYNCWINDOWPOS | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
        }
    }
}

pub fn inspect_with_focus(id: u32, created: u64, previous: Option<usize>) -> LaunchState {
    if id == 0 || created == 0 {
        return LaunchState::Unknown;
    }
    let p = match Handle::process(id) {
        Ok(p) => p,
        Err(e) => {
            return match e
                .downcast_ref::<io::Error>()
                .and_then(io::Error::raw_os_error)
            {
                Some(code) if code as u32 == ERROR_INVALID_PARAMETER => LaunchState::Exited,
                _ => LaunchState::Unknown,
            };
        }
    };
    let Ok(start) = p.creation() else {
        return LaunchState::Unknown;
    };
    if start != created || !p.alive() {
        return LaunchState::Exited;
    }
    let (Ok(session_id), Ok(user)) = (session(pid()), sid()) else {
        return LaunchState::Unknown;
    };
    if !same_user_session(&p, id, session_id, &user) {
        return LaunchState::Unknown;
    }
    let Ok(list) = windows() else {
        return LaunchState::Unknown;
    };
    let best = list
        .into_iter()
        .filter(|&h| owner(h) == id)
        .filter_map(|h| {
            let status = state(h);
            (owner(h) == id).then_some((status, h))
        })
        .reduce(|first, next| if next.0 > first.0 { next } else { first });
    if !p.alive() {
        return LaunchState::Exited;
    }
    let (status, window) = best.unwrap_or((State::Waiting, null_mut()));
    match status {
        State::Waiting => LaunchState::Waiting,
        State::Unknown => LaunchState::Unknown,
        State::Hung => LaunchState::Hung,
        State::Offscreen => LaunchState::Offscreen,
        State::Minimized => LaunchState::Minimized,
        State::Visible => {
            let foreground = unsafe { GetForegroundWindow() };
            if owner(foreground) == id {
                return LaunchState::Visible;
            }
            if previous == Some(foreground as usize) && owner(window) == id && p.alive() {
                request_front(window);
                pause(50);
                if owner(unsafe { GetForegroundWindow() }) == id {
                    return LaunchState::Visible;
                }
            }
            LaunchState::Background
        }
    }
}

struct Match {
    window: HWND,
    process: Handle,
    id: u32,
}
impl Match {
    fn current(&self) -> bool {
        self.process.alive() && owner(self.window) == self.id
    }
}

// Same user does not imply the same permissions. Compare both elevation and
// mandatory integrity, and never treat an unreadable token as an ordinary one.
fn level(process: &Handle) -> Result<(bool, u32)> {
    let token = process.token()?;
    Ok((token_elevated(&token)?, token_integrity(&token)?))
}
fn find(file: &str) -> Result<Option<Match>> {
    find_at_level(file, level(&Handle::process(pid())?)?)
}
fn find_at_level(file: &str, expected: (bool, u32)) -> Result<Option<Match>> {
    let (session_id, user) = (session(pid())?, sid()?);
    let mut best = State::Unknown;
    let mut found = None;
    for window in windows()? {
        let id = owner(window);
        let status = state(window);
        if status <= best || id == 0 {
            continue;
        }
        let Ok(process) = Handle::process(id) else {
            continue;
        };
        if !process
            .path()
            .is_ok_and(|p| p.as_os_str().eq_ignore_ascii_case(file))
            || !same_user_session(&process, id, session_id, &user)
            || level(&process).ok() != Some(expected)
        {
            continue;
        }
        let app = Match {
            window,
            process,
            id,
        };
        if app.current() {
            found = Some(app);
            best = status;
            if best == State::Visible {
                break;
            }
        }
    }
    Ok(found)
}

pub fn visible_for_file(file: &str) -> Option<(u32, u64)> {
    let app = find(file).ok()??;
    let created = app.process.creation().ok()?;
    (state(app.window) == State::Visible && app.current()).then_some((app.id, created))
}

fn bring_onscreen(h: HWND) -> Result<()> {
    let work = crate::ui::monitor(h, false);
    ensure!(
        work.right > work.left && work.bottom > work.top,
        "无法确定分身显示区域。"
    );
    unsafe {
        yes(SetWindowPos(
            h,
            null_mut(),
            work.left,
            work.top,
            0,
            0,
            SWP_ASYNCWINDOWPOS | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        ))
        .context("无法将原窗口移回分身显示区域")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecoveryAction {
    Restore,
    Move,
    Activate,
    Focused,
    Unresponsive,
    Wait,
}
#[derive(Default)]
struct Recovery {
    // Minimize and move can complete in either order on the foreign thread.
    requested: Vec<RecoveryAction>,
}
impl Recovery {
    fn step(&mut self, state: State, foreground: bool) -> RecoveryAction {
        use RecoveryAction::*;
        let action = match state {
            State::Minimized => Restore,
            State::Offscreen => Move,
            State::Visible if foreground => return Focused,
            State::Visible => Activate,
            State::Hung => return Unresponsive,
            _ => return Wait,
        };
        if self.requested.contains(&action) {
            return Wait;
        }
        self.requested.push(action);
        action
    }
}

pub fn existing(file: &str) -> Result<Option<(u32, u64, bool)>> {
    let Some(app) = find(file)? else {
        return Ok(None);
    };
    let h = app.window;
    // Restoration and foreground changes may complete on another UI thread.
    // Request each only once and verify the result before reporting success.
    let end = Instant::now() + ms(500);
    let mut recovery = Recovery::default();
    loop {
        let status = state(h);
        ensure!(app.current(), "原窗口已关闭，请重试。");
        match recovery.step(status, unsafe { GetForegroundWindow() } == h) {
            RecoveryAction::Unresponsive => bail!("程序已运行，但窗口未响应。请在分身中查看。"),
            RecoveryAction::Move => bring_onscreen(h)?,
            RecoveryAction::Restore => unsafe {
                ShowWindowAsync(h, SW_RESTORE);
            },
            RecoveryAction::Focused => return Ok(Some((app.id, app.process.creation()?, true))),
            RecoveryAction::Activate => request_front(h),
            RecoveryAction::Wait => {}
        }
        if Instant::now() >= end {
            return Ok(Some((app.id, app.process.creation()?, false)));
        }
        pause(15);
    }
}

// A host toolbar click isn't an input event on the child desktop. Only a
// real click inside this short-lived child button asks again for focus.
pub struct SwitchButton {
    h: HWND,
    target: Match,
}
impl Drop for SwitchButton {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.h);
        }
    }
}
impl SwitchButton {
    pub fn new(path: &str, id: u32, created: u64) -> Option<Self> {
        let target = find(path).ok()??;
        if target.id != id || target.process.creation().ok()? != created || !target.current() {
            return None;
        }
        let name = Path::new(path).file_stem()?.to_str()?;
        let label = w(format!("切换到  {}  ›", name.replace('&', "&&")));
        let work = crate::ui::monitor(target.window, false);
        let width = crate::ui::dpi(target.window, 320).min(work.right - work.left - 20);
        if width < 100 {
            return None;
        }
        unsafe {
            let h = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                w("BUTTON").as_ptr(),
                label.as_ptr(),
                WS_POPUP,
                work.right - width - 10,
                work.top + 10,
                width,
                crate::ui::dpi(target.window, 54),
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            if h.is_null() {
                return None;
            }
            ShowWindow(h, SW_SHOWNOACTIVATE);
            Some(Self { h, target })
        }
    }
    pub fn wait(&self, delay: u32) -> bool {
        let end = Instant::now() + ms(delay as u64);
        unsafe {
            loop {
                let mut msg: MSG = zeroed();
                while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    let choose = msg.hwnd == self.h
                        && msg.message == WM_LBUTTONUP
                        && PtInRect(&rect(self.h), msg.pt) != 0;
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                    if choose || IsWindow(self.h) == 0 {
                        if choose
                            && GetForegroundWindow() == self.h
                            && self.target.current()
                            && state(self.target.window) == State::Visible
                        {
                            SetForegroundWindow(self.target.window);
                        }
                        return false;
                    }
                }
                if Instant::now() >= end {
                    return true;
                }
                let remaining = end.saturating_duration_since(Instant::now()).as_millis() as u32;
                MsgWaitForMultipleObjectsEx(
                    0,
                    null(),
                    remaining.max(1),
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn inspect(id: u32, created: u64) -> &'static str {
        inspect_with_focus(id, created, None).as_str()
    }
    #[test]
    fn restoration_requests_are_once_only_even_if_the_window_oscillates() {
        use RecoveryAction::*;
        let mut r = Recovery::default();
        assert_eq!(r.step(State::Waiting, false), Wait);
        assert_eq!(r.step(State::Minimized, false), Restore);
        assert_eq!(r.step(State::Offscreen, false), Move);
        assert_eq!(r.step(State::Visible, false), Activate);
        for state in [State::Offscreen, State::Minimized, State::Visible] {
            assert_eq!(r.step(state, false), Wait);
        }
        assert_eq!(r.step(State::Visible, true), Focused);
        assert_eq!(r.step(State::Hung, true), Unresponsive);
    }
    #[test]
    fn does_not_follow_a_reused_pid() -> Result<()> {
        let created = Handle::process(pid())?.creation()?;
        assert_eq!(inspect(pid(), created - 1), "exited");
        assert_eq!(inspect(pid(), 0), "unknown");
        Ok(())
    }

    #[test]
    fn worker_level_uses_the_actual_process_token() -> Result<()> {
        let (admin, integrity) = level(&Handle::process(pid())?)?;
        assert_eq!(admin, elevated());
        assert!(integrity > 0);
        Ok(())
    }

    #[test]
    fn exited_process_is_not_waiting_for_a_window() -> Result<()> {
        use std::os::windows::io::AsRawHandle;
        let mut child = run_hidden(exe())
            .arg("--list")
            .stdout(Stdio::null())
            .spawn()?;
        let handle = std::mem::ManuallyDrop::new(Handle(child.as_raw_handle()));
        let created = handle.creation()?;
        assert!(child.wait()?.success());
        assert_eq!(inspect(child.id(), created), "exited");
        Ok(())
    }

    #[test]
    #[ignore = "Uses a temporary top-level window on an interactive Windows desktop"]
    fn observes_only_visible_app_windows() -> Result<()> {
        let p = Handle::process(pid())?;
        let created = p.creation()?;
        let file = p.path()?;
        let file = file.to_string_lossy();
        unsafe {
            let h = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w("STATIC").as_ptr(),
                null(),
                WS_POPUP,
                0,
                0,
                60,
                40,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            ensure!(!h.is_null());
            struct Window(HWND);
            impl Drop for Window {
                fn drop(&mut self) {
                    unsafe {
                        DestroyWindow(self.0);
                    }
                }
            }
            let _window = Window(h);
            assert_eq!(inspect(pid(), created), "waiting");
            ShowWindow(h, SW_SHOWNOACTIVATE);
            assert_eq!(inspect(pid(), created), "waiting");
            assert_eq!(existing(&file)?, None);
            SetWindowLongW(h, GWL_EXSTYLE, WS_EX_NOACTIVATE as i32);
            assert_eq!(inspect(pid(), created), "waiting");
            SetWindowLongW(h, GWL_EXSTYLE, 0);
            assert!(matches!(inspect(pid(), created), "background" | "visible"));
            assert_eq!(visible_for_file(&file), Some((pid(), created)));
            let (admin, integrity) = level(&p)?;
            assert!(find_at_level(&file, (!admin, integrity))?.is_none());
            assert!(find_at_level(&file, (admin, integrity + 1))?.is_none());
            assert_eq!(visible_for_file(&format!("{file}.other")), None);
            let outside = GetSystemMetrics(SM_XVIRTUALSCREEN) - 300;
            yes(SetWindowPos(
                h,
                null_mut(),
                outside,
                10,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER,
            ))?;
            assert_eq!(inspect(pid(), created), "offscreen");
            assert_eq!(visible_for_file(&file), None);
            bring_onscreen(h)?;
            assert!(matches!(inspect(pid(), created), "background" | "visible"));
            ShowWindow(h, SW_SHOWMINNOACTIVE);
            assert_eq!(inspect(pid(), created), "minimized");
            assert_eq!(visible_for_file(&file), None);
        }
        Ok(())
    }
}
