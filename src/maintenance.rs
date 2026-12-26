use crate::common::*;
use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
// Remove only the old DesktopTwin hotkey agent owned by this user, never other programs.
pub fn cleanup() {
    let base = data();
    if !base.is_dir() || base.symlink_metadata().is_ok_and(|m| m.is_symlink()) {
        return;
    }
    if let Ok(k) = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(
        r"Software\Microsoft\Windows\CurrentVersion\Run",
        KEY_READ | KEY_WRITE,
    ) {
        if k.get_value::<String, _>("DesktopTwinSessionAgent")
            .is_ok_and(|v| v.to_lowercase().contains("desktoptwin.agent.exe"))
        {
            let _ = k.delete_value("DesktopTwinSessionAgent");
        }
    }
    let names = [
        "DesktopTwin.Agent.exe",
        "DesktopTwin.Agent.exe.old",
        "DesktopTwin.Agent.exe.new",
        "uu-switch-request.json",
        "session-agent-heartbeat.txt",
    ];
    if names[..2].iter().any(|n| base.join(n).is_file()) {
        unsafe {
            if let Ok(snap) = Handle::wrap(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)) {
                let mut e = PROCESSENTRY32W {
                    dwSize: size_of::<PROCESSENTRY32W>() as _,
                    ..Default::default()
                };
                let mut ok = Process32FirstW(snap.0, &mut e);
                while ok != 0 {
                    if names[..2]
                        .iter()
                        .any(|v| v.eq_ignore_ascii_case(&un(&e.szExeFile)))
                    {
                        if let Ok(p) = Handle::wrap(OpenProcess(
                            PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION | 0x100000,
                            0,
                            e.th32ProcessID,
                        )) {
                            if p.path()
                                .is_ok_and(|s| names[..2].iter().any(|v| s == base.join(v)))
                                && p.token()
                                    .and_then(|t| sid_of(t.0))
                                    .is_ok_and(|owner| sid().is_ok_and(|v| v == owner))
                            {
                                TerminateProcess(p.0, 0);
                                WaitForSingleObject(p.0, 5000);
                            }
                        }
                    }
                    ok = Process32NextW(snap.0, &mut e)
                }
            }
        }
    }
    for name in names {
        let path = base.join(name);
        if path.is_file() {
            if let Err(e) = fs::remove_file(path) {
                log(e.to_string())
            }
        }
    }
    if let Ok(list) = fs::read_dir(base.join("logs")) {
        for entry in list.flatten() {
            let s = entry.file_name();
            let name = s.to_string_lossy();
            if name.starts_with("desktop-twin-")
                && name.ends_with(".log")
                && entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .is_ok_and(|m| m.elapsed().is_ok_and(|t| t.as_secs() > 14 * 86400))
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}
