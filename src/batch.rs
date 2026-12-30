//! One explicit click launches only the checked rows of a local GUI snapshot.
//! Serialize creation receipts, never window waits. Track each result separately.
use crate::common::ListProgress as Progress;
use crate::{
    bridge::{self, LaunchOptions, Started},
    common::*,
    launch_watch,
    settings::LaunchItem,
    shell_target::Target,
};
use std::collections::{HashMap, HashSet};

struct Row {
    source: String,
    progress: Progress,
}

impl Progress {
    fn window(state: LaunchState, done: bool, reused: bool) -> Self {
        if done {
            Self::Finished { state, reused }
        } else {
            Self::Observing { state, reused }
        }
    }
    fn accepts(&self, next: &Self) -> bool {
        use Progress::*;
        match (self, next) {
            (Queued, Starting | Cancelled) => true,
            (Starting, Duplicate | Failed(_) | Waiting) => true,
            (
                Starting,
                Finished {
                    state: LaunchState::Focused | LaunchState::Unknown,
                    ..
                },
            ) => true,
            (Waiting | Observing { .. }, Observing { state, .. } | Finished { state, .. }) => {
                state.valid_report(matches!(next, Finished { .. }))
                    && (!matches!(self, Observing { .. }) || self.reused() == next.reused())
                    && self != next
            }
            _ => false,
        }
    }
    fn pending(&self) -> bool {
        match self {
            Self::Queued | Self::Starting | Self::Waiting => true,
            // A responsive window is usable during the post-launch check.
            // It may later become hung while still being observed.
            Self::Observing { state, .. } => !state.displayed(),
            _ => false,
        }
    }
    fn displayed(&self) -> bool {
        matches!(self,Self::Observing{state,..}|Self::Finished{state,..} if state.displayed())
    }
    fn reused(&self) -> bool {
        matches!(
            self,
            Self::Observing { reused: true, .. } | Self::Finished { reused: true, .. }
        )
    }
    fn describe(&self) -> (&'static str, &str) {
        let state = match self {
            Self::Queued => return ("排队中", ""),
            Self::Duplicate => return ("与已选程序重复，已跳过", ""),
            Self::Cancelled => return ("已取消", "分身已改变。"),
            Self::Starting => LaunchState::Starting,
            Self::Waiting => LaunchState::Waiting,
            Self::Failed(_) => LaunchState::Failed,
            Self::Observing { state, .. } | Self::Finished { state, .. } => *state,
        };
        let summary = match state {
            LaunchState::Background if self.reused() => "原窗口在后台，可从分身任务栏切换",
            LaunchState::Visible if self.reused() => "已显示原窗口",
            LaunchState::Minimized => "窗口已最小化，请从分身任务栏还原",
            other => launch_watch::message(other).trim_end_matches(" · 点此查看"),
        };
        let detail = if let Self::Failed(why) = self {
            why.as_str()
        } else {
            ""
        };
        (summary, detail)
    }
}

/// Queue order is fixed at acceptance. Once cancelled, a new session with
/// the same numeric ID cannot restart the unsubmitted tail.
enum Queue {
    Sending(std::ops::Range<usize>),
    Cancelling(std::ops::Range<usize>),
    Drained,
}
#[derive(Debug, PartialEq, Eq)]
enum Step {
    Send(usize),
    Cancel(usize),
}
impl Queue {
    fn next(&mut self, live: impl FnOnce() -> bool) -> Option<Step> {
        if let Self::Sending(rows) = self
            && rows.start < rows.end
            && !live()
        {
            *self = Self::Cancelling(rows.clone())
        }
        let step = match self {
            Self::Sending(rows) => rows.next().map(Step::Send),
            Self::Cancelling(rows) => rows.next().map(Step::Cancel),
            Self::Drained => return None,
        };
        if step.is_none() {
            *self = Self::Drained
        }
        step
    }
}

pub struct Batch {
    pub key: LaunchId,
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
        attached: None,
    })
}

impl Batch {
    pub fn start(items: &[LaunchItem], session_id: u32, key: LaunchId, mail: Mail) -> Result<Self> {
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
                progress: Progress::Queued,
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
            let mut queue = Queue::Sending(0..paths.len());
            while let Some(step) = queue
                .next(|| token.load(Ordering::Acquire) && child().ok() == Some(Some(session_id)))
            {
                let index = match step {
                    Step::Cancel(i) => {
                        mail.post(Event::ListProgress(key, i, Progress::Cancelled));
                        continue;
                    }
                    Step::Send(i) => i,
                };
                let source = &paths[index];
                let sender = mail.clone();
                let post = move |progress| sender.post(Event::ListProgress(key, index, progress));
                post(Progress::Starting);
                match dispatch(source) {
                    Ok(None) => post(Progress::Duplicate),
                    Ok(Some(Started::Focused(_))) => {
                        post(Progress::window(LaunchState::Focused, true, true))
                    }
                    Ok(Some(Started::Process(_, None))) => {
                        post(Progress::window(LaunchState::Unknown, true, false))
                    }
                    Ok(Some(Started::Process(_, Some(watch)))) => {
                        post(Progress::Waiting);
                        let active = token.clone();
                        thread::spawn(move || {
                            let reused = watch.reused;
                            watch.track(&active, |state, done| {
                                post(Progress::window(state, done, reused))
                            });
                        });
                    }
                    Ok(Some(Started::Rejected(reason))) => post(Progress::Failed(reason)),
                    Ok(Some(Started::Elevation(_))) => {
                        post(Progress::Failed("Windows 未授予所需的权限。".into()))
                    }
                    Err(e) => post(Progress::Failed(format!("{e:#}"))),
                }
            }
            mail.post(Event::ListDispatched(key));
        });
        Ok(Self { key, active, rows })
    }

    pub fn update(&mut self, index: usize, progress: Progress) -> bool {
        let Some(row) = self.rows.get_mut(index) else {
            return false;
        };
        if !row.progress.accepts(&progress) {
            return false;
        }
        row.progress = progress;
        true
    }
    pub fn pending(&self) -> bool {
        self.rows.iter().any(|r| r.progress.pending())
    }
    pub fn label(&self) -> String {
        let n = self.rows.len();
        let (mut ready, mut pending, mut reused) = (0, 0, 0);
        for row in &self.rows {
            let p = &row.progress;
            ready += usize::from(p.displayed());
            pending += usize::from(p.pending());
            reused += usize::from(p.reused());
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
                let (summary, detail) = p.describe();
                let suffix = if detail.is_empty() {
                    String::new()
                } else {
                    format!("\r\n{detail}")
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
    fn cancellation_drains_the_unsubmitted_rows_once_even_if_the_session_returns() {
        let mut q = Queue::Sending(0..4);
        assert_eq!(q.next(|| true), Some(Step::Send(0)));
        assert_eq!(q.next(|| false), Some(Step::Cancel(1)));
        for i in [2, 3] {
            assert_eq!(q.next(|| panic!()), Some(Step::Cancel(i)))
        }
        assert_eq!(q.next(|| panic!()), None);
        assert!(matches!(q, Queue::Drained));
        assert_eq!(q.next(|| true), None);
    }
    #[test]
    fn pending_can_resume_during_observation_but_not_after_a_final_report() {
        use LaunchState::*;
        for (state, done, pending, shown) in [
            (Visible, false, false, true),
            (Hung, false, true, false),
            (Background, false, false, true),
            (Offscreen, false, true, false),
            (Offscreen, true, false, false),
            (Minimized, true, false, false),
            (Unknown, false, true, false),
            (Unknown, true, false, false),
        ] {
            let row = Progress::window(state, done, true);
            assert_eq!((row.pending(), row.displayed()), (pending, shown));
        }
    }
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
    fn late_reports_cannot_reopen_finished_failed_or_cancelled_rows() {
        let mut batch = Batch {
            key: LaunchId {
                epoch: 1,
                serial: 7,
            },
            active: Arc::new(AtomicBool::new(true)),
            rows: [
                Progress::Failed("failure".into()),
                Progress::Cancelled,
                Progress::Duplicate,
                Progress::window(LaunchState::Visible, true, false),
            ]
            .map(|progress| Row {
                source: "item".into(),
                progress,
            })
            .into(),
        };
        let stable = batch.details();
        for i in 0..=batch.rows.len() {
            batch.update(i, Progress::Starting);
            batch.update(i, Progress::Waiting);
            batch.update(i, Progress::window(LaunchState::Hung, false, false));
            assert!(!batch.pending());
            batch.update(i, Progress::window(LaunchState::Background, true, true));
            assert_eq!(batch.details(), stable);
        }
    }
    #[test]
    fn results_are_independent_and_process_creation_does_not_count_as_a_window() {
        let fresh = |serial| {
            let mut batch = Batch {
                key: LaunchId { epoch: 1, serial },
                active: Arc::new(AtomicBool::new(true)),
                rows: ["Item A", "Item B", "Item C"]
                    .map(|s| Row {
                        source: s.to_owned(),
                        progress: Progress::Queued,
                    })
                    .into(),
            };
            for i in 0..3 {
                assert!(!batch.update(i, Progress::Waiting));
                assert!(batch.update(i, Progress::Starting));
            }
            assert!(batch.update(0, Progress::Waiting));
            assert!(batch.update(2, Progress::Waiting));
            assert!(batch.label().contains("0/3") && batch.pending());
            assert!(batch.update(0, Progress::window(LaunchState::Background, false, true)));
            assert!(batch.update(2, Progress::window(LaunchState::HypWindow, true, false)));
            batch
        };
        let mut failed = fresh(7);
        assert!(failed.update(1, Progress::Failed("文件已移动".into())));
        assert!(!failed.pending());
        assert!(failed.label().contains("2/3"));
        assert!(failed.details().contains("文件已移动"));
        assert!(failed.details().contains("原窗口在后台"));

        let mut minimized = fresh(8);
        assert!(minimized.update(1, Progress::Waiting));
        assert!(minimized.update(1, Progress::window(LaunchState::Visible, false, false)));
        assert!(minimized.label().contains("3/3 · 沿用 1 个原窗口"));
        assert!(minimized.update(1, Progress::window(LaunchState::Minimized, true, false)));
        assert!(minimized.label().contains("2/3"));
        assert!(minimized.details().contains("还原"));

        let mut batch = fresh(9);
        let active = batch.active.clone();
        assert!(batch.update(1, Progress::Waiting));
        for state in ["hung", "unknown", "offscreen", "slow", "hypWaiting"] {
            assert!(batch.update(
                1,
                Progress::window(LaunchState::worker(state).unwrap(), false, false),
            ));
            assert!(batch.pending() && batch.label().contains("正在启动"));
        }
        batch.update(1, Progress::window(LaunchState::Unknown, true, false));
        assert!(!batch.pending() && batch.label().contains("1 项需查看"));
        drop(batch);
        assert!(!active.load(Ordering::Acquire));
    }
}
