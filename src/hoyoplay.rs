//! Single-use, interactive HoYoPlay launch for an already connected desktop.
//! No configurable target, remote command, saved approval or relogon.
use crate::{bridge, common::*, hyp_install};

pub fn is_shortcut() -> bool {
    exe()
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("DesktopTwin-HoYoPlay.exe"))
}

pub fn core_for(file: &str) -> Option<String> {
    if !Path::new(file)
        .file_name()?
        .eq_ignore_ascii_case("launcher.exe")
    {
        return None;
    }
    let (launcher, core) = hyp_install::installed().ok()?;
    file.eq_ignore_ascii_case(&launcher).then_some(core)
}

// Bind the approval to the same account and live Explorer instance, also
// across the Windows consent dialog. No executable path comes from the caller.
fn desktop(id: u32) -> Result<u64> {
    ensure!(
        child()? == Some(id) && id != session(pid())?,
        "请先连接分身。"
    );
    let owner = sid()?;
    for (p, name) in crate::fps::processes(id)? {
        if name.eq_ignore_ascii_case("explorer")
            && let Some(h) = crate::quick_open::explorer(p, id)
            && h.token()
                .and_then(|t| sid_of(t.0))
                .is_ok_and(|u| u == owner)
            && h.alive()
        {
            return h.creation();
        }
    }
    bail!("未找到同一账户的分身桌面。请等桌面就绪后再试。")
}

pub fn request(id: u32) -> Result<()> {
    ensure!(id != 0, "当前没有可用的分身。");
    let created = desktop(id)?;
    if elevated() {
        return run(id, created);
    }
    hyp_install::installed()?;
    let args = format!("--hoyoplay-once {id} {created}");
    ensure!(
        crate::request_elevation(&args),
        "未获得 Windows 授权。没有启动 HoYoPlay。"
    );
    Ok(())
}

pub fn approved(args: &[String]) -> Result<()> {
    ensure!(
        elevated() && args.len() == 3,
        "需要在 Windows 中确认本次启动。"
    );
    run(args[1].parse()?, args[2].parse()?)
}

// The GUI dispatches and watches the approved file on its existing launch thread.
pub fn confirm_launch(id: u32) -> Result<Option<String>> {
    confirm_on(id, desktop(id)?)
}

fn confirm_on(id: u32, created: u64) -> Result<Option<String>> {
    ensure!(elevated(), "需要在 Windows 中确认本次启动。");
    let installation = hyp_install::installed()?;
    let (file, core) = &installation;
    if !confirm(
        null_mut(),
        &format!(
            "HoYoPlay 的 HYP.exe 要求管理员权限。是否只在当前分身 {id} 中以管理员身份启动这一次？\n\n{file}\n{core}\n\n不会注销分身，也不会保存授权。"
        ),
    ) {
        return Ok(None);
    }
    ensure!(
        desktop(id)? == created && hyp_install::installed()? == installation,
        "分身或安装版本已改变，请重新确认。"
    );
    Ok(Some(installation.0))
}

fn run(id: u32, created: u64) -> Result<()> {
    ensure!(desktop(id)? == created, "分身已改变。");
    let Some(file) = confirm_on(id, created)? else {
        return Ok(());
    };
    let active = AtomicBool::new(true);
    let start = bridge::dispatch(
        id,
        &file,
        "",
        true,
        &active,
        None,
        bridge::LaunchOptions {
            watch: true,
            interactive: true,
            ..Default::default()
        },
    )?;
    match start {
        bridge::Started::Process(_, Some(watch)) => {
            let mut shown = false;
            watch.receive(&active, |state, _| {
                log(format!("HoYoPlay · {state}"));
                shown |= state == LaunchState::HypWindow;
            })?;
            ensure!(
                shown,
                "未能确认分身中的 HoYoPlay 主窗口。请检查分身的任务栏、托盘或 HoYoPlay 日志。未自动重试。"
            );
            Ok(())
        }
        bridge::Started::Rejected(reason) => bail!("{reason}"),
        _ => bail!("无法确认 HoYoPlay 的启动结果，请检查分身。"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unrelated_launchers_are_not_hoyoplay() {
        assert!(core_for(r"C:\Example\launcher.exe").is_none());
        assert!(core_for(r"C:\Example\HYP.exe").is_none());
        assert!(core_for("launcher.exe").is_none());
    }

    #[test]
    fn gui_rejects_the_host_desktop_before_confirmation() -> Result<()> {
        assert!(confirm_launch(session(pid())?).is_err());
        Ok(())
    }

    #[test]
    fn no_extra_target_or_arguments() {
        assert!(
            approved(&[
                "--hoyoplay-once".into(),
                "1".into(),
                "2".into(),
                "other.exe".into()
            ])
            .is_err()
        );
    }

    #[test]
    #[ignore = "Read-only check on a connected desktop"]
    fn current_desktop_guard() -> Result<()> {
        if let Some(id) = child()? {
            let stamp = desktop(id)?;
            ensure!(stamp > 0 && desktop(id)? == stamp);
            assert!(desktop(session(pid())?).is_err());
        }
        Ok(())
    }
}
