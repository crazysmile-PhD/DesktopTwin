//! Read-only compatibility check. Never inspect process memory, inject input,
//! change privileges or disclose the user's paths or command lines.
use crate::common::*;
use windows_sys::Win32::Security::*;
fn level(process: u32, expected: u32) -> Result<u32> {
    unsafe {
        let p = Handle::wrap(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process))?;
        ensure!(session(process)? == expected);
        let token = p.token()?;
        let mut buf = [0u64; 96];
        let mut n = 0;
        yes(GetTokenInformation(
            token.0,
            TokenIntegrityLevel,
            buf.as_mut_ptr().cast(),
            size_of::<[u64; 96]>() as _,
            &mut n,
        ))?;
        let sid = (*(buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>())).Label.Sid;
        ensure!(IsValidSid(sid) != 0);
        let count = *GetSidSubAuthorityCount(sid);
        ensure!(count > 0);
        Ok(*GetSidSubAuthority(sid, (count - 1) as u32))
    }
}
fn role(name: &str) -> Option<&'static str> {
    match name.to_ascii_lowercase().as_str() {
        "bettergi" => Some("tool"),
        "genshinimpact" | "yuanshen" => Some("game"),
        "hyp" | "hoyoplay" => Some("launcher"),
        _ => None,
    }
}
fn assess(tools: &[Option<u32>], games: &[Option<u32>]) -> (&'static str, &'static str) {
    match (tools, games) {
        ([], _) => ("noTool", "当前分身里没有检测到 BetterGI。"),
        (_, []) => (
            "noGame",
            "当前分身里没有检测到原神。请确认游戏是否在同一分身中。",
        ),
        ([Some(t)], [Some(g)]) if t < g => (
            "lowerIntegrity",
            "BetterGI 权限低于游戏。Windows 可能会拦截输入，因此能看到画面但角色没有反应。优先让两者以普通权限运行。更改启动设置不会改变已运行的程序，请先停止任务，完全退出需要调整的程序再打开。",
        ),
        ([Some(_)], [Some(_)]) => (
            "compatible",
            "未检测到工具权限低于游戏。请继续检查游戏焦点、遮罩的日志框开关和画面捕获设置。",
        ),
        ([_], [_]) => (
            "unknown",
            "Windows 未允许读取其中一个程序的权限，无法确认是否匹配。",
        ),
        _ => (
            "multiple",
            "当前分身检测到多个游戏或工具实例，无法确定哪一对正在交互。",
        ),
    }
}
pub fn inspect(id: u32) -> Result<Json> {
    ensure!(child()? == Some(id), "分身已改变");
    let (mut tools, mut games) = (vec![], vec![]);
    let mut rows = vec![];
    let mut summary = format!("分身 {id}\n");
    for (process, name) in crate::fps::processes(id)? {
        let Some(r) = role(&name) else { continue };
        let integrity = level(process, id).ok();
        match r {
            "tool" => tools.push(integrity),
            "game" => games.push(integrity),
            _ => {}
        }
        let label = match integrity {
            Some(rid) if rid >= 0x3000 => "高权限",
            Some(rid) if rid >= 0x2000 => "普通权限",
            Some(_) => "低权限",
            None => "权限未知",
        };
        rows.push(json!({"name":name,"pid":process,"role":r,"integrity":integrity}));
        summary.push_str(&format!("\n{name}.exe   ·   PID {process}   ·   {label}"));
    }
    ensure!(child()? == Some(id), "分身已改变");
    let (status, why) = assess(&tools, &games);
    summary.push_str(&format!("\n\n{why}"));
    Ok(json!({"sessionId":id,"processes":rows,"status":status,"summary":summary}))
}
// An already-running single-instance tool cannot change its token when the
// user checks the administrator box. Tell the user before launching a stub.
pub fn check_existing(id: u32, file: &str, admin: bool) -> Result<()> {
    if !admin
        || !Path::new(file)
            .file_name()
            .is_some_and(|s| s.eq_ignore_ascii_case(std::ffi::OsStr::new("BetterGI.exe")))
    {
        return Ok(());
    }
    for (p, name) in crate::fps::processes(id)? {
        if role(&name) != Some("tool") {
            continue;
        }
        if let Ok(h) = Handle::process(p) {
            if h.path().is_ok_and(|path| {
                path.as_os_str()
                    .eq_ignore_ascii_case(std::ffi::OsStr::new(file))
            }) && level(p, id).is_ok_and(|n| n < 0x3000)
            {
                bail!(
                    "BetterGI 已以普通权限运行。请停止任务并从托盘完全退出 BetterGI 后再启动。更改权限不会影响现有进程。"
                )
            }
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn report_only_known_mismatches() {
        let medium = [Some(0x2000)];
        let high = [Some(0x3000)];
        assert_eq!(assess(&medium, &high).0, "lowerIntegrity");
        assert_eq!(assess(&high, &high).0, "compatible");
        assert_eq!(assess(&medium, &[None]).0, "unknown");
        assert_eq!(assess(&medium, &[Some(0x2000), Some(0x3000)]).0, "multiple");
        assert_eq!(assess(&[], &high).0, "noTool");
        assert!(role("unrelated").is_none());
    }
    #[test]
    fn read_only_level_query_for_own_process() -> Result<()> {
        let id = session(pid())?;
        assert!(level(pid(), id)? > 0);
        assert!(level(pid(), id + 1).is_err());
        Ok(())
    }
}
