//! Shell errors are observed in the user's own child desktop only. A hint is
//! never authorization. The main window verifies the path and asks the user.
use crate::{
    agent::{class, owner},
    bridge::Pipe,
    common::*,
    shell_click,
};
use std::collections::HashMap;
use windows_sys::Win32::{
    Storage::FileSystem::GetDriveTypeW,
    System::WindowsProgramming::{DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE},
    UI::Accessibility::*,
};
const INSPECT: u32 = WM_APP + 76;
#[derive(Debug, PartialEq, Eq)]
enum ShellError {
    Unsupported,
    Elevation,
}
fn normalized(s: &str) -> String {
    s.chars()
        .filter(|c| {
            !c.is_whitespace() && !matches!(c, '。' | '.' | '，' | ',' | '！' | '!' | '：' | ':')
        })
        .flat_map(char::to_lowercase)
        .collect()
}
fn shell_error(body: &str) -> Option<ShellError> {
    let s = normalized(body);
    if [
        "不支持该请求",
        "不支持此请求",
        "不支持这种请求",
        "不支援這個請求",
        "不支援此請求",
        "不支援這項要求",
        "不支援該要求",
        "不支援此要求",
        "不支援這個要求",
        "不支援要求",
        "不支援的要求",
        "therequestisnotsupported",
    ]
    .iter()
    .any(|v| s.contains(v))
    {
        return Some(ShellError::Unsupported);
    }
    // A path or other text containing these words is not an elevation error.
    body.lines()
        .any(|line| {
            matches!(
                normalized(line).as_str(),
                "请求的操作需要提升"
                    | "要求的作業需要提高權限"
                    | "要求的作業需要提升的權限"
                    | "要求的作業需要提升權限"
                    | "therequestedoperationrequireselevation"
            )
        })
        .then_some(ShellError::Elevation)
}
// Keep lexical checks separate from disk access: the picker and control
// client can validate a name without touching a remote drive.
pub fn drive_tail(p: &str) -> Option<&str> {
    let b = p.as_bytes();
    (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1..3] == *b":\\").then(|| &p[3..])
}
pub fn valid_tail(tail: &str) -> bool {
    !tail.contains([':', '/', '"', '<', '>', '|', '?', '*'])
        && tail
            .split('\\')
            .all(|part| !part.is_empty() && !part.ends_with([' ', '.']))
}
fn program_ext(tail: &str) -> Option<&str> {
    let (base, ext) = tail.rsplit_once('.')?;
    let hidden = tail
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'));
    (!base.is_empty() && !hidden && valid_tail(tail)).then_some(ext)
}
pub fn program_tail(tail: &str) -> bool {
    program_ext(tail)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe") || ext.eq_ignore_ascii_case("lnk"))
}
pub fn program_name(path: &str) -> bool {
    drive_tail(path).is_some_and(program_tail)
}
pub fn executable_name(path: &str) -> bool {
    drive_tail(path)
        .and_then(program_ext)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
}
pub fn local_drive(path: &str) -> bool {
    path.get(..3).is_some_and(|root| {
        matches!(
            unsafe { GetDriveTypeW(w(root).as_ptr()) },
            DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK
        )
    })
}
pub fn check(file: &str) -> Result<()> {
    ensure!(
        executable_name(file) && Path::new(file).is_file(),
        "请选择本机可用的 .exe 文件"
    );
    ensure!(local_drive(file), "请输入本机程序路径");
    Ok(())
}
fn candidate(title: &str, body: &str) -> Option<(ShellError, Option<String>)> {
    let error = shell_error(body)?;
    let mut path: Option<&str> = None;
    for line in title.lines().chain(body.lines()) {
        let name = line.trim().trim_matches('"');
        if executable_name(name) {
            if path.is_some_and(|old| !old.eq_ignore_ascii_case(name)) {
                return Some((error, None));
            }
            path = Some(name);
        }
    }
    Some((error, path.map(str::to_owned)))
}
pub fn explorer(process: u32, session_id: u32) -> Option<Handle> {
    let handle = Handle::process(process).ok()?;
    if session(process).ok()? != session_id {
        return None;
    }
    let expected = system("").parent()?.join("explorer.exe");
    handle
        .path()
        .ok()?
        .as_os_str()
        .eq_ignore_ascii_case(expected.as_os_str())
        .then_some(handle)
}
unsafe extern "system" fn collect(h: HWND, state: isize) -> i32 {
    let out = unsafe { &mut *(state as *mut String) };
    if out.len() > 8192 {
        return 0;
    }
    if class(h) != "Static" {
        return 1;
    }
    let mut data = [0u16; 2048];
    let mut len = 0;
    if unsafe {
        SendMessageTimeoutW(
            h,
            WM_GETTEXT,
            data.len(),
            data.as_mut_ptr() as isize,
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            60,
            &mut len,
        )
    } != 0
        && len != 0
    {
        out.push_str(&un(&data));
        out.push('\n');
    }
    1
}
fn inspect(h: HWND, id: u32) -> Option<Json> {
    unsafe {
        if h.is_null()
            || GetForegroundWindow() != h
            || IsWindowVisible(h) == 0
            || class(h) != "#32770"
        {
            return None;
        }
        let _explorer = explorer(owner(h), id)?;
        let mut title = [0u16; 2048];
        GetWindowTextW(h, title.as_mut_ptr(), title.len() as _);
        let mut body = String::new();
        EnumChildWindows(h, Some(collect), &mut body as *mut String as _);
        // Never send the dialog text outside the child session.
        let (error, file) = candidate(&un(&title), &body)?;
        Some(json!({"file":file,"elevation":error == ShellError::Elevation}))
    }
}
unsafe extern "system" fn notice(
    _: HWINEVENTHOOK,
    event: u32,
    h: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    if !h.is_null() {
        unsafe {
            PostThreadMessageW(GetCurrentThreadId(), INSPECT, h as _, event as _);
        }
    }
}
// Foreground can return to the same dialog after the user answers our prompt.
// Remember only recognized errors, so an early notification can be retried.
#[derive(Default)]
enum Dialog {
    #[default]
    Inspecting,
    Reported,
}
#[derive(Default)]
struct Dialogs(HashMap<usize, Dialog>);
impl Dialogs {
    fn prune(&mut self, exists: impl Fn(usize) -> bool) {
        self.0.retain(|h, _| exists(*h))
    }
    fn notice<T>(
        &mut self,
        window: usize,
        event: u32,
        inspect: impl FnOnce() -> Option<T>,
    ) -> Option<T> {
        if event == EVENT_SYSTEM_DIALOGEND {
            self.0.remove(&window);
            return None;
        }
        let state = self.0.entry(window).or_default();
        match state {
            Dialog::Reported => None,
            Dialog::Inspecting => {
                let hint = inspect()?;
                *state = Dialog::Reported;
                Some(hint)
            }
        }
    }
}
pub fn observe(mut pipe: Pipe, id: u32, stop: HANDLE) -> Result<()> {
    ensure!(
        session(pid())? == id && !elevated(),
        "Not a standard child worker"
    );
    unsafe {
        if WaitForSingleObject(stop, 0) == WAIT_OBJECT_0 {
            return Ok(());
        }
        let mut msg: MSG = zeroed();
        PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE);
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        let hooks = [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_SYSTEM_DIALOGSTART, EVENT_SYSTEM_DIALOGEND),
        ]
        .map(|(first, last)| SetWinEventHook(first, last, null_mut(), Some(notice), 0, 0, flags));
        ensure!(
            hooks.iter().any(|h| !h.is_null()),
            "Shell notifications unavailable"
        );
        let _click = shell_click::install(id).map_err(|e| log(format!("桌面双击识别不可用 {e:#}")));
        let mut seen = Dialogs::default();
        while MsgWaitForMultipleObjectsEx(1, &stop, INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
            == WAIT_OBJECT_0 + 1
        {
            if PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) == 0 {
                continue;
            }
            if msg.message == WM_QUIT {
                break;
            }
            let (request, timeout) = match msg.message {
                shell_click::OPEN => (shell_click::take(), 1500),
                INSPECT => {
                    // Prune stale handles if a dialog did not emit a matching end event.
                    seen.prune(|h| IsWindow(h as HWND) != 0);
                    let hint = seen.notice(msg.wParam, msg.lParam as u32, || {
                        inspect(msg.wParam as HWND, id)
                    });
                    (hint, 2000)
                }
                _ => {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                    continue;
                }
            };
            if let Some(request) = request
                && pipe.send(&request, Instant::now() + ms(timeout)).is_err()
            {
                break;
            }
        }
        for h in hooks {
            if !h.is_null() {
                UnhookWinEvent(h);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn multilingual_shell_errors() {
        for s in [
            "不支援此要求。",
            "不支持该请求。",
            "不支援這個請求",
            "The request is not supported.",
        ] {
            assert_eq!(
                candidate(r"C:\Games\Demo App.exe", s),
                Some((
                    ShellError::Unsupported,
                    Some(r"C:\Games\Demo App.exe".into())
                ))
            );
        }
        assert_eq!(
            candidate("Explorer", "Unsupported request for printer"),
            None
        );
        assert_eq!(
            candidate("", "不支持该请求。"),
            Some((ShellError::Unsupported, None))
        );
    }
    #[test]
    fn elevation_requires_an_explicit_message() {
        for s in [
            "请求的操作需要提升。",
            "要求的作業需要提高權限。",
            "要求的作業需要提升的權限。",
            "The requested operation requires elevation.",
        ] {
            assert_eq!(
                candidate("Explorer", &format!("C:\\Games\\test.exe\r\n{s}")),
                Some((ShellError::Elevation, Some(r"C:\Games\test.exe".into())))
            );
        }
        assert_eq!(candidate("Explorer", r"C:\请求的操作需要提升.exe"), None);
        assert_eq!(
            candidate("Explorer", "不支持该请求。\r\n请求的操作需要提升。"),
            Some((ShellError::Unsupported, None))
        );
    }
    #[test]
    fn a_missing_dialog_end_does_not_silence_a_recycled_handle() {
        let mut seen = Dialogs::default();
        let kind = EVENT_SYSTEM_FOREGROUND;
        assert_eq!(seen.notice(5, kind, || Some(1)), Some(1));
        assert_eq!(seen.notice(5, kind, || panic!()), None::<u32>);
        seen.prune(|h| h != 5);
        assert_eq!(seen.notice(5, kind, || None::<u32>), None);
        assert_eq!(seen.notice(5, kind, || Some(2)), Some(2));
    }
    #[test]
    fn prompt_once_per_dialog_lifetime() {
        let mut seen = Dialogs::default();
        let mut event = |window, kind, hint| seen.notice(window, kind, || hint);
        assert_eq!(event(1, EVENT_SYSTEM_DIALOGSTART, None), None);
        assert_eq!(event(1, EVENT_SYSTEM_FOREGROUND, Some(1)), Some(1));
        assert_eq!(event(2, EVENT_SYSTEM_DIALOGSTART, Some(2)), Some(2));
        assert_eq!(event(1, EVENT_SYSTEM_FOREGROUND, Some(1)), None);
        assert_eq!(event(1, EVENT_SYSTEM_DIALOGEND, Some(1)), None);
        assert_eq!(event(1, EVENT_SYSTEM_DIALOGSTART, Some(3)), Some(3));
        assert_eq!(event(2, EVENT_SYSTEM_FOREGROUND, Some(2)), None);
    }
    #[test]
    fn no_implicit_arguments_or_network_targets() {
        for p in [
            r"C:\app.exe -a",
            r"C:\..\app.exe",
            r"\\server\share\file.exe",
            r"\\?\C:\foo.exe",
            r"C:\foo.lnk",
            r"C:\data:app.exe",
            r"program.exe",
            "C:\\f\u{202e}oo.exe",
        ] {
            assert!(!executable_name(p), "{p}")
        }
        assert_eq!(
            candidate("Explorer", "C:\\Games\\test.exe\r\n不支持该请求。"),
            Some((ShellError::Unsupported, Some(r"C:\Games\test.exe".into())))
        );
        assert_eq!(
            candidate(r"C:\A.exe", "D:\\B.exe\n不支持该请求。"),
            Some((ShellError::Unsupported, None))
        );
    }
}
