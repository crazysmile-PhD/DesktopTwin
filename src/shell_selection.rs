//! Read the clicked Explorer view in the child worker's STA. A selection is
//! only a hint. Never enumerate folder contents, follow links or invoke verbs.
use crate::{
    agent::owner,
    com::{DISP, Obj, Ptr, Var, slot},
    common::*,
};
use std::os::windows::fs::MetadataExt;
use windows_sys::{
    Win32::{
        Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, GetDriveTypeW, GetLongPathNameW},
        System::Com::{CLSCTX_LOCAL_SERVER, CoCreateInstance},
        UI::Shell::{
            CSIDL_COMMON_DESKTOPDIRECTORY, CSIDL_DESKTOP, CSIDL_DESKTOPDIRECTORY,
            CSIDL_FLAG_DONT_VERIFY, SHGetFolderPathW, SID_STopLevelBrowser, SVGIO_BACKGROUND,
            SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows,
        },
    },
    core::GUID,
};

const WINDOWS: GUID = GUID::from_u128(0x85cb6900_4d95_11cf_960c_0080c7f4ee85);
const PROVIDER: GUID = GUID::from_u128(0x6d5140c1_7436_11ce_8034_00aa006009fa);
const BROWSER: GUID = GUID::from_u128(0x000214e2_0000_0000_c000_000000000046);

fn object(call: impl FnOnce(*mut Ptr) -> i32) -> Option<Obj> {
    let mut p = null_mut();
    let result = call(&mut p);
    (!p.is_null()).then(|| Obj(p)).filter(|_| result == 0)
}

fn shell_windows() -> Option<Obj> {
    object(|out| unsafe {
        CoCreateInstance(
            &ShellWindows,
            null_mut(),
            CLSCTX_LOCAL_SERVER,
            &WINDOWS,
            out,
        )
    })
}

fn class(h: HWND) -> String {
    let mut buf = [0; 64];
    unsafe { GetClassNameW(h, buf.as_mut_ptr(), buf.len() as i32) };
    un(&buf)
}

fn desktop(windows: &Obj) -> Option<Obj> {
    // IShellWindows::FindWindowSW is hidden from ordinary dispatch. Desktop
    // supplies a browser service, not necessarily a Document property.
    type Find =
        unsafe extern "system" fn(Ptr, *mut Var, *mut Var, i32, *mut i32, i32, *mut Ptr) -> i32;
    let mut loc = Var::from(CSIDL_DESKTOP as i32);
    let mut empty = Var::default();
    let mut hwnd = 0;
    object(|out| unsafe {
        slot::<Find>(windows.0, 15)(
            windows.0,
            &mut loc,
            &mut empty,
            SWC_DESKTOP,
            &mut hwnd,
            SWFO_NEEDDISPATCH,
            out,
        )
    })
}

fn active_view(window: Obj, root: HWND, is_desktop: bool) -> Option<(Obj, HWND)> {
    type Service = unsafe extern "system" fn(Ptr, *const GUID, *const GUID, *mut Ptr) -> i32;
    type View = unsafe extern "system" fn(Ptr, *mut Ptr) -> i32;
    type Window = unsafe extern "system" fn(Ptr, *mut HWND) -> i32;
    let provider = window.query(PROVIDER).ok()?;
    // IServiceProvider::QueryService, IShellBrowser::QueryActiveShellView,
    // then IOleWindow::GetWindow on the actual view (tabs can share a frame).
    let browser = object(|out| unsafe {
        slot::<Service>(provider.0, 3)(provider.0, &SID_STopLevelBrowser, &BROWSER, out)
    })?;
    let view = object(|out| unsafe { slot::<View>(browser.0, 15)(browser.0, out) })?;
    let mut h = null_mut();
    if unsafe { slot::<Window>(view.0, 3)(view.0, &mut h) } != 0
        || h.is_null()
        || unsafe { IsWindowVisible(h) } == 0
    {
        return None;
    }
    let frame = unsafe { GetAncestor(h, GA_ROOT) };
    if frame != root
        && !(is_desktop
            && matches!(class(frame).as_str(), "Progman" | "WorkerW")
            && owner(frame) == owner(root))
    {
        return None;
    }
    Some((view, h))
}

fn folder(windows: &Obj, root: HWND) -> Option<(Obj, HWND)> {
    // Only ask for HWNDs until we have the matching Explorer frame. In
    // particular, never ask for selected items in a background tab.
    let count = windows.get("Count").ok()?.int();
    for i in 0..count {
        let Ok(window) = windows.call("Item", &mut [i.into()]).and_then(Var::obj) else {
            continue;
        };
        let Ok(hwnd) = window.get("HWND") else {
            continue;
        };
        let h = hwnd.int() as isize as HWND;
        if (h == root || unsafe { GetAncestor(h, GA_ROOT) } == root)
            && let Some(view) = active_view(window, root, false)
        {
            return Some(view);
        }
    }
    None
}

fn candidate(path: &str) -> bool {
    if let Some(prefix) = path
        .get(..path.len().saturating_sub(4))
        .filter(|p| path[p.len()..].eq_ignore_ascii_case(".lnk"))
    {
        return crate::quick_open::executable_name(&format!("{prefix}.exe"));
    }
    crate::quick_open::executable_name(path)
}

fn local_candidate(path: &str) -> bool {
    candidate(path) && matches!(unsafe { GetDriveTypeW(w(&path[..3]).as_ptr()) }, 2 | 3 | 6)
}

fn desktop_file(id: u32, item: &str) -> Result<Option<String>> {
    // Resolve the configured directory without creating it or probing a
    // redirected network desktop. Only query the exact supplied filename.
    let mut folder = [0u16; 260];
    let status = unsafe {
        SHGetFolderPathW(
            null_mut(),
            (id | CSIDL_FLAG_DONT_VERIFY) as i32,
            null_mut(),
            0,
            folder.as_mut_ptr(),
        )
    };
    ensure!(status == 0);
    let len = folder
        .iter()
        .position(|&c| c == 0)
        .context("desktop path")?;
    let path = PathBuf::from(String::from_utf16(&folder[..len])?).join(item);
    let text = path.to_str().context("desktop path")?;
    ensure!(local_candidate(text));
    let meta = match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    ensure!(meta.is_file() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0);
    // A short DOS alias must not select a differently named desktop item.
    let mut expanded = vec![0u16; 32768];
    let n = unsafe {
        GetLongPathNameW(
            w(text).as_ptr(),
            expanded.as_mut_ptr(),
            expanded.len() as u32,
        )
    } as usize;
    ensure!(n > 0 && n < expanded.len());
    let long = String::from_utf16(&expanded[..n])?;
    ensure!(
        Path::new(&long)
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(item))
    );
    Ok(Some(text.to_owned()))
}

fn unique_desktop_file(
    item: &str,
    lookup: impl Fn(u32, &str) -> Result<Option<String>>,
) -> Option<String> {
    if item.contains(['\\', '/', ':'])
        || item.encode_utf16().count() > 255
        || !candidate(&format!("C:\\{item}"))
    {
        return None;
    }
    // DOS devices remain reserved even with a file extension.
    let base = item.split('.').next()?.trim_end().to_ascii_uppercase();
    if matches!(
        base.as_str(),
        "CON" | "AUX" | "PRN" | "NUL" | "CONIN$" | "CONOUT$"
    ) || base
        .strip_prefix("COM")
        .or_else(|| base.strip_prefix("LPT"))
        .is_some_and(|n| {
            matches!(
                n,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    {
        return None;
    }
    // Fail closed if either lookup failed, even when the other one matched.
    let user = lookup(CSIDL_DESKTOPDIRECTORY, item).ok()?;
    let shared = lookup(CSIDL_COMMON_DESKTOPDIRECTORY, item).ok()?;
    user.xor(shared)
}

/// Resolve a literal desktop filename without guessing an extension or
/// enumerating either desktop directory. The caller still validates the target.
pub fn desktop_path(item: &str) -> Option<String> {
    unique_desktop_file(item, desktop_file)
}

fn selected_items(view: &Obj) -> Option<Obj> {
    type Background = unsafe extern "system" fn(Ptr, u32, *const GUID, *mut Ptr) -> i32;
    // IShellView::GetItemObject(SVGIO_BACKGROUND) exposes ShellFolderView.
    let folder = object(|out| unsafe {
        slot::<Background>(view.0, 15)(view.0, SVGIO_BACKGROUND as u32, &DISP, out)
    })?;
    folder.call("SelectedItems", &mut []).ok()?.obj().ok()
}

fn one_item(view: &Obj) -> Option<String> {
    let items = selected_items(view)?;
    if items.get("Count").ok()?.int() != 1 {
        return None;
    }
    let item = items.call("Item", &mut [0.into()]).ok()?.obj().ok()?;
    if item.get("IsFileSystem").ok()?.int() == 0 || item.get("IsFolder").ok()?.int() != 0 {
        return None;
    }
    let path = item.get("Path").ok()?;
    if path.tag != 8 || path.val == 0 {
        return None;
    }
    // Do not truncate embedded NULs or substitute invalid UTF-16 in a path.
    let text = unsafe {
        let p = path.val as *const u16;
        String::from_utf16(std::slice::from_raw_parts(p, SysStringLen(p) as usize)).ok()?
    };
    local_candidate(&text).then_some(text)
}

pub fn selected(root: HWND) -> Option<String> {
    if root.is_null() || unsafe { GetAncestor(root, GA_ROOT) } != root {
        return None;
    }
    let is_desktop = match class(root).as_str() {
        "WorkerW" | "Progman" => true,
        "CabinetWClass" => false,
        _ => return None,
    };
    let id = owner(root);
    let p = Handle::process(id).ok()?;
    let explorer = system("kernel32.dll")
        .parent()?
        .parent()?
        .join("explorer.exe");
    if session(id).ok()? != session(pid()).ok()?
        || !p
            .path()
            .ok()?
            .as_os_str()
            .eq_ignore_ascii_case(explorer.as_os_str())
        || sid_of(p.token().ok()?.0).ok()? != sid().ok()?
    {
        return None;
    }
    let windows = shell_windows()?;
    let (view, h) = if is_desktop {
        active_view(desktop(&windows)?, root, true)?
    } else {
        folder(&windows, root)?
    };
    let path = one_item(&view)?;
    (p.alive() && owner(root) == id && unsafe { IsWindowVisible(h) } != 0).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "Uses the already-running Explorer desktop without reading any item"]
    fn desktop_view_exposes_selected_items() {
        let root = unsafe { GetShellWindow() };
        if root.is_null() {
            return;
        }
        let _sta = crate::com::Apartment::new().unwrap();
        let windows = shell_windows().expect("IShellWindows");
        let browser = desktop(&windows).expect("FindWindowSW(SWC_DESKTOP)");
        let (view, _) = active_view(browser, root, true).expect("desktop IShellView");
        // Verify the collection interface only. Do not call Count, Item or Path.
        assert!(selected_items(&view).is_some(), "desktop SelectedItems");
    }

    #[test]
    fn desktop_names_must_be_unambiguous_and_literal() {
        for item in [
            "",
            ".lnk",
            "game",
            "app.url",
            "*.exe",
            "test?.lnk",
            r"..\app.exe",
            "dir/app.lnk",
            r"C:\app.lnk",
            "x.exe:stream.lnk",
            "a\0b.exe",
            "NUL.exe",
            "com1.LNK",
            "LPT².lnk",
        ] {
            assert!(
                unique_desktop_file(item, |_, _| panic!("invalid name reached lookup")).is_none()
            );
        }
        for item in ["HoYoPlay.lnk", "BetterGI.EXE", "啟動 程式.LnK"] {
            for id in [CSIDL_DESKTOPDIRECTORY, CSIDL_COMMON_DESKTOPDIRECTORY] {
                let path = format!(r"C:\Desktop\{item}");
                let actual = unique_desktop_file(item, |folder, name| {
                    assert_eq!(name, item);
                    Ok((folder == id).then(|| path.clone()))
                });
                assert_eq!(actual, Some(path));
            }
            assert_eq!(unique_desktop_file(item, |_, _| Ok(None)), None);
            assert_eq!(
                unique_desktop_file(item, |_, _| Ok(Some(item.into()))),
                None
            );
            assert_eq!(
                unique_desktop_file(item, |id, _| {
                    ensure!(id != CSIDL_COMMON_DESKTOPDIRECTORY);
                    Ok(Some(item.into()))
                }),
                None
            );
        }
    }
    #[test]
    fn accepts_only_drive_qualified_links_and_executables() {
        for good in [
            r"C:\Tools\BetterGI.exe",
            r"D:\桌面\啟動器.LnK",
            r"C:\A B.EXE",
        ] {
            assert!(candidate(good), "{good}");
        }
        for bad in [
            "",
            "💡x",
            "x.lnk",
            r"C:\bad.lnk.exe.txt",
            r"\\host\share\game.lnk",
            r"C:\..\app.exe",
            r"C:\x.exe:ads.lnk",
            r"C:\foo.lnk /x",
            r"C:\game.url",
            "C:\\foo\0bar.lnk",
            "C:\\test\u{202e}.exe",
        ] {
            assert!(!candidate(bad), "{bad}");
        }
    }
    #[test]
    fn ignores_missing_window_without_asking_the_shell() {
        assert_eq!(selected(null_mut()), None);
    }
}
