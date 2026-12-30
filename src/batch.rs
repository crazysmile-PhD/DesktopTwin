//! One explicit click launches only the checked rows of a local GUI snapshot.
//! Serialize creation receipts, never window waits. Track each result separately.
use crate::{bridge, common::*, launch_watch, settings::LaunchItem, shell_target::Target};
use std::collections::HashSet;

struct Row {
    source: String,
    state: String,
    detail: String,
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

fn waiting(state: &str) -> bool {
    matches!(
        state,
        "queued" | "starting" | "waiting" | "slow" | "hypWaiting" | "preparing"
    )
}
fn success(state: &str) -> bool {
    matches!(
        state,
        "visible" | "background" | "focused" | "minimized" | "hypWindow" | "handoff"
    )
}
fn summarize(state: &str) -> &str {
    match state {
        "queued" => "排队中",
        "duplicate" => "与已选程序重复，已跳过",
        "cancelled" => "已取消",
        other => launch_watch::message(other).trim_end_matches(" · 点此查看"),
    }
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
                state: "queued".into(),
                detail: String::new(),
            })
            .collect();
        let active = Arc::new(AtomicBool::new(true));
        let token = active.clone();
        thread::spawn(move || {
            let apartment = crate::com::Apartment::new();
            let mut seen = HashSet::new();
            for (index, source) in paths.iter().enumerate() {
                if !token.load(Ordering::Acquire) || child().ok() != Some(Some(session_id)) {
                    for i in index..paths.len() {
                        mail.post(Event::ListProgress(
                            epoch,
                            serial,
                            i,
                            "cancelled".into(),
                            "分身已改变。".into(),
                        ));
                    }
                    break;
                }
                let post = |state: &str, detail: String| {
                    mail.post(Event::ListProgress(
                        epoch,
                        serial,
                        index,
                        state.into(),
                        detail,
                    ))
                };
                post("starting", String::new());
                let result = (|| -> Result<()> {
                    ensure!(apartment.is_ok(), "无法读取程序信息。");
                    ensure!(LaunchItem::valid_source(source), "无效的程序路径。");
                    let (_, target) = crate::pin_choice::resolve(source)?;
                    let key = (
                        target.file.to_lowercase(),
                        target.args.clone(),
                        target.cwd.to_lowercase(),
                    );
                    if !seen.insert(key) {
                        post("duplicate", String::new());
                        return Ok(());
                    }
                    let started = dispatch(session_id, &target, &token)?;
                    match started {
                        bridge::Started::Focused(_) => post("focused", String::new()),
                        bridge::Started::Rejected(reason) => bail!("{reason}"),
                        bridge::Started::Elevation(_) => bail!("Windows 未授予所需的权限。"),
                        bridge::Started::Process(_, None) => post("unknown", String::new()),
                        bridge::Started::Process(_, Some(watch)) => {
                            post("waiting", String::new());
                            let m = mail.clone();
                            let active = token.clone();
                            thread::spawn(move || {
                                let update = |state: String| {
                                    m.post(Event::ListProgress(
                                        epoch,
                                        serial,
                                        index,
                                        state,
                                        String::new(),
                                    ))
                                };
                                if watch.receive(&active, update).is_err()
                                    && active.load(Ordering::Acquire)
                                {
                                    update("unknown".into());
                                }
                            });
                        }
                    }
                    Ok(())
                })();
                if let Err(e) = result {
                    post("failed", format!("{e:#}"));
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

    pub fn update(&mut self, index: usize, state: String, detail: String) {
        if let Some(row) = self.rows.get_mut(index) {
            row.state = state;
            row.detail = detail;
        }
    }
    pub fn pending(&self) -> bool {
        self.rows.iter().any(|r| waiting(&r.state))
    }
    pub fn label(&self) -> String {
        let n = self.rows.len();
        let ready = self.rows.iter().filter(|r| success(&r.state)).count();
        let pending = self.rows.iter().filter(|r| waiting(&r.state)).count();
        let failed = n - ready - pending;
        if failed > 0 {
            format!("已显示 {ready}/{n} · {failed} 项需查看")
        } else if pending > 0 {
            format!("正在启动 · 已显示 {ready}/{n}")
        } else {
            format!("已显示 {ready}/{n} · 查看详情")
        }
    }
    pub fn details(&self) -> String {
        self.rows
            .iter()
            .map(|row| {
                let suffix = if row.detail.is_empty() {
                    String::new()
                } else {
                    format!("\r\n{}", row.detail)
                };
                format!("{}    {}{suffix}", summarize(&row.state), row.source)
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
fn dispatch(id: u32, target: &Target, active: &AtomicBool) -> Result<bridge::Started> {
    bridge::dispatch(
        id,
        &target.file,
        &target.args,
        true,
        active,
        None,
        bridge::LaunchOptions {
            watch: true,
            reuse: true,
            interactive: true,
            cwd: Some(&target.cwd),
            attached: false,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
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
                    state: "queued".into(),
                    detail: String::new(),
                })
                .into(),
        };
        batch.update(1, "failed".into(), "文件已移动".into());
        batch.update(2, "waiting".into(), String::new());
        assert!(batch.label().contains("0/3") && batch.pending());
        batch.update(0, "background".into(), String::new());
        batch.update(2, "hypWindow".into(), String::new());
        assert!(!batch.pending());
        assert!(batch.label().contains("2/3"));
        assert!(batch.details().contains("文件已移动"));
        drop(batch);
        assert!(!active.load(Ordering::Acquire));
    }
}
