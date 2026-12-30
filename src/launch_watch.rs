//! A launch receipt only confirms process creation. Watch the window on the
//! worker's desktop, independently of the command pipe and its next launch.
use crate::{
    bridge::{Pipe, valid},
    common::*,
    launch_window,
};

const PREFIX: &str = "DesktopTwin.Window.";
const WINDOW_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct LastLaunch {
    pub serial: u64,
    pub requested: Option<Instant>,
    pub elapsed_ms: Option<u64>,
    pub file: String,
    pub pid: u32,
    pub state: LaunchState,
    pub detail: String,
    pub remember: bool,
}
impl LastLaunch {
    pub fn snapshot(&self) -> Json {
        if self.state == LaunchState::Idle {
            return Json::Null;
        }
        let current_pid = (self.pid != 0 && !self.state.hides_pid()).then_some(self.pid);
        let label = message(self.state.as_str()).trim_end_matches(" · 点此查看");
        if self.state == LaunchState::ApprovalRequired {
            return json!({"status":self.state.as_str(),"pid":null,"message":label,
               "program":Path::new(&self.file).file_name().and_then(|s|s.to_str())});
        }
        json!({"status":self.state.as_str(),"pid":current_pid,"message":label})
    }
    pub fn label(&self) -> String {
        let name = Path::new(&self.file)
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy();
        format!("{} · {}", message(self.state.as_str()), name)
    }
    pub fn details(&self) -> String {
        let pid = if self.pid != 0 {
            format!(" · PID {}", self.pid)
        } else {
            String::new()
        };
        let timing = self
            .elapsed_ms
            .map_or_else(String::new, |ms| format!("\n收到该状态时距请求 {ms} ms"));
        format!(
            "{}{pid}{timing}\n{}\n{}\n\n{}",
            message(self.state.as_str()),
            self.file,
            self.detail,
            help(self.state.as_str())
        )
    }
    pub fn pending(&self, path: &str) -> bool {
        self.file.eq_ignore_ascii_case(path) && self.state.pending()
    }
    pub fn admit(&self, path: &str, busy: bool, interactive: bool) -> Admission {
        match (busy, self.file.eq_ignore_ascii_case(path), interactive) {
            (true, true, true) => Admission::Ignored,
            (true, _, _) => Admission::Busy,
            (false, true, true) if self.state.pending() => Admission::ShowPrevious,
            (false, true, false) if self.state.pending() => Admission::Duplicate,
            _ => Admission::Start,
        }
    }
    pub fn follows(&self, epoch: u64, key: LaunchId, pid: u32) -> bool {
        key.epoch == epoch && key.serial == self.serial && pid != 0 && pid == self.pid
    }
    pub fn transition(&mut self, next: LaunchState, now: Instant) -> Option<Badge> {
        use LaunchState::*;
        if self.state == next {
            return None;
        }
        let allowed = match self.state {
            Idle => matches!(next, Starting | ApprovalRequired | Skipped),
            Starting | Preparing => {
                matches!(next, Waiting | Focused | Failed | ApprovalRequired)
                    || (self.state == Starting && next == Preparing)
            }
            Waiting | Hung | Slow | Visible | Background | Offscreen | Unknown | HypWaiting => {
                LaunchState::worker(next.as_str()).is_some()
            }
            _ => false,
        };
        if !allowed {
            return None;
        }
        self.state = next;
        self.elapsed_ms = self
            .requested
            .map(|start| now.saturating_duration_since(start).as_millis() as u64);
        Some(match next {
            Starting => Badge::Prepare,
            Preparing | Waiting | Slow | Hung | HypWaiting => Badge::Persistent,
            Visible | Focused | HypWindow => Badge::Brief,
            _ => Badge::Detail,
        })
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum Admission {
    Start,
    Ignored,
    Busy,
    ShowPrevious,
    Duplicate,
}
#[derive(Debug, Eq, PartialEq)]
pub enum Badge {
    Persistent,
    Prepare,
    Brief,
    Detail,
    Batch,
}
impl Badge {
    pub fn timer(self) -> u32 {
        match self {
            Badge::Persistent => 0,
            Badge::Prepare => 1500,
            Badge::Brief => 4000,
            Badge::Detail => 14000,
            Badge::Batch => 18000,
        }
    }
}

/// An affirmative response is valid only for the exact session and
/// connection that displayed the prompt. Consume it, including on cancel.
pub struct Approval {
    pub session: u32,
    pub epoch: u64,
}
impl Approval {
    pub fn confirm(
        self,
        accepted: bool,
        current: impl FnOnce() -> Result<(u32, u64)>,
    ) -> Result<bool> {
        if !accepted {
            return Ok(false);
        }
        ensure!(
            current()? == (self.session, self.epoch),
            "分身已改变，未启动。"
        );
        Ok(true)
    }
}
#[derive(Debug, Eq, PartialEq)]
enum WatchStream {
    Accepting { worker: u32, begin: Instant },
    Streaming { until: Instant },
    Ended,
}
impl WatchStream {
    fn connect(&mut self, accept: impl FnOnce(Instant) -> Result<u32>) -> Result<()> {
        let Self::Accepting { worker, begin } = std::mem::replace(self, Self::Ended) else {
            bail!("Unexpected connection")
        };
        ensure!(accept(begin + ms(4000))? == worker, "窗口检查助手已改变");
        *self = Self::Streaming {
            until: begin + ms(36000),
        };
        Ok(())
    }
    fn next(&mut self, active: bool) -> Option<Instant> {
        match *self {
            Self::Streaming { until } if active => Some(until),
            _ => {
                *self = Self::Ended;
                None
            }
        }
    }
    fn report(&mut self, report: &Json) -> Result<(LaunchState, bool)> {
        let previous = std::mem::replace(self, Self::Ended);
        ensure!(
            matches!(previous, Self::Streaming { .. }),
            "Unexpected window report"
        );
        let state = report["state"]
            .as_str()
            .and_then(LaunchState::worker)
            .context("无效的窗口检查状态")?;
        let done = report["done"].as_bool().context("缺少窗口检查状态")?;
        if !done {
            *self = previous
        }
        Ok((state, done))
    }
}

pub struct Watch {
    pub name: String,
    // Reusing a window need not grant foreground focus. Keep the receipt
    // separate from the visibility reports that follow.
    pub reused: bool,
    channel: Pipe,
    worker: u32,
}
impl Watch {
    pub fn new(worker: u32) -> Result<Self> {
        let name = format!("{PREFIX}{}", nonce());
        Ok(Self {
            channel: Pipe::server(&name)?,
            name,
            reused: false,
            worker,
        })
    }
    pub fn receive(
        mut self,
        active: &AtomicBool,
        mut update: impl FnMut(LaunchState, bool),
    ) -> Result<()> {
        if !active.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut stream = WatchStream::Accepting {
            worker: self.worker,
            begin: Instant::now(),
        };
        stream.connect(|deadline| self.channel.accept(Some(deadline)))?;
        while let Some(until) = stream.next(active.load(Ordering::Acquire)) {
            let report = self.channel.recv(256, Some(until))?;
            if !active.load(Ordering::Acquire) {
                break;
            }
            let (state, done) = stream.report(&report)?;
            update(state, done);
        }
        Ok(())
    }
    pub fn track(self, active: &AtomicBool, mut update: impl FnMut(LaunchState, bool)) {
        if let Err(e) = self.receive(active, &mut update) {
            log(format!("窗口检查失败 {e:#}"));
            if active.load(Ordering::Acquire) {
                update(LaunchState::Unknown, true);
            }
        }
    }
}

pub fn displayed(state: &str) -> bool {
    matches!(
        state,
        "visible" | "background" | "focused" | "hypWindow" | "handoff"
    )
}

fn feedback(state: &'static str, elapsed: Duration) -> (&'static str, bool) {
    let expired = elapsed >= WINDOW_TIMEOUT;
    match state {
        "waiting" if expired => ("timeout", true),
        "waiting" if elapsed >= ms(3000) => ("slow", false),
        "hung" if expired => ("unresponsive", true),
        "minimized" | "exited" | "handoff" => (state, true),
        _ => (state, expired),
    }
}

static LATEST: AtomicU64 = AtomicU64::new(0);
pub struct Ticket {
    serial: u64,
    previous: Option<usize>,
}
pub fn begin(interactive: bool) -> Ticket {
    Ticket {
        serial: LATEST.fetch_add(1, Ordering::Relaxed).wrapping_add(1),
        previous: interactive.then(|| unsafe { GetForegroundWindow() as usize }),
    }
}

pub fn observe(
    name: &str,
    parent: u32,
    file: &str,
    target: u32,
    created: u64,
    ticket: Ticket,
) -> Result<()> {
    ensure!(valid(name, PREFIX));
    let mut pipe = Pipe::open(name, parent)?;
    let start = Instant::now();
    let hyp = crate::hoyoplay::core_for(file);
    let mut hyp_since = None;
    let mut visible_since = None;
    let mut offered = false;
    let mut button = None;
    let mut last = "";
    loop {
        // Only the first window of a recent interactive request may ask for focus.
        // Never pull a window back after the user switches to something else.
        let latest = ticket.serial == LATEST.load(Ordering::Relaxed);
        let focus = ticket
            .previous
            .filter(|_| latest && visible_since.is_none() && start.elapsed() < ms(3000));
        let mut state = launch_window::inspect_with_focus(target, created, focus).as_str();
        let mut delay = 250;
        let (status, done) = if let Some(core) = &hyp {
            // The bootstrapper can display an error dialog and then exit.
            // Only the actual versioned HYP.exe counts as a confirmed window.
            hyp_feedback(
                &mut hyp_since,
                launch_window::visible_for_file(core),
                state == "exited",
                elevated(),
                start.elapsed(),
            )
        } else if state == "background" && last == "visible" {
            ("visible", true)
        } else {
            if state != "background" || !latest {
                button = None;
            } else if ticket.previous.is_some() && !offered && !elevated() {
                button = launch_window::SwitchButton::new(file, target, created);
                offered = button.is_some();
            }
            if state == "exited" {
                // A short-lived bootstrapper can hand off to a different PID.
                // Never report an unrelated window or automatically run it twice.
                for _ in 0..5 {
                    if launch_window::visible_for_file(file).is_some() {
                        state = "handoff";
                        break;
                    }
                    pause(180);
                }
            }
            let elapsed = start.elapsed();
            delay = if elapsed < ms(2000) && state != "visible" {
                100
            } else {
                500
            };
            if matches!(state, "visible" | "background") {
                // Keep checking briefly after first paint to catch a stalled UI.
                let since = visible_since.get_or_insert_with(Instant::now);
                let duration = ms(if button.is_some() { 12000 } else { 7500 });
                (
                    state,
                    since.elapsed() >= duration || elapsed >= WINDOW_TIMEOUT,
                )
            } else {
                visible_since = None;
                feedback(state, elapsed)
            }
        };
        if status != last || done {
            pipe.send(
                &json!({"state":status,"done":done}),
                Instant::now() + ms(1500),
            )?;
            last = status;
        }
        if done {
            return Ok(());
        }
        if let Some(switch) = button.as_ref() {
            if !switch.wait(120) {
                button = None;
            }
        } else {
            pause(delay);
        }
    }
}

fn hyp_feedback(
    since: &mut Option<(u32, Duration)>,
    visible: Option<u32>,
    exited: bool,
    admin: bool,
    elapsed: Duration,
) -> (&'static str, bool) {
    // A disappearing splash or a replacement process starts a fresh interval.
    // Keep the deadline relative to the original request, not the latest PID.
    if since.map(|(pid, _)| pid) != visible {
        *since = visible.map(|pid| (pid, elapsed));
    }
    if since.is_some_and(|(_, start)| elapsed.min(WINDOW_TIMEOUT).saturating_sub(start) >= ms(500))
    {
        ("hypWindow", true)
    } else if visible.is_none() && exited && !admin && elapsed >= ms(1500) {
        ("hypAdmin", true)
    } else if elapsed >= WINDOW_TIMEOUT {
        ("hypUnknown", true)
    } else {
        ("hypWaiting", false)
    }
}

pub fn message(state: &str) -> &'static str {
    match state {
        "starting" => "正在启动",
        "approvalRequired" => "需要用户确认管理员权限，未启动",
        "preparing" => "等待启动确认 · 点此查看",
        "focused" => "已切换到原窗口",
        "skipped" => "已跳过管理员目标 · 点此查看",
        "failed" => "启动失败 · 点此查看",
        _ => window_message(state).unwrap_or(UNKNOWN),
    }
}

const UNKNOWN: &str = "无法确认窗口 · 点此查看";

// Only these states are valid reports from the worker. The host owns the rest.
fn window_message(state: &str) -> Option<&'static str> {
    Some(match state {
        "hypWaiting" => "等待 HoYoPlay 主窗口",
        "hypAdmin" => "HoYoPlay 需要管理员 · 点此查看",
        "hypWindow" => "已检测到 HoYoPlay 主窗口",
        "hypUnknown" => "未确认 HoYoPlay 主窗口 · 点此查看",
        "waiting" => "等待窗口出现",
        "slow" => "仍未出现窗口 · 点此查看",
        "timeout" => "30 秒未见窗口 · 点此查看",
        "visible" => "已显示窗口",
        "background" => "窗口在后台",
        "handoff" => "检测到同程序窗口",
        "minimized" => "窗口已最小化",
        "offscreen" => "窗口在屏幕外 · 点此查看",
        "hung" => "窗口未响应 · 点此查看",
        "unresponsive" => "窗口仍未响应 · 点此查看",
        "exited" => "进程已退出 · 点此查看",
        "unknown" => UNKNOWN,
        _ => return None,
    })
}

pub fn help(state: &str) -> &'static str {
    match state {
        "hypWaiting" => "启动器已运行，正在检查 HYP.exe 的实际窗口。",
        "hypAdmin" => {
            "启动器已退出。该版本的 HYP.exe 要求管理员权限，分身中没有检测到它的可见窗口。可使用 DesktopTwin-HoYoPlay.exe 单次启动，无需注销分身。"
        }
        "hypUnknown" => "未检测到 HYP.exe 的可见窗口，请查看分身任务栏、托盘和 HoYoPlay 日志。",
        "starting" | "preparing" => {
            "尚未收到助手的启动或切换结果。刚登录时分身可能仍在准备，请勿重复启动。"
        }
        "slow" | "waiting" | "timeout" => {
            "程序仍在运行，但尚未检测到可用窗口。请查看分身的任务栏和托盘。部分程序只允许一个实例，也请检查主桌面是否已打开。请勿反复启动。"
        }
        "exited" => {
            "启动的进程已经退出，未确认同一程序的窗口。它可能已转交给其他程序，或启动时出错。请检查主桌面和分身的任务栏。"
        }
        "hung" | "unresponsive" => {
            "Windows 报告窗口未响应。程序可能还在加载，请先等待恢复，避免重复启动。"
        }
        "minimized" => "请从分身任务栏还原窗口。",
        "background" => "请点击分身内的「切换到」按钮或任务栏上的程序图标。无需再次启动。",
        "offscreen" => "窗口在分身显示区域之外。可再次从工具栏打开同一程序，尝试将原窗口移回屏幕。",
        "handoff" => "启动进程已退出，分身中有相同路径的程序窗口。请检查该窗口。",
        "unknown" => "无法确认程序的窗口状态。请检查分身的任务栏和托盘。",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn window_stream_requires_the_right_worker_and_an_explicit_done_bit() -> Result<()> {
        let begin = Instant::now();
        let initial = || WatchStream::Accepting { worker: 7, begin };
        let mut bad = initial();
        assert!(bad.connect(|_| Ok(8)).is_err());
        assert_eq!(bad, WatchStream::Ended);
        let mut stream = initial();
        stream.connect(|end| {
            assert_eq!(end, begin + ms(4000));
            Ok(7)
        })?;
        let until = begin + ms(36000);
        for done in [false, true] {
            assert_eq!(stream.next(true), Some(until));
            let report = stream.report(&json!({"state":"unknown","done":done}))?;
            assert_eq!(report.1, done);
        }
        assert!(stream.next(true).is_none());
        for msg in [
            json!({"state":"visible"}),
            json!({"state":"focused","done":true}),
        ] {
            let mut stream = initial();
            stream.connect(|_| Ok(7))?;
            assert!(stream.report(&msg).is_err());
            assert_eq!(stream, WatchStream::Ended);
        }
        let mut cancelled = initial();
        cancelled.connect(|_| Ok(7))?;
        assert!(cancelled.next(false).is_none() && cancelled.next(true).is_none());
        Ok(())
    }
    #[test]
    fn tracking_reports_unknown_once_on_bad_input_and_nothing_after_cancel() -> Result<()> {
        let watch = Watch::new(pid())?;
        let name = watch.name.clone();
        let thread = thread::spawn(move || -> Result<()> {
            let mut sender = Pipe::open(&name, pid())?;
            sender.send(
                &json!({"state":"failed","done":true}),
                Instant::now() + ms(2500),
            )
        });
        let active = AtomicBool::new(true);
        let mut updates = Vec::new();
        watch.track(&active, |s, d| updates.push((s, d)));
        thread.join().unwrap()?;
        assert_eq!(updates, vec![(LaunchState::Unknown, true)]);
        active.store(false, Ordering::Release);
        Watch::new(pid())?.track(&active, |_, _| panic!("late report"));
        Ok(())
    }
    #[test]
    fn distinguishes_slow_start_from_a_hung_or_exited_process() {
        assert_eq!(feedback("waiting", ms(2999)), ("waiting", false));
        assert_eq!(feedback("waiting", ms(3000)), ("slow", false));
        assert_eq!(feedback("waiting", ms(30000)), ("timeout", true));
        assert_eq!(feedback("hung", ms(9000)), ("hung", false));
        assert_eq!(feedback("hung", ms(30000)), ("unresponsive", true));
        assert_eq!(feedback("exited", ms(300)), ("exited", true));
        for state in ["unknown", "offscreen"] {
            assert_eq!(feedback(state, ms(29999)), (state, false));
            assert_eq!(feedback(state, ms(30000)), (state, true));
        }
        for s in ["slow", "hung", "exited", "timeout", "unknown"] {
            assert!(!help(s).is_empty());
            assert_ne!(message(s), message("visible"));
        }
    }

    #[test]
    fn worker_cannot_report_host_decisions() {
        for state in [
            "focused",
            "approvalRequired",
            "skipped",
            "starting",
            "failed",
            "",
        ] {
            assert!(LaunchState::worker(state).is_none());
        }
        assert!(LaunchState::worker("unknown").is_some());
    }

    #[test]
    fn hoyoplay_checks_the_core_and_never_assumes_elevation_will_fix_every_exit() {
        let mut since = None;
        let mut check = |pid, exited, admin, t| hyp_feedback(&mut since, pid, exited, admin, ms(t));
        let waiting = ("hypWaiting", false);
        assert_eq!(check(None, false, false, 2500), waiting);
        assert_eq!(check(None, true, false, 2500), ("hypAdmin", true));
        assert_eq!(check(Some(3), true, false, 2500), waiting);
        assert_eq!(check(Some(3), true, false, 3000), ("hypWindow", true));
        assert_eq!(check(None, true, true, 3500), waiting);
        assert_eq!(check(None, true, true, 30000), ("hypUnknown", true));
    }

    #[test]
    fn hoyoplay_needs_one_continuously_visible_pid_within_the_original_deadline() {
        let mut since = None;
        let mut check = |pid, t| hyp_feedback(&mut since, pid, true, true, ms(t));
        for (pid, t) in [
            (Some(3), 0),
            (None, 250),
            (Some(3), 500),
            (Some(7), 750),
            (Some(7), 1249),
        ] {
            assert_eq!(check(pid, t), ("hypWaiting", false));
        }
        assert_eq!(check(Some(7), 1250), ("hypWindow", true));
        assert_eq!(check(Some(9), 29750), ("hypWaiting", false));
        assert_eq!(check(Some(9), 30000), ("hypUnknown", true));
    }
    #[test]
    fn single_receipts_are_serialized_and_badges_do_not_erase_the_result() {
        use LaunchState::*;
        let t = Instant::now();
        let mut r = LastLaunch {
            serial: 4,
            requested: Some(t),
            file: "A.exe".into(),
            ..Default::default()
        };
        assert_eq!(r.admit("a.exe", false, true), Admission::Start);
        assert_eq!(r.transition(Starting, t).unwrap().timer(), 1500);
        assert_eq!(r.admit("A.exe", true, true), Admission::Ignored);
        assert_eq!(r.admit("A.exe", true, false), Admission::Busy);
        assert_eq!(r.admit("B.exe", true, true), Admission::Busy);
        assert_eq!(
            r.transition(Preparing, t + ms(1500)),
            Some(Badge::Persistent)
        );
        assert!(r.transition(Preparing, t + ms(1600)).is_none());
        assert_eq!(r.elapsed_ms, Some(1500));
        r.pid = 10;
        let key = LaunchId {
            epoch: 2,
            serial: 4,
        };
        assert!(r.follows(2, key, 10));
        assert!(!r.follows(3, key, 10));
        assert!(!r.follows(2, key, 11));
        assert!(!r.follows(2, LaunchId { serial: 5, ..key }, 10));
        assert_eq!(r.transition(Waiting, t + ms(2000)).unwrap().timer(), 0);
        assert_eq!(r.admit("a.EXE", false, true), Admission::ShowPrevious);
        assert_eq!(r.admit("A.exe", false, false), Admission::Duplicate);
        assert_eq!(r.admit("B.exe", false, false), Admission::Start);
        assert_eq!(r.transition(Visible, t + ms(2300)).unwrap().timer(), 4000);
        assert_eq!(r.transition(Hung, t + ms(3000)).unwrap().timer(), 0);
        assert_eq!(
            r.transition(Unresponsive, t + ms(30000)).unwrap().timer(),
            14000
        );
        assert!(r.transition(Visible, t + ms(30001)).is_none());
        assert_eq!(r.snapshot()["status"], "unresponsive");
        assert_eq!(r.elapsed_ms, Some(30000));
        assert_eq!(Badge::Batch.timer(), 18000);
    }
    #[test]
    fn cancelled_or_stale_approval_cannot_submit_an_elevated_request() -> Result<()> {
        let ask = || Approval {
            session: 3,
            epoch: 5,
        };
        assert!(!ask().confirm(false, || panic!())?);
        assert!(ask().confirm(true, || Ok((3, 6))).is_err());
        assert!(ask().confirm(true, || Ok((4, 5))).is_err());
        assert!(ask().confirm(true, || bail!("watch mode")).is_err());
        assert!(ask().confirm(true, || Ok((3, 5)))?);
        let mut r = LastLaunch::default();
        let now = Instant::now();
        r.transition(LaunchState::Starting, now);
        assert_eq!(
            r.transition(LaunchState::ApprovalRequired, now),
            Some(Badge::Detail)
        );
        assert!(r.transition(LaunchState::Waiting, now).is_none());
        Ok(())
    }
    #[test]
    fn pending_dedup_and_worker_vocabulary() {
        let mut l = LastLaunch {
            file: r"C:\A.exe".into(),
            pid: 32,
            ..Default::default()
        };
        assert!(l.snapshot().is_null());
        for s in [
            "starting",
            "preparing",
            "focused",
            "failed",
            "approvalRequired",
            "skipped",
            "hypWaiting",
            "hypAdmin",
            "hypWindow",
            "hypUnknown",
            "waiting",
            "slow",
            "timeout",
            "visible",
            "background",
            "handoff",
            "minimized",
            "offscreen",
            "hung",
            "unresponsive",
            "exited",
            "unknown",
        ] {
            l.state = match s {
                "starting" => LaunchState::Starting,
                "preparing" => LaunchState::Preparing,
                "failed" => LaunchState::Failed,
                "focused" => LaunchState::Focused,
                "approvalRequired" => LaunchState::ApprovalRequired,
                "skipped" => LaunchState::Skipped,
                _ => LaunchState::worker(s).unwrap(),
            };
            assert_eq!(l.snapshot()["status"], s);
            assert!(!l.label().is_empty());
            assert_eq!(l.state.displayed(), displayed(s));
            assert_eq!(
                l.pending(r"c:\a.EXE"),
                matches!(s, "waiting" | "slow" | "hung" | "hypWaiting")
            );
            assert!(!l.pending(r"C:\other.exe"));
            assert_eq!(
                l.snapshot()["pid"].is_null(),
                s.starts_with("hyp") || s == "handoff" || s == "approvalRequired"
            );
            assert_eq!(
                displayed(s),
                matches!(
                    s,
                    "visible" | "background" | "focused" | "hypWindow" | "handoff"
                )
            );
            assert_eq!(
                LaunchState::worker(s).is_some(),
                !matches!(
                    s,
                    "starting"
                        | "preparing"
                        | "focused"
                        | "failed"
                        | "approvalRequired"
                        | "skipped"
                )
            );
        }
    }
    #[test]
    fn completion_allows_retry_and_snapshot_omits_local_paths() {
        let mut item = LastLaunch {
            file: r"C:\Private\app.exe".into(),
            detail: "sensitive text".into(),
            state: LaunchState::Hung,
            ..Default::default()
        };
        assert!(item.pending(r"c:\private\APP.EXE"));
        item.state = LaunchState::worker(feedback("hung", ms(30000)).0).unwrap();
        assert!(!item.pending(&item.file));
        let state = item.snapshot().to_string();
        assert!(!state.contains("Private") && !state.contains("sensitive"));
        assert!(!state.contains("点此查看"));
        item.pid = 42;
        item.state = LaunchState::Handoff;
        assert!(item.snapshot()["pid"].is_null());
    }
}
