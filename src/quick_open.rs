//! Shell errors are observed in the user's own child desktop only. A hint is
//! never authorization. The main window verifies the path and asks the user.
use crate::{bridge::Pipe, common::*};
use std::collections::HashSet;
use windows_sys::Win32::UI::Accessibility::*;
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
// Reject command lines, device/UNC paths, alternate streams and bidi control
// characters. Only one drive-qualified regular executable may be proposed.
pub fn executable_name(p: &str) -> bool {
    let b = p.as_bytes();
    b.len() > 7
        && b[0].is_ascii_alphabetic()
        && b[1..3] == *b":\\"
        && !p[3..].contains([':', '/', '"', '<', '>', '|', '?', '*'])
        && !p
            .chars()
            .any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        && p[3..]
            .split('\\')
            .all(|part| !part.is_empty() && !part.ends_with([' ', '.']))
        && p.to_ascii_lowercase().ends_with(".exe")
}
pub fn check(file: &str) -> Result<()> {
    ensure!(
        executable_name(file) && Path::new(file).is_file(),
        "请选择本机可用的 .exe 文件"
    );
    let drive = w(&file[..3]);
    let kind = unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(drive.as_ptr()) };
    ensure!(matches!(kind, 2 | 3 | 6), "请输入本机程序路径");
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
pub(crate) fn class(h: HWND) -> String {
    let mut b = [0u16; 80];
    unsafe {
        GetClassNameW(h, b.as_mut_ptr(), b.len() as _);
    }
    un(&b)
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
fn inspect(h: HWND, id: u32) -> Option<(ShellError, Option<String>)> {
    unsafe {
        if h.is_null()
            || GetForegroundWindow() != h
            || IsWindowVisible(h) == 0
            || class(h) != "#32770"
        {
            return None;
        }
        let owner = crate::agent::owner(h);
        if session(owner).ok() != Some(id) {
            return None;
        }
        let path = Handle::process(owner).ok()?.path().ok()?;
        let explorer = system("kernel32.dll")
            .parent()?
            .parent()?
            .join("explorer.exe");
        if !path
            .to_string_lossy()
            .eq_ignore_ascii_case(&explorer.to_string_lossy())
        {
            return None;
        }
        let mut title = [0u16; 2048];
        GetWindowTextW(h, title.as_mut_ptr(), title.len() as _);
        let mut body = String::new();
        EnumChildWindows(h, Some(collect), &mut body as *mut String as _);
        candidate(&un(&title), &body)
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
fn first_hint<T>(
    seen: &mut HashSet<usize>,
    window: usize,
    event: u32,
    inspect: impl FnOnce() -> Option<T>,
) -> Option<T> {
    if event == EVENT_SYSTEM_DIALOGEND {
        seen.remove(&window);
        return None;
    }
    if seen.contains(&window) {
        return None;
    }
    let hint = inspect()?;
    seen.insert(window);
    Some(hint)
}
pub fn observe(mut pipe: Pipe, id: u32) -> Result<()> {
    ensure!(
        session(pid())? == id && !elevated(),
        "Not a standard child worker"
    );
    unsafe {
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
        let _click =
            crate::shell_click::install(id).map_err(|e| log(format!("桌面双击识别不可用 {e:#}")));
        let mut seen = HashSet::new();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.message == crate::shell_click::OPEN {
                if let Some(request) = crate::shell_click::take()
                    && pipe.send(&request, Instant::now() + ms(1500)).is_err()
                {
                    break;
                }
            } else if msg.message == INSPECT {
                // Prune stale handles if a dialog did not emit a matching end event.
                seen.retain(|&h| IsWindow(h as HWND) != 0);
                if let Some((error, file)) =
                    first_hint(&mut seen, msg.wParam, msg.lParam as u32, || {
                        inspect(msg.wParam as HWND, id)
                    })
                {
                    let elevation = error == ShellError::Elevation;
                    // Never send the dialog text outside the child session.
                    if pipe
                        .send(
                            &json!({"file":file,"elevation":elevation}),
                            Instant::now() + ms(2000),
                        )
                        .is_err()
                    {
                        break;
                    }
                }
            } else {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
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
    fn prompt_once_per_dialog_lifetime() {
        let mut seen = HashSet::new();
        let mut event = |window, kind, hint| first_hint(&mut seen, window, kind, || hint);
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
