//! Inspect a single Explorer selection in the child worker's COM apartment.
//! No ShellExecute, shortcut repair, activation, or write to the target.
use crate::{
    com::{Obj, Ptr, slot},
    common::*,
};
use std::os::windows::fs::MetadataExt;
use windows_sys::{
    Win32::{
        Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, GetDriveTypeW, WIN32_FIND_DATAW},
        System::{
            ApplicationInstallationAndServicing::*,
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, STGM_READ},
            Environment::ExpandEnvironmentStringsW,
            SystemServices::RunlevelInformationInActivationContext,
            WindowsProgramming::{
                ACTCTX_FLAG_RESOURCE_NAME_VALID, DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE,
            },
        },
        UI::Shell::{
            SLDF_FORCE_UNCNAME, SLDF_HAS_DARWINID, SLDF_RUNAS_USER, SLGP_RAWPATH, ShellLink,
        },
    },
    core::GUID,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Target {
    pub file: String,
    pub args: String,
    pub cwd: String,
    pub needs_admin: bool,
}

fn clear_text(s: &str) -> bool {
    !s.chars().any(|c| {
        c.is_control()
            || matches!(c,
        '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    })
}

fn local(path: &str, directory: bool) -> Option<()> {
    let b = path.as_bytes();
    if b.len() < 3
        || !b[0].is_ascii_alphabetic()
        || &b[1..3] != b":\\"
        || !clear_text(path)
        || path[3..].contains([':', '/', '"', '<', '>', '|', '?', '*'])
        || (path.len() > 3
            && path[3..]
                .split('\\')
                .any(|s| s.is_empty() || s.ends_with([' ', '.'])))
    {
        return None;
    }
    // Check the drive before attempting file I/O, then reject junctions from
    // the root down so a mapped drive or reparse point cannot redirect us.
    if !matches!(
        unsafe { GetDriveTypeW(w(&path[..3]).as_ptr()) },
        DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK
    ) {
        return None;
    }
    let path = Path::new(path);
    for part in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let meta = fs::symlink_metadata(part).ok()?;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || !(if directory || part != path {
                meta.is_dir()
            } else {
                meta.is_file()
            })
        {
            return None;
        }
    }
    Some(())
}

fn expand(value: String) -> Option<String> {
    if !clear_text(&value) {
        return None;
    }
    if !value.contains('%') {
        return Some(value);
    }
    let mut buf = vec![0u16; 32768];
    let n =
        unsafe { ExpandEnvironmentStringsW(w(value).as_ptr(), buf.as_mut_ptr(), buf.len() as u32) }
            as usize;
    if n == 0 || n > buf.len() {
        return None;
    }
    let value = String::from_utf16(&buf[..n - 1]).ok()?;
    (!value.contains('%')).then_some(value)
}

const LINK_W: GUID = GUID::from_u128(0x000214f9_0000_0000_c000_000000000046);
const PERSIST_FILE: GUID = GUID::from_u128(0x0000010b_0000_0000_c000_000000000046);
const DATA_LIST: GUID = GUID::from_u128(0x45e2b4ae_b1c3_11d0_b92f_00a0c90312e1);

fn shell_link() -> Option<Obj> {
    let mut raw = null_mut();
    let result = unsafe {
        CoCreateInstance(
            &ShellLink,
            null_mut(),
            CLSCTX_INPROC_SERVER,
            &LINK_W,
            &mut raw,
        )
    };
    if result != S_OK || raw.is_null() {
        return None;
    }
    Some(Obj(raw))
}

fn field(link: &Obj, index: usize) -> Option<String> {
    let mut text = vec![0u16; 32768];
    let n = text.len() as i32;
    let rc = unsafe {
        match index {
            // IShellLinkW::GetPath. Do not call Resolve, which may search or update the link.
            3 => slot::<
                unsafe extern "system" fn(Ptr, *mut u16, i32, *mut WIN32_FIND_DATAW, u32) -> i32,
            >(link.0, 3)(
                link.0,
                text.as_mut_ptr(),
                n,
                null_mut(),
                SLGP_RAWPATH as u32,
            ),
            // GetWorkingDirectory and GetArguments.
            8 | 10 => slot::<unsafe extern "system" fn(Ptr, *mut u16, i32) -> i32>(link.0, index)(
                link.0,
                text.as_mut_ptr(),
                n,
            ),
            _ => return None,
        }
    };
    let end = text.iter().position(|c| *c == 0)?;
    if rc == S_FALSE && index != 3 && end == 0 {
        return Some(String::new());
    }
    if rc != S_OK || end + 1 == text.len() {
        return None;
    }
    String::from_utf16(&text[..end]).ok()
}

fn link_target(link: &Obj) -> Option<Target> {
    let data = link.query(DATA_LIST).ok()?;
    let mut flags = 0;
    let get_flags = unsafe { slot::<unsafe extern "system" fn(Ptr, *mut u32) -> i32>(data.0, 6) };
    if unsafe { get_flags(data.0, &mut flags) } != S_OK
        || flags & (SLDF_HAS_DARWINID | SLDF_FORCE_UNCNAME) as u32 != 0
    {
        return None;
    }
    Some(Target {
        file: expand(field(link, 3)?)?,
        cwd: expand(field(link, 8)?)?,
        args: field(link, 10)?,
        needs_admin: flags & SLDF_RUNAS_USER as u32 != 0,
    })
}

fn shortcut(path: &str) -> Option<Target> {
    let link = shell_link()?;
    let persist = link.query(PERSIST_FILE).ok()?;
    let load =
        unsafe { slot::<unsafe extern "system" fn(Ptr, *const u16, u32) -> i32>(persist.0, 5) };
    if unsafe { load(persist.0, w(path).as_ptr(), STGM_READ) } != S_OK {
        return None;
    }
    link_target(&link)
}

fn run_as_admin(flags: &str) -> bool {
    flags
        .split_whitespace()
        .any(|v| v.eq_ignore_ascii_case("RUNASADMIN"))
}

fn compatibility(file: &str) -> bool {
    const LAYERS: &str = r"Software\Microsoft\Windows NT\CurrentVersion\AppCompatFlags\Layers";
    [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
        .into_iter()
        .any(|h| {
            RegKey::predef(h)
                .open_subkey_with_flags(LAYERS, KEY_READ)
                .and_then(|k| k.get_value::<String, _>(file))
                .is_ok_and(|v| run_as_admin(&v))
        })
}

// Let Windows parse the executable's manifest resource #1 without activating it.
fn manifest(file: &str) -> Option<bool> {
    let source = w(file);
    let spec = ACTCTXW {
        cbSize: size_of::<ACTCTXW>() as u32,
        dwFlags: ACTCTX_FLAG_RESOURCE_NAME_VALID,
        lpSource: source.as_ptr(),
        lpResourceName: 1 as _,
        ..Default::default()
    };
    unsafe {
        let ctx = CreateActCtxW(&spec);
        if ctx == INVALID_HANDLE_VALUE {
            return match GetLastError() {
                ERROR_RESOURCE_TYPE_NOT_FOUND
                | ERROR_RESOURCE_NAME_NOT_FOUND
                | ERROR_RESOURCE_DATA_NOT_FOUND => Some(false),
                _ => None,
            };
        }
        let mut info = ACTIVATION_CONTEXT_RUN_LEVEL_INFORMATION::default();
        let ok = QueryActCtxW(
            0,
            ctx,
            null(),
            RunlevelInformationInActivationContext as u32,
            (&mut info as *mut ACTIVATION_CONTEXT_RUN_LEVEL_INFORMATION).cast(),
            size_of::<ACTIVATION_CONTEXT_RUN_LEVEL_INFORMATION>(),
            null_mut(),
        );
        ReleaseActCtx(ctx);
        (ok != 0).then_some(info.RunLevel == ACTCTX_RUN_LEVEL_REQUIRE_ADMIN)
    }
}

fn clear_args(args: &str) -> bool {
    if !clear_text(args) || args.contains(r"\\") || args.contains(r"/\") || args.contains(r"\/") {
        return false;
    }
    // Accept explicit web URLs, but not network paths using either separator.
    args.match_indices("//").all(|(i, _)| {
        let prefix = &args.as_bytes()[..i];
        [b"https:".as_slice(), b"http:"].iter().any(|scheme| {
            prefix.len() >= scheme.len()
                && prefix[prefix.len() - scheme.len()..].eq_ignore_ascii_case(scheme)
                && args
                    .as_bytes()
                    .get(i + 2)
                    .is_some_and(|c| !matches!(*c, b'/' | b'\\' | b'"' | b' '))
        })
    })
}

/// Both the worker and host validate the same visible, fully expanded fields.
pub fn valid_request(file: &str, args: &str, cwd: &str) -> bool {
    [file, args, cwd]
        .into_iter()
        .flat_map(str::encode_utf16)
        .take(1001)
        .count()
        <= 1000
        && crate::quick_open::executable_name(file)
        && clear_args(args)
        && local(file, false).is_some()
        && local(cwd, true).is_some()
}

pub fn resolve(path: &str) -> Option<Target> {
    let ext = Path::new(path).extension()?.to_str()?;
    let mut target = if ext.eq_ignore_ascii_case("lnk") {
        local(path, false)?;
        shortcut(path)?
    } else if ext.eq_ignore_ascii_case("exe") {
        Target {
            file: path.to_owned(),
            args: String::new(),
            cwd: String::new(),
            needs_admin: false,
        }
    } else {
        return None;
    };
    if target.cwd.is_empty() {
        target.cwd = Path::new(&target.file).parent()?.to_str()?.to_owned();
    } else if target.cwd.len() > 3 && target.cwd.ends_with('\\') {
        target.cwd.pop();
    }
    if !valid_request(&target.file, &target.args, &target.cwd) {
        return None;
    }
    target.needs_admin = target.needs_admin
        || compatibility(&target.file)
        || crate::hoyoplay::core_for(&target.file).is_some()
        || manifest(&target.file)?;
    Some(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "Read-only checks of explicitly supplied local executables and shortcuts"]
    fn supplied_local_selections() -> Result<()> {
        let _apt = crate::com::Apartment::new()?;
        for (name, expected) in [
            ("DT_TEST_ADMIN_ITEMS", true),
            ("DT_TEST_NORMAL_ITEMS", false),
        ] {
            let Some(paths) = env::var_os(name) else {
                continue;
            };
            for path in env::split_paths(&paths) {
                let timer = Instant::now();
                let target = resolve(path.to_str().context("test path")?)
                    .context("could not resolve selection")?;
                println!(
                    "{} admin={} ({} ms)",
                    path.file_name().unwrap().to_string_lossy(),
                    target.needs_admin,
                    timer.elapsed().as_millis()
                );
                assert_eq!(target.needs_admin, expected);
                assert!(valid_request(&target.file, &target.args, &target.cwd));
            }
        }
        Ok(())
    }
    #[test]
    fn rejects_ambiguous_and_remote_selections() {
        for path in [
            r"..\test.lnk",
            r"\\server\share\test.exe",
            r"\\?\C:\app.exe",
            r"C:\Windows\..\app.lnk",
            r"C:\file:stream.exe",
            r"C:\app.exe --open",
            r"C:\test.url",
            "C:\\bad\r\n.exe",
            "C:\\b\u{202e}ad.lnk",
        ] {
            assert_eq!(resolve(path), None, "{path:?}");
        }
    }

    #[test]
    fn compatibility_requires_a_whole_flag() {
        assert!(run_as_admin("~ WIN8RTM RunAsAdmin HIGHDPIAWARE"));
        assert!(!run_as_admin("~ RUNASINVOKER NOTRUNASADMIN"));
    }

    #[test]
    fn direct_exe_uses_its_folder_and_shares_request_checks() {
        let path = system("whoami.exe");
        let file = path.to_str().unwrap();
        let cwd = path.parent().unwrap().to_str().unwrap();
        let target = resolve(file).unwrap();
        assert_eq!(target.file, file);
        assert_eq!(target.cwd, cwd);
        assert!(target.args.is_empty());
        assert!(valid_request(
            file,
            r#"--url "https://example.org/a?q=1&v=2""#,
            cwd
        ));
        for args in [
            r"--open=\\server\share",
            r"//server/share",
            "a\nb",
            "a\u{2066}b",
        ] {
            assert!(!valid_request(file, args, cwd));
        }
        assert!(!valid_request(file, &"😀".repeat(500), cwd));
        for dir in [r"\\server\share", ".", "", file] {
            assert!(!valid_request(file, "", dir));
        }
    }

    #[test]
    fn reads_shortcut_without_saving_or_executing() -> Result<()> {
        use crate::com::{Apartment, hr};
        let _apartment = Apartment::new()?;
        let link = shell_link().unwrap();
        let path = system("whoami.exe");
        let file = path.to_str().unwrap();
        let args = r#"--label "測試 1" --count=2"#;
        unsafe {
            type Set = unsafe extern "system" fn(Ptr, *const u16) -> i32;
            for (index, value) in [(20, file), (9, r"%SystemRoot%\System32"), (11, args)] {
                hr(slot::<Set>(link.0, index)(link.0, w(value).as_ptr()))?;
            }
            let data = link.query(DATA_LIST)?;
            let mut flags = 0u32;
            hr(slot::<unsafe extern "system" fn(Ptr, *mut u32) -> i32>(
                data.0, 6,
            )(data.0, &mut flags))?;
            hr(slot::<unsafe extern "system" fn(Ptr, u32) -> i32>(
                data.0, 7,
            )(data.0, flags | SLDF_RUNAS_USER as u32))?;
        }
        let target = link_target(&link).unwrap();
        assert!(target.needs_admin);
        assert!(target.file.eq_ignore_ascii_case(file));
        assert!(
            target
                .cwd
                .eq_ignore_ascii_case(path.parent().unwrap().to_str().unwrap())
        );
        assert_eq!(target.args, args);
        Ok(())
    }
}
