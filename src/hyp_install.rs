//! Recognize only the system-wide HoYoPlay installation. Never execute its code.
use crate::common::*;
use std::os::windows::fs::MetadataExt;
use windows_sys::Win32::{
    Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, GetDriveTypeW, GetFileVersionInfoSizeW, GetFileVersionInfoW,
        VS_FFI_SIGNATURE, VS_FIXEDFILEINFO, VerQueryValueW,
    },
    UI::Shell::{CSIDL_PROGRAM_FILES, SHGetFolderPathW},
};

fn program_files() -> Result<PathBuf> {
    let mut buf = [0u16; 260];
    let hr = unsafe {
        SHGetFolderPathW(
            null_mut(),
            CSIDL_PROGRAM_FILES as i32,
            null_mut(),
            0,
            buf.as_mut_ptr(),
        )
    };
    ensure!(hr == 0, "无法获取系统 Program Files 目录");
    let path = PathBuf::from(String::from_utf16(
        &buf[..buf.iter().position(|v| *v == 0).context("目录过长")?],
    )?);
    let root = path.ancestors().last().context("缺少驱动器")?;
    ensure!(
        path.is_absolute()
            && root.as_os_str().len() == 3
            && unsafe { GetDriveTypeW(w(root.to_str().context("目录无效")?).as_ptr()) } == 3,
        "需要本机固定磁盘"
    );
    Ok(path)
}

fn checked_file(path: &Path) -> Result<&str> {
    ensure!(path.is_absolute(), "需要绝对路径");
    // Walk from the root down, never traversing a junction to inspect its children.
    for part in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let meta = fs::symlink_metadata(part)?;
        ensure!(
            meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "不支持重解析点"
        );
        ensure!(
            if part == path {
                meta.is_file()
            } else {
                meta.is_dir()
            },
            "安装路径无效"
        );
    }
    path.to_str().context("路径编码无效")
}

fn version(path: &str) -> Result<String> {
    let name = w(path);
    unsafe {
        let size = GetFileVersionInfoSizeW(name.as_ptr(), null_mut());
        ensure!((1..=1024 * 1024).contains(&size), "启动器版本信息无效");
        let mut data = vec![0u8; size as usize];
        yes(GetFileVersionInfoW(
            name.as_ptr(),
            0,
            size,
            data.as_mut_ptr().cast(),
        ))?;
        let (mut ptr, mut len) = (null_mut(), 0);
        yes(VerQueryValueW(
            data.as_ptr().cast(),
            w("\\").as_ptr(),
            &mut ptr,
            &mut len,
        ))?;
        ensure!(!ptr.is_null() && len as usize >= size_of::<VS_FIXEDFILEINFO>());
        let info = ptr.cast::<VS_FIXEDFILEINFO>().read_unaligned();
        ensure!(info.dwSignature == VS_FFI_SIGNATURE as u32);
        let (hi, lo) = (info.dwFileVersionMS, info.dwFileVersionLS);
        ensure!(hi != 0 || lo != 0);
        Ok(format!(
            "{}.{}.{}.{}",
            hi >> 16,
            hi & 65535,
            lo >> 16,
            lo & 65535
        ))
    }
}

// Accept only the known, minimal HYP manifest. Fail closed on comments,
// contradictory levels or an unfamiliar schema instead of searching for a word.
fn requires_admin(xml: &str) -> bool {
    xml.trim_start_matches('\u{feff}')
        .trim_end_matches('\0')
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .eq([
            "<?xml version='1.0' encoding='UTF-8' standalone='yes'?>",
            "<assembly xmlns='urn:schemas-microsoft-com:asm.v1' manifestVersion='1.0'>",
            r#"<trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">"#,
            "<security>",
            "<requestedPrivileges>",
            "<requestedExecutionLevel level='requireAdministrator' uiAccess='false' />",
            "</requestedPrivileges>",
            "</security>",
            "</trustInfo>",
            "</assembly>",
        ])
}

fn check_manifest(path: &str) -> Result<()> {
    struct DataFile(HMODULE);
    impl Drop for DataFile {
        fn drop(&mut self) {
            unsafe {
                FreeLibrary(self.0);
            }
        }
    }
    unsafe {
        let module = LoadLibraryExW(
            w(path).as_ptr(),
            null_mut(),
            LOAD_LIBRARY_AS_DATAFILE_EXCLUSIVE,
        );
        ensure!(!module.is_null(), "无法读取 HYP 资源");
        let module = DataFile(module);
        let resource = FindResourceW(module.0, 1 as _, RT_MANIFEST);
        ensure!(!resource.is_null(), "未找到 HYP 应用程序清单");
        let n = SizeofResource(module.0, resource) as usize;
        ensure!((1..=65536).contains(&n));
        let data = LoadResource(module.0, resource);
        ensure!(!data.is_null());
        let bytes = LockResource(data).cast::<u8>();
        ensure!(!bytes.is_null());
        let xml = std::str::from_utf8(std::slice::from_raw_parts(bytes, n))?;
        ensure!(requires_admin(xml), "未确认 HYP 要求管理员权限");
    }
    Ok(())
}

pub fn installed() -> Result<(String, String)> {
    let dir = program_files()?.join("HoYoPlay");
    let launcher = dir.join("launcher.exe");
    let launcher =
        checked_file(&launcher).context("无法验证 Program Files 下的 HoYoPlay 启动器")?;
    let hyp = dir.join(version(launcher)?).join("HYP.exe");
    let hyp = checked_file(&hyp).context("无法验证当前版本的 HYP.exe")?;
    ensure!(
        version(hyp)? == version(launcher)?,
        "HoYoPlay 正在更新或版本不一致"
    );
    check_manifest(hyp)?;
    Ok((launcher.to_owned(), hyp.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refuses_relative_paths_and_unverified_manifests() {
        assert!(checked_file(Path::new("HoYoPlay\\launcher.exe")).is_err());
        assert!(!requires_admin("<!-- requireAdministrator -->"));
        assert!(!requires_admin(
            "<requestedExecutionLevel level='asInvoker' />"
        ));
    }

    #[test]
    #[ignore = "Read-only check for a local HoYoPlay installation"]
    fn reads_installed_resources() -> Result<()> {
        if !program_files()?
            .join(r"HoYoPlay\launcher.exe")
            .try_exists()?
        {
            return Ok(());
        }
        let (launcher, hyp) = installed()?;
        assert!(Path::new(&launcher).is_absolute() && Path::new(&hyp).is_absolute());
        assert_ne!(launcher, hyp);
        assert_eq!(crate::hoyoplay::core_for(&launcher), Some(hyp));
        Ok(())
    }
}
