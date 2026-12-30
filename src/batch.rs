//! One explicit click launches only the checked rows of a local GUI snapshot.
//! Serialize creation receipts, never window waits. Track each result separately.
use crate::common::ListProgress as Progress;
use crate::{
    bridge::{self, LaunchOptions, Started},
    common::*,
    launch_watch::{self, displayed},
    settings::LaunchItem,
    shell_target::Target,
};
use std::collections::{HashMap, HashSet};

struct Row {
    source: String,
    progress: Progress,
}

impl Progress {
    fn status(state: &str) -> Self {
        Self {
            state: state.into(),
            detail: if state == "cancelled" {
                "分身已改变。".into()
            } else {
                String::new()
            },
            reused: state == "focused",
            pending: matches!(state, "queued" | "starting" | "waiting"),
        }
    }

    fn failed(detail: String) -> Self {
        Self {
            detail,
            ..Self::status("failed")
        }
    }

    fn window(state: String, done: bool, reused: bool) -> Self {
        // A responsive window is usable during the post-launch health check.
        // A transient failure is not a final outcome until the watcher stops.
        Self {
            pending: !done && !displayed(&state),
            state,
            detail: String::new(),
            reused,
        }
    }
}

pub struct Batch {
    pub serial: u64,
    active: Arc<AtomicBool>,
    rows: Vec<Row>,
}

fn checked(items: &[LaunchItem]) -> Vec<String> {
    let mut seen = HashSet::new();
    items
        .iter()
        .filter(|i| i.checked && seen.insert(i.source.to_lowercase()))
        .map(|i| i.source.clone())
        .collect()
}

// Distinct shortcuts to the same executable must not reuse one another's window.
type Commands = HashMap<String, HashSet<(String, String)>>;

fn options<'a>(seen: &mut Commands, target: &'a Target) -> Option<LaunchOptions<'a>> {
    let commands = seen.entry(target.file.to_lowercase()).or_default();
    if !commands.insert((target.args.clone(), target.cwd.to_lowercase())) {
        return None;
    }
    Some(LaunchOptions {
        watch: true,
        reuse: commands.len() == 1,
        interactive: true,
        cwd: Some(&target.cwd),
        attached: false,
    })
}

impl Batch {
    pub fn start(
        items: &[LaunchItem],
        session_id: u32,
        epoch: u64,
        serial: u64,
        mail: Mail,
    ) -> Result<Self> {
        let paths = checked(items);
        ensure!(!paths.is_empty(), "请先勾选要启动的程序。");
        ensure!(
            elevated() && child()? == Some(session_id) && session(pid())? != session_id,
            "请确认分身连接和管理员权限。"
        );
        let rows = paths
            .iter()
            .map(|s| Row {
                source: s.clone(),
                progress: Progress::status("queued"),
            })
            .collect();
        let active = Arc::new(AtomicBool::new(true));
        let token = active.clone();
        thread::spawn(move || {
            let apartment = crate::com::Apartment::new();
            let mut seen = Commands::new();
            let mut dispatch = |source: &str| -> Result<Option<Started>> {
                ensure!(apartment.is_ok(), "无法读取程序信息。");
                ensure!(LaunchItem::valid_source(source), "无效的程序路径。");
                let target = crate::pin_choice::resolve(source)?;
                let Some(options) = options(&mut seen, &target) else {
                    return Ok(None);
                };
                bridge::dispatch(
                    session_id,
                    &target.file,
                    &target.args,
                    true,
                    &token,
                    None,
                    options,
                )
                .map(Some)
            };
            for (index, source) in paths.iter().enumerate() {
                if !token.load(Ordering::Acquire) || child().ok() != Some(Some(session_id)) {
                    for i in index..paths.len() {
                        mail.post(Event::ListProgress(
                            epoch,
                            serial,
                            i,
                            Progress::status("cancelled"),
                        ));
                    }
                    break;
                }
                let sender = mail.clone();
                let post = move |progress| {
                    sender.post(Event::ListProgress(epoch, serial, index, progress))
                };
                post(Progress::status("starting"));
                match dispatch(source) {
                    Ok(None) => post(Progress::status("duplicate")),
                    Ok(Some(Started::Focused(_))) => post(Progress::status("focused")),
                    Ok(Some(Started::Process(_, None))) => post(Progress::status("unknown")),
                    Ok(Some(Started::Process(_, Some(watch)))) => {
                        post(Progress::status("waiting"));
                        let active = token.clone();
                        thread::spawn(move || {
                            let reused = watch.reused;
                            watch.track(&active, |state, done| {
                                post(Progress::window(state.as_str().into(), done, reused))
                            });
                        });
                    }
                    Ok(Some(Started::Rejected(reason))) => post(Progress::failed(reason)),
                    Ok(Some(Started::Elevation(_))) => {
                        post(Progress::failed("Windows 未授予所需的权限。".into()))
                    }
                    Err(e) => post(Progress::failed(format!("{e:#}"))),
                }
            }
            mail.post(Event::ListDispatched(epoch, serial));
        });
        Ok(Self {
            serial,
            active,
            rows,
        })
    }

    pub fn update(&mut self, index: usize, progress: Progress) {
        if let Some(row) = self.rows.get_mut(index) {
            row.progress = progress;
        }
    }
    pub fn pending(&self) -> bool {
        self.rows.iter().any(|r| r.progress.pending)
    }
    pub fn label(&self) -> String {
        let n = self.rows.len();
        let (mut ready, mut pending, mut reused) = (0, 0, 0);
        for row in &self.rows {
            let p = &row.progress;
            ready += usize::from(displayed(&p.state));
            pending += usize::from(p.pending);
            reused += usize::from(p.reused);
        }
        let failed = n - ready - pending;
        if failed > 0 {
            format!("已显示 {ready}/{n} · {failed} 项需查看")
        } else if pending > 0 {
            format!("正在启动 · 已显示 {ready}/{n}")
        } else if reused > 0 {
            format!("已显示 {ready}/{n} · 沿用 {reused} 个原窗口")
        } else {
            format!("已显示 {ready}/{n} · 查看详情")
        }
    }
    pub fn details(&self) -> String {
        self.rows
            .iter()
            .map(|row| {
                let p = &row.progress;
                let summary = match p.state.as_str() {
                    "background" if p.reused => "原窗口在后台，可从分身任务栏切换",
                    "visible" if p.reused => "已显示原窗口",
                    "minimized" => "窗口已最小化，请从分身任务栏还原",
                    "queued" => "排队中",
                    "duplicate" => "与已选程序重复，已跳过",
                    "cancelled" => "已取消",
                    other => launch_watch::message(other).trim_end_matches(" · 点此查看"),
                };
                let suffix = if p.detail.is_empty() {
                    String::new()
                } else {
                    format!("\r\n{}", p.detail)
                };
                format!("{summary}    {}{suffix}", row.source)
            })
            .collect::<Vec<_>>()
            .join("\r\n\r\n")
    }
}

impl Drop for Batch {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn different_workspaces_are_dispatched_separately_even_with_default_folder_last() {
        let mut seen = Commands::new();
        let mut t = Target {
            file: r"C:\Tools\Editor.exe".into(),
            args: String::new(),
            cwd: r"D:\Work".into(),
            needs_admin: false,
        };
        assert!(options(&mut seen, &t).is_some());
        t.cwd = r"C:\Tools".into();
        assert!(!options(&mut seen, &t).unwrap().reuse);
        t.cwd = r"c:\TOOLS".into();
        assert!(options(&mut seen, &t).is_none());
        t.args = "--new".into();
        assert!(!options(&mut seen, &t).unwrap().reuse);
    }
    #[test]
    fn only_checked_items_are_sent_in_visual_order() {
        let item = |path: &str, checked| LaunchItem {
            source: path.into(),
            checked,
        };
        let a = item(r"C:\Games\first.lnk", true);
        let b = item(r"C:\Games\second.exe", false);
        let c = item(r"C:\Games\third.exe", true);
        assert_eq!(
            checked(&[
                a.clone(),
                b.clone(),
                c.clone(),
                item(r"c:\games\FIRST.lnk", true)
            ]),
            [a.source, c.source]
        );
        assert!(checked(&[b]).is_empty());
    }
    #[test]
    fn results_are_independent_and_process_creation_does_not_count_as_a_window() {
        let active = Arc::new(AtomicBool::new(true));
        let mut batch = Batch {
            serial: 7,
            active: active.clone(),
            rows: ["Item A", "Item B", "Item C"]
                .map(|s| Row {
                    source: s.to_owned(),
                    progress: Progress::status("queued"),
                })
                .into(),
        };
        batch.update(1, Progress::failed("文件已移动".into()));
        batch.update(2, Progress::status("waiting"));
        assert!(batch.label().contains("0/3") && batch.pending());
        batch.update(0, Progress::window("background".into(), false, true));
        batch.update(2, Progress::window("hypWindow".into(), true, false));
        assert!(!batch.pending());
        assert!(batch.label().contains("2/3"));
        assert!(batch.details().contains("文件已移动"));
        assert!(batch.details().contains("原窗口在后台"));
        batch.update(1, Progress::window("visible".into(), true, false));
        assert!(batch.label().contains("3/3 · 沿用 1 个原窗口"));
        batch.update(1, Progress::window("minimized".into(), true, false));
        assert!(batch.label().contains("2/3"));
        assert!(batch.details().contains("还原"));
        for state in ["hung", "unknown", "offscreen", "slow", "hypWaiting"] {
            batch.update(1, Progress::window(state.into(), false, false));
            assert!(batch.pending() && batch.label().contains("正在启动"));
        }
        batch.update(1, Progress::window("unknown".into(), true, false));
        assert!(!batch.pending() && batch.label().contains("1 项需查看"));
        drop(batch);
        assert!(!active.load(Ordering::Acquire));
    }
}
