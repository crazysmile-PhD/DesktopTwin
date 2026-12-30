//! The checklist keeps the original files. Resolve only checked entries at launch.
use crate::{
    common::*,
    shell_target::{self, Target},
};
use windows_sys::Win32::UI::Controls::Dialogs::*;

pub fn resolve(path: &str) -> Result<(String, Target)> {
    let target = shell_target::resolve(path)
        .context("请选择本机可用的 .exe 文件或指向本机程序的 .lnk 快捷方式。请检查目标路径、启动参数和工作目录。")?;
    // Keep the shortcut's own name. Different shortcuts may start the same
    // executable with different arguments and working directories.
    let name = Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.trim().is_empty())
        .context("无法读取程序或快捷方式的名称。")?;
    Ok((name.to_owned(), target))
}

fn dialog_failure(code: u32) -> Result<Vec<String>> {
    match code {
        0 => Ok(Vec::new()),
        FNERR_BUFFERTOOSMALL => bail!("所选文件的路径总长度过长，请分批添加。"),
        _ => bail!("Windows 文件选择对话框出错（0x{code:08X}）。"),
    }
}

fn original(path: String) -> Result<String> {
    // Apply the same lexical checks to a link as to an executable, without
    // opening the file or changing the original name returned to the caller.
    let valid = match path.rsplit_once('.') {
        Some((base, ext)) if ext.eq_ignore_ascii_case("lnk") => {
            crate::quick_open::executable_name(&format!("{base}.exe"))
        }
        _ => crate::quick_open::executable_name(&path),
    };
    ensure!(valid, "请只选择本机 .exe 程序或 .lnk 快捷方式。");
    Ok(path)
}

fn paths(buffer: &[u16], offset: usize) -> Result<Vec<String>> {
    const INVALID: &str = "无法读取完整的所选文件路径，请重新选择。";
    let mut fields = buffer.split_inclusive(|&c| c == 0);
    let mut next = || {
        fields
            .next()
            .and_then(|s| s.strip_suffix(&[0]))
            .context(INVALID)
    };
    let first = next()?;
    // nFileOffset counts UTF-16 units. For a single selection it points
    // inside the full path. Bytes after that path's NUL are unspecified.
    if offset < first.len() {
        ensure!(
            first
                .iter()
                .rposition(|&c| c == b'\\' as u16)
                .map(|i| i + 1)
                == Some(offset),
            INVALID
        );
        return Ok(vec![original(String::from_utf16(first).context(INVALID)?)?]);
    }
    // Explorer-style multiple selection is directory\0name\0name\0\0.
    ensure!(offset == first.len() + 1, INVALID);
    let mut dir = String::from_utf16(first).context(INVALID)?;
    ensure!(Path::new(&dir).is_absolute(), INVALID);
    if !dir.ends_with('\\') {
        dir.push('\\');
    }
    let mut result = Vec::new();
    loop {
        let field = next()?;
        if field.is_empty() {
            break;
        }
        let name = String::from_utf16(field).context(INVALID)?;
        ensure!(!name.contains(['\\', '/', ':']), INVALID);
        result.push(original(format!("{dir}{name}"))?);
    }
    ensure!(!result.is_empty(), INVALID);
    Ok(result)
}

pub fn choose(owner: HWND) -> Result<Vec<String>> {
    let mut buffer = vec![0u16; 65536];
    let filter = w("程序和快捷方式 (*.exe;*.lnk)\0*.exe;*.lnk\0");
    let title = w("添加程序 · 可多选");
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as _,
        hwndOwner: owner,
        lpstrFile: buffer.as_mut_ptr(),
        nMaxFile: buffer.len() as _,
        lpstrTitle: title.as_ptr(),
        lpstrFilter: filter.as_ptr(),
        nFilterIndex: 1,
        Flags: OFN_EXPLORER
            | OFN_ALLOWMULTISELECT
            | OFN_NODEREFERENCELINKS
            | OFN_PATHMUSTEXIST
            | OFN_FILEMUSTEXIST
            | OFN_NOCHANGEDIR
            | OFN_HIDEREADONLY
            | OFN_DONTADDTORECENT,
        ..Default::default()
    };
    if unsafe { GetOpenFileNameW(&mut dialog) } == 0 {
        return dialog_failure(unsafe { CommDlgExtendedError() });
    }
    paths(&buffer, dialog.nFileOffset as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_path_uses_the_utf16_offset_and_ignores_unused_capacity() {
        let dir = "D:\\桌面 🚀\\";
        let file = format!("{dir}啟動器.LnK");
        let buffer = w(format!("{file}\0ignored.exe\0"));
        assert_eq!(paths(&buffer, dir.encode_utf16().count()).unwrap(), [file]);
    }

    #[test]
    fn multiple_selection_keeps_names_order_spaces_and_shortcuts() {
        for dir in ["C:\\", r"D:\我的工具 🛠"] {
            let mut buffer = w(dir);
            let offset = buffer.len();
            buffer.extend(w("甲 乙.lnk\0App.EXE\0"));
            let base = dir.trim_end_matches('\\');
            assert_eq!(
                paths(&buffer, offset).unwrap(),
                [format!(r"{base}\甲 乙.lnk"), format!(r"{base}\App.EXE")]
            );
        }
    }

    #[test]
    fn malformed_or_ambiguous_selection_rejects_the_whole_batch() {
        let dir = w(r"C:\Tools");
        let offset = dir.len();
        for rest in [
            w(""),
            w("one.exe"), // missing final empty field
            w("one.exe\0..\\second.exe\0"),
            w("one.exe\0D:\\second.exe\0"),
            w("one.exe\0app.cmd\0"),
            vec![0xd800, 0, 0],
        ] {
            let mut buffer = dir.clone();
            buffer.extend(rest);
            assert!(paths(&buffer, offset).is_err());
        }
        assert!(paths(&w(r"C:\Tools\one.exe"), 3).is_err());
        assert!(paths(&w(r"\\server\share\one.exe"), 15).is_err());
        assert!(paths(&[], 0).is_err());
    }

    #[test]
    fn local_executable_keeps_name_and_working_directory() -> Result<()> {
        let path = system("whoami.exe");
        let (name, target) = resolve(path.to_str().unwrap())?;
        assert_eq!(name, "whoami");
        assert_eq!(Path::new(&target.file), path);
        assert_eq!(Path::new(&target.cwd), path.parent().unwrap());
        assert!(target.args.is_empty());
        Ok(())
    }

    #[test]
    fn invalid_selection_is_not_cancellation() {
        assert!(dialog_failure(0).unwrap().is_empty());
        assert!(dialog_failure(FNERR_BUFFERTOOSMALL).is_err());
        assert!(dialog_failure(1).is_err());
        for path in [
            "",
            r"relative.lnk",
            r"C:\sample.url",
            r"C:\app.cmd",
            r"\\server\share\test.exe",
            r"C:\game.exe --argument",
        ] {
            assert!(resolve(path).is_err());
        }
    }

    #[test]
    #[ignore = "Read-only check of an explicit local DT_TEST_PIN_LINK shortcut"]
    fn supplied_shortcut_keeps_its_label_and_complete_command() -> Result<()> {
        let Some(path) = env::var_os("DT_TEST_PIN_LINK") else {
            return Ok(());
        };
        let _sta = crate::com::Apartment::new()?;
        let path = Path::new(&path);
        ensure!(
            path.extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("lnk"))
        );
        let source = path.to_str().context("invalid test shortcut path")?;
        let (label, target) = resolve(source)?;
        assert_eq!(
            Some(label.as_str()),
            path.file_stem().and_then(|s| s.to_str())
        );
        let expected = shell_target::resolve(source).context("invalid test shortcut")?;
        ensure!(target == expected, "shortcut command changed");
        Ok(())
    }
}
