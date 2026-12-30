//! Local diagnostics. No window titles, command lines, screenshots or tokens.
use crate::{common::*, ui::*};
pub fn action(id: u32) -> String {
    match id {
        TASK => "切换窗口",
        DESK => "显示桌面",
        SMART => "自适应缩放",
        LAUNCH | QUICK | QUICK_ADMIN | DROP_EXE => "打开程序",
        LAUNCH_LIST => "启动已勾选的程序",
        MAX => "全屏或还原",
        SMALL => "切换窗口尺寸",
        REL => "相对鼠标",
        START => "连接分身",
        CLOSE | DISABLE => "关闭分身",
        MUTE => "切换音频",
        WATCH => "切换控制模式",
        KEYS => "系统快捷键",
        RES | 210..=213 => "更改分辨率",
        MENU => "控制中心",
        DIAG | RECHECK => "环境诊断",
        _ => return format!("窗口操作 {id}"),
    }
    .into()
}
fn advice(reason: &str, connected: i32) -> &'static str {
    if reason.contains("2055") {
        "登录未完成。请先确认 Windows 用户可以登录、子会话已启用，再检查远程桌面服务。"
    } else if reason.contains("0x80070005") || reason.contains("拒绝访问") {
        "Windows 拒绝访问。请检查文件、账户权限以及服务策略。"
    } else if reason.contains("SendKeys") || reason.contains("Win+") {
        if connected == 1 {
            "请先点击分身内的桌面，确认未开启旁观模式。也可以使用分身任务栏切换窗口。"
        } else {
            "快捷键需要已连接的分身，请等待分身登录完成。"
        }
    } else if reason.contains("SmartSizing") || reason.contains("缩放") {
        "请先还原窗口，再切换自适应缩放。若仍异常，请保存分身内的工作后重新连接。"
    } else if reason.contains("0x80040154") || reason.contains("0x80004002") {
        "Windows 未提供所需的 COM 组件或接口。请在环境诊断中检查远程桌面组件。"
    } else if reason.contains("740")
        || reason.contains("不支持此启动")
        || reason.contains("资源管理器")
    {
        "可用工具栏「打开程序」选择本机 .exe。仅在确认可信并需要提升权限时才允许管理员启动。"
    } else if reason.contains("启动") || reason.contains("RunEx") {
        "先检查分身中是否已经有新进程，再核对程序路径、参数和任务计划程序服务，避免重复打开。"
    } else if reason.contains("相对鼠标") {
        "可先关闭相对鼠标，点击分身再重新开启。"
    } else {
        "请打开控制中心的环境诊断检查服务和会话状态。若再次发生，请复制本记录并查看同一时间的日志。"
    }
}
pub fn describe(
    reason: &str,
    connected: i32,
    full: bool,
    host: (i32, i32),
    bar: (i32, i32),
    view: (i32, i32),
    remote: (i32, i32),
) -> String {
    let state = match connected {
        0 => "未连接",
        1 => "已连接",
        2 => "连接中",
        _ => "无法查询",
    };
    let mode = if full { "全屏" } else { "窗口" };
    let note = if reason.contains("0x80004005") && !reason.contains("系统说明") {
        "\n组件返回一般失败，未给出更具体的原因。"
    } else {
        ""
    };
    let issue = if host.0 > 0 && (bar.0 != host.0 || view.0 > host.0 || view.1 > host.1) {
        "\n检测到工具栏或画面超出窗口边界。"
    } else {
        ""
    };
    format!(
        "{}  ·  DesktopTwin {}\n{reason}{note}\n\nRDP {state}  ·  {mode} {}×{}  ·  工具栏 {}×{}\n显示区域 {}×{}  ·  分身 {}×{}{issue}\n\n{}",
        stamp(false),
        env!("CARGO_PKG_VERSION"),
        host.0,
        host.1,
        bar.0,
        bar.1,
        view.0,
        view.1,
        remote.0,
        remote.1,
        advice(reason, connected)
    )
}
/// A new connection clears its live error independently. Keep this run's
/// latest issue, falling back to disk only until one has been observed.
#[derive(Default)]
pub enum History {
    #[default]
    LookUpPrevious,
    Current(String),
}
impl History {
    pub fn remember(&mut self, detail: String) {
        save(&detail);
        *self = Self::Current(detail);
    }
    pub fn latest(&self) -> Option<&str> {
        match self {
            Self::Current(detail) => Some(detail),
            Self::LookUpPrevious => None,
        }
    }
    fn resolve(&self, lookup: impl FnOnce() -> Option<String>) -> String {
        self.latest()
            .map(str::to_owned)
            .or_else(lookup)
            .unwrap_or_else(|| "暂无错误记录。".into())
    }
    pub fn report(&self) -> String {
        self.resolve(previous)
    }
}
fn save(summary: &str) {
    log(format!("故障记录 · {}", summary.replace(['\n', '\r'], " ")));
    let _ = fs::write(data().join("logs/last-issue.txt"), summary);
}
fn previous() -> Option<String> {
    let f = fs::File::open(data().join("logs/last-issue.txt")).ok()?;
    let mut text = String::new();
    f.take(8192).read_to_string(&mut text).ok()?;
    Some(text)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn issue_history_prefers_the_current_run_even_after_the_live_error_clears() {
        let mut h = History::default();
        assert!(h.latest().is_none());
        assert_eq!(h.resolve(|| None), "暂无错误记录。");
        assert_eq!(h.resolve(|| Some("previous".into())), "previous");
        h = History::Current("this run".into());
        assert_eq!(h.resolve(|| panic!("unnecessary disk read")), "this run");
    }
    #[test]
    fn context_for_an_unspecified_failure() {
        let s = describe(
            "Win+Tab · SendKeys · COM 0x80004005",
            1,
            false,
            (1264, 769),
            (1920, 50),
            (1810, 1018),
            (1920, 1080),
        );
        for needle in [
            "Win+Tab",
            "SendKeys",
            "0x80004005",
            "未给出",
            "已连接",
            "超出窗口",
            "任务栏",
        ] {
            assert!(s.contains(needle), "{s}")
        }
        assert!(!s.contains("拒绝访问"));
    }
    #[test]
    fn advice_uses_operation_and_state() {
        assert_ne!(advice("SendKeys", 0), advice("SendKeys", 1));
        assert_ne!(advice("SendKeys", 1), advice("SmartSizing", 1));
        assert!(advice("0x80070005", 1).contains("权限"));
    }
}
