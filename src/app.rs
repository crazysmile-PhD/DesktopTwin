use crate::lifecycle::{
    Advance, Attempts, AutoStart, Close, CloseKind, Consent, Due, Entry, Feature, Generation,
    Logoff, Phase, Process, RdpSlot, Retry, Role,
};
use crate::{
    agent, bridge,
    common::*,
    control::{Control, Dispatch, Receiver, Snapshot},
    fps, guard,
    input::{Input, Packet, RelativeInput},
    launch_watch::{Admission, Approval, Badge, LastLaunch, QuickHistory},
    rdp::Rdp,
    settings::{Persistence, Position, Session, Settings, tr},
    timers::{self, Timer},
    ui::{self, *},
    window::{Frame, Interaction, Request, Visibility},
};
use std::sync::mpsc;
use windows_sys::Win32::UI::Shell::{NIM_ADD, NIM_DELETE};
struct App {
    h: HWND,
    bar: HWND,
    mail: Mail,
    rdp: Rdp,
    slot: RdpSlot,
    cfg: Settings,
    role: Role,
    control: Control,
    phase: Phase,
    attempts: Attempts,
    auto: AutoStart,
    work: Generation,
    guard: Option<guard::Guard>,
    agent_peer: Receiver,
    input: RelativeInput,
    snapshot: Snapshot,
    error: Option<String>,
    status: String,
    frame: Frame,
    interaction: Interaction,
    persistence: Persistence,
    process: Process,
    dispatch: Dispatch,
    last_launch: LastLaunch,
    batch: Option<crate::batch::Batch>,
    meter: fps::History,
    last_issue: crate::issue::History,
    diagnostics: crate::diag::Diagnostics,
}
struct SingleLaunch {
    key: LaunchId,
    active: Arc<AtomicBool>,
    ready: Option<bridge::Ready>,
    attached: Option<crate::control::AttachedLaunch>,
}
struct AltRelease;
impl Drop for AltRelease {
    fn drop(&mut self) {
        let _ = agent::send(&[agent::key(0, 0x38, 10)]);
    }
}
impl App {
    fn new(h: HWND, bar: HWND, mail: Mail, cfg: Settings, role: Role) -> Result<Self> {
        let rdp = Rdp::new(h, mail.clone(), 1)?;
        Ok(Self {
            h,
            bar,
            mail,
            rdp,
            slot: RdpSlot::Fresh,
            frame: Frame::new(cfg.window.small_window_mode),
            interaction: Interaction::default(),
            cfg,
            role,
            control: Control::default(),
            phase: Phase::Idle,
            attempts: Attempts::new(false),
            auto: AutoStart::Off,
            work: Generation::default(),
            guard: None,
            agent_peer: Receiver::default(),
            input: RelativeInput::Disabled,
            snapshot: Snapshot::Unread,
            error: None,
            status: tr("Main.Status.NotStarted"),
            persistence: Persistence::Clean,
            process: Process::Running,
            dispatch: Dispatch::Idle,
            last_launch: LastLaunch::default(),
            batch: None,
            meter: fps::History::default(),
            last_issue: crate::issue::History::default(),
            diagnostics: crate::diag::Diagnostics::default(),
        })
    }
    fn timer(&self, timer: Timer, delay: u32) {
        timers::set(self.h, timer, delay)
    }
    fn mark(&mut self) {
        if let Some(delay) = self
            .persistence
            .mark(!self.role.agent() && !self.cfg.protected())
        {
            self.timer(Timer::Save, delay)
        }
    }
    fn save(&mut self) -> Result<()> {
        self.timer(Timer::Save, 0);
        self.persistence.flush(|| self.cfg.save())
    }
    fn position(&mut self) {
        let Frame::Windowed(mode) = self.frame else {
            return;
        };
        if !Visibility::read(self.h).save_position(self.role, unsafe { IsZoomed(self.h) != 0 }) {
            return;
        }
        let r = rect(self.h);
        let p = Position {
            left: r.left,
            top: r.top,
        };
        let slot = mode.slot(&mut self.cfg.window);
        if !slot
            .as_ref()
            .is_some_and(|v| v.left == p.left && v.top == p.top)
        {
            *slot = Some(p);
            self.mark()
        }
    }
    fn layout(&self) {
        place(
            self.h,
            self.bar,
            self.rdp.h,
            self.frame.full(),
            self.frame.shown(),
            self.rdp.desktop.current(self.cfg.session.size()),
        )
    }
    fn refresh(&self) {
        if self.role.agent() {
            return;
        }
        let live = self.phase == Phase::Live;
        let (x, y) = self.cfg.session.size();
        let label = if live {
            format!(
                "{}   ·   {} × {}   {}",
                tr("Main.Status.Connected"),
                x,
                y,
                self.status
            )
        } else {
            self.status.clone()
        };
        ui::update(
            self.h,
            self.bar,
            &self.cfg,
            live,
            self.phase.can_start(),
            self.frame.full(),
            label,
        )
    }
    fn announce(&mut self, s: String) {
        log(&s);
        self.status = s;
        self.refresh()
    }
    fn launch_status(&mut self, status: LaunchState) {
        let Some(badge) = self.last_launch.transition(status, Instant::now()) else {
            return;
        };
        log(format!(
            "启动状态 {status} · PID {} · 请求后 {} ms",
            self.last_launch.pid,
            self.last_launch.elapsed_ms.unwrap_or_default()
        ));
        if self.role.agent() {
            return;
        }
        if self.last_launch.history.observe(status)
            && self.cfg.launch.remember_quick(&self.last_launch.file)
        {
            self.mark();
            self.refresh();
        }
        ui::update_launch(self.bar, self.last_launch.label());
        self.frame.reveal(Instant::now());
        self.toolbar();
        self.timer(Timer::Launch, badge.timer());
    }
    fn focus(&self) -> bool {
        Visibility::read(self.h) == Visibility::Foreground
    }
    fn release(&mut self) {
        if let Some(i) = self.input.as_mut() {
            i.off()
        }
        self.timer(Timer::Input, 0)
    }
    fn poll(&mut self) {
        if !self.interaction.poll(
            unsafe { IsWindowEnabled(self.h) != 0 },
            self.focus(),
            self.watch_mode(),
        ) {
            self.release();
            return;
        }
        if let Some(i) = self.input.as_mut() {
            let delay = i.tick(self.h, self.rdp.h);
            self.timer(Timer::Input, delay)
        }
    }
    // Suspend relative input for modal UI, including cancellation and errors.
    fn dialog<T>(&mut self, show: impl FnOnce(&Self) -> T) -> T {
        self.interaction.enter();
        self.release();
        let result = show(self);
        self.interaction.resume();
        self.poll();
        result
    }
    fn ask(&mut self, message: &str) -> bool {
        self.dialog(|app| confirm(app.h, message))
    }
    fn mouse(&mut self) {
        self.release();
        self.input = RelativeInput::Disabled;
        if self.phase == Phase::Live
            && self.cfg.session.relative_mouse_mode
            && !self.role.agent()
            && let Some(id) = self.control.session()
        {
            self.input = Input::start(id, self.work.epoch(), self.mail.clone());
            self.poll()
        }
    }
    fn invalidate(&mut self) {
        self.batch = None;
        self.control.disconnect();
        self.work.invalidate();
        self.meter.reset();
        self.release();
        self.input = RelativeInput::Disabled;
        self.agent_peer = Receiver::default();
        self.dispatch = Dispatch::Idle;
        self.last_launch = LastLaunch::default();
        self.timer(Timer::Launch, 0);
        if !self.role.agent() {
            ui::update_launch(self.bar, String::new());
        }
        self.guard.take();
        self.snapshot = Snapshot::Unread;
        self.timer(Timer::Connection, 0)
    }
    fn fail(&mut self, s: String) {
        self.invalidate();
        self.phase = self.phase.fail();
        self.error = Some(s.clone());
        self.remember(&s);
        self.rdp.disconnect();
        self.control.release();
        unsafe {
            ShowWindow(self.rdp.h, SW_HIDE);
        }
        self.announce(s)
    }
    fn connect(&mut self, settings: bool, allow: bool) -> Result<()> {
        ensure!(
            !self.control.attached(),
            "Attached agents do not own the RDP connection"
        );
        ensure!(!self.phase.closing(), "正在注销");
        if !settings && !self.phase.can_start() {
            return Ok(());
        }
        let existing = child()?;
        ensure!(
            self.phase.check_previous(existing),
            "正在等待旧分身完成注销"
        );
        match self
            .role
            .consent(self.cfg.child_session_notice_accepted, allow)
        {
            Consent::Remembered | Consent::ThisRequest => {}
            Consent::NeedsOptIn => bail!("请明确提供 -EnableChildSessions"),
            Consent::Confirm => {
                let message = if elevated() {
                    tr("Startup.FirstRun.Message")
                } else {
                    "将以普通权限连接 Windows 子会话，分身和主桌面使用同一账户及文件。关闭并注销分身会结束其中的程序，请先保存工作。是否继续？".into()
                };
                if !self.ask(&message) {
                    return Ok(());
                }
                self.cfg.child_session_notice_accepted = true;
                self.mark();
            }
        }
        match Feature::check(enabled()?, elevated) {
            Feature::Enabled => {}
            Feature::NeedsAdmin => {
                bail!("请以管理员身份运行 DesktopTwin.exe，先启用 Windows 子会话。")
            }
            Feature::Enable => unsafe { yes(WTSEnableChildSessions(1))? },
        }
        self.control.reserve(existing, || {
            let lock = Handle::wrap(unsafe {
                CreateMutexW(null(), 0, w(r"Global\DesktopTwin.Connection").as_ptr())
            })?;
            ensure!(
                unsafe { GetLastError() } != ERROR_ALREADY_EXISTS,
                "已有连接，请用 attach 接入当前分身。"
            );
            Ok((lock, child()?))
        })?;
        self.auto = AutoStart::new(self.role, settings, existing);
        self.attempts = Attempts::new(settings);
        self.error = None;
        self.begin()
    }
    fn begin(&mut self) -> Result<()> {
        self.invalidate();
        self.phase = Phase::Drain(Instant::now() + ms(10000));
        self.rdp.disconnect();
        self.announce(tr("Main.Status.Connecting"));
        self.advance()
    }
    fn advance(&mut self) -> Result<()> {
        let Phase::Drain(deadline) = self.phase else {
            return Ok(());
        };
        match self
            .slot
            .advance(self.rdp.state(), deadline, Instant::now())
        {
            Advance::Expired => bail!("RDP 释放超时"),
            Advance::Wait => {
                self.timer(Timer::Connection, 200);
                return Ok(());
            }
            Advance::UseInitial => {}
            Advance::Replace => {
                self.rdp = Rdp::new(self.h, self.mail.clone(), self.work.epoch())
                    .context("重新创建 RDP 控件")?;
            }
        }
        self.slot = RdpSlot::Used;
        self.layout();
        let before = child()?;
        if let Some(id) = self.control.session() {
            ensure!(before == Some(id), "会话已改变，已取消重连")
        }
        self.auto.observe(before);
        self.work.start();
        let (fb, hw) = self
            .rdp
            .setup(&self.cfg.session, self.role.agent())
            .context("设置 RDP 会话")?;
        self.guard = if !self.role.agent() && before.is_none() {
            guard::start()
        } else {
            None
        };
        log(format!(
            "连接尝试 {} · 共享缓冲区请求={fb} 硬件解码请求={hw} 临时间隔={} ",
            self.attempts.number(),
            self.guard.is_some()
        ));
        self.phase = Phase::Connecting(Instant::now() + ms(60000));
        self.timer(Timer::Connection, 60000);
        unsafe {
            ShowWindow(self.rdp.h, SW_SHOWNA);
        }
        self.rdp.connect().context("连接 RDP 分身")
    }
    fn retry(&mut self, why: String) {
        let wait = match self.attempts.retry(&mut self.phase, Instant::now()) {
            Retry::Ignore => return,
            Retry::Exhausted => {
                self.fail(why);
                return;
            }
            Retry::Backoff(delay) => delay,
        };
        self.guard.take();
        self.timer(Timer::Connection, wait);
        self.announce(format!("{}  ·  {} s 后重试", why, wait / 1000))
    }
    fn login(&mut self) -> Result<()> {
        if !self.phase.connecting() {
            return Ok(());
        }
        self.guard.take();
        self.timer(Timer::Connection, 0);
        let id = child()?.context("Windows 未确认子会话")?;
        self.control.login(id)?;
        self.phase = Phase::Live;
        self.error = None;
        self.snapshot = Snapshot::Unread;
        self.apply_control();
        self.layout();
        if self.focus() && !self.cfg.session.watch_mode {
            self.rdp.focus();
        }
        self.mouse();
        if !self.role.agent() && !self.cfg.window.hide_live_fps {
            self.meter.start(id, self.mail.clone());
        }
        self.announce(format!("Session {id}"));
        if self.auto.consume()
            && self.cfg.launch.auto_launch_on_connect
            && self.cfg.launch.target_path.is_some()
            && self.cfg.launch.permitted()
            && (self.cfg.launch.run_as_administrator
                || numreg(
                    r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System",
                    "EnableLUA",
                ) == Some(1))
        {
            if self.cfg.launch.run_as_administrator && !elevated() {
                self.last_launch.file = self.cfg.launch.target_path.clone().unwrap_or_default();
                self.last_launch.detail = "目标设为管理员启动。可在控制中心取消管理员选项，或保存工作后以管理员身份重新运行 DesktopTwin.exe。".into();
                self.launch_status(LaunchState::Skipped);
            } else if let Err(e) = self.launch(false) {
                self.announce(e.to_string())
            }
        }
        Ok(())
    }
    fn observe_attachment(&mut self, current: Option<u32>, live: impl FnOnce(u32) -> bool) -> bool {
        let active = self.work.active();
        let connected = self.control.observe_attachment(current, |id| {
            active.is_some_and(|flag| live(id) && flag.load(Ordering::Acquire))
        });
        if !connected && self.phase == Phase::Live {
            self.invalidate();
            self.phase = self.phase.fail();
            self.error = Some("分身已断开，请重新接入。".into());
        }
        connected && self.phase == Phase::Live
    }
    fn require(&mut self, input: bool) -> Result<u32> {
        let id = self.control.session().context("No session")?;
        ensure!(self.phase == Phase::Live, "Active session required");
        let current = child()?;
        let connected = if self.control.attached() {
            self.observe_attachment(current, bridge::session_active)
        } else {
            self.rdp.state() == 1 && current == Some(id)
        };
        ensure!(connected, "Active session required");
        ensure!(!input || !self.watch_mode(), "Watch mode");
        Ok(id)
    }
    fn watch_mode(&self) -> bool {
        self.control.watch_mode(self.cfg.session.watch_mode)
    }
    fn apply_control(&mut self) {
        let watch = self.cfg.session.watch_mode;
        if self.phase == Phase::Live
            && let Some(active) = self.work.active()
        {
            self.control
                .owner(self.work.epoch(), watch, active, self.mail.clone());
        }
        unsafe {
            EnableWindow(self.rdp.h, (!watch) as _);
        }
    }
    fn launch(&mut self, control: bool) -> Result<()> {
        let l = &self.cfg.launch;
        let file = l.target_path.clone().context("请先选择目标程序")?;
        ensure!(
            !control
                || (!l.run_as_administrator
                    && numreg(
                        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System",
                        "EnableLUA"
                    ) == Some(1)),
            "管理员目标需要手动启动"
        );
        self.open_in(
            file,
            l.target_arguments.clone(),
            l.run_as_administrator,
            !control,
            false,
            None,
        )
    }
    fn show_launch_list(&mut self) -> Result<()> {
        use crate::{launch_list, settings::LaunchList};
        ensure!(!self.role.agent() && elevated(), "请在桌面分身窗口操作。");
        let session = self.require(true).ok();
        let can_run = session.is_some()
            && !self.dispatch.busy()
            && !self.batch.as_ref().is_some_and(|b| b.pending());
        let result =
            self.dialog(|app| launch_list::show(app.h, app.cfg.launch.items(), can_run))?;
        let Some(items) = result.commit(|items| {
            if !self.cfg.launch.launch_list.contains_exactly(items) {
                let mut next = self.cfg.clone();
                next.launch.launch_list = LaunchList::Saved(items.to_vec());
                next.save()?;
                self.cfg = next;
                self.persistence = Persistence::Clean;
                self.timer(Timer::Save, 0);
                self.refresh();
            }
            Ok(())
        })?
        else {
            return Ok(());
        };
        let id = self.require(true)?;
        ensure!(
            can_run && session == Some(id),
            "分身或启动状态已改变，请重新确认。"
        );
        let serial = self.last_launch.serial.wrapping_add(1);
        let key = LaunchId {
            epoch: self.work.epoch(),
            serial,
        };
        let batch = crate::batch::Batch::start(&items, id, key, self.mail.clone())?;
        self.last_launch = LastLaunch {
            serial,
            ..Default::default()
        };
        self.batch = Some(batch);
        self.dispatch = Dispatch::Batch(key);
        self.show_batch_progress();
        Ok(())
    }
    fn show_batch_progress(&mut self) {
        if let Some(batch) = &self.batch {
            ui::update_launch(self.bar, batch.label());
            self.timer(
                Timer::Launch,
                if batch.pending() {
                    Badge::Persistent
                } else {
                    Badge::Batch
                }
                .timer(),
            );
            self.frame.reveal(Instant::now());
            self.toolbar();
        }
    }
    fn select_once(&mut self, admin: bool) -> Result<()> {
        self.require(true)?;
        if let Some(path) = self.dialog(|app| choose(app.h)) {
            let file = path.to_str().context("无法读取路径")?.to_owned();
            if admin {
                self.approve(file, String::new(), None, "你已选择以管理员身份打开一次。")?
            } else {
                self.open_quick(file)?
            }
        }
        Ok(())
    }
    fn approve(
        &mut self,
        file: String,
        args: String,
        cwd: Option<String>,
        why: &str,
    ) -> Result<()> {
        let id = self.require(true)?;
        ensure!(
            !self.role.agent() && elevated(),
            "无法从当前控制通道请求管理员授权。"
        );
        crate::quick_open::check(&file)?;
        if self.last_launch.pending(&file) {
            ui::update_launch(self.bar, self.last_launch.label());
            return Ok(());
        }
        let mut details = if args.is_empty() {
            String::new()
        } else {
            format!("\n参数  {args}")
        };
        if let Some(dir) = &cwd {
            details.push_str(&format!("\n工作目录  {dir}"));
        }
        let name = Path::new(&file)
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        let prompt = format!(
            "要在当前分身中以管理员权限打开 {name} 吗？\n\n{file}{details}\n\n{why}\n仅授权这一次。"
        );
        let permission = Approval {
            session: id,
            epoch: self.work.epoch(),
        };
        let accepted = self.dialog(|app| unsafe {
            MessageBoxW(
                app.h,
                w(prompt).as_ptr(),
                w("DesktopTwin · 打开程序").as_ptr(),
                MB_OKCANCEL | MB_ICONQUESTION | MB_DEFBUTTON2,
            ) == IDOK
        });
        if permission.confirm(accepted, || Ok((self.require(true)?, self.work.epoch())))? {
            self.open_in(file, args, true, true, true, cwd)
        } else {
            self.announce("已取消本次启动".into());
            Ok(())
        }
    }
    fn open_quick(&mut self, file: String) -> Result<()> {
        self.open_in(file, String::new(), false, true, true, None)
    }
    // Capture authority and worker ownership in the same UI turn. Returning
    // to Watch can then revoke future work without invalidating this request.
    fn begin_single(&mut self, id: u32, file: &str, history: QuickHistory) -> Result<SingleLaunch> {
        ensure!(self.phase == Phase::Live && !self.dispatch.busy(), "busy");
        let active = self.work.active().context("No active connection")?;
        let attached = self.control.authorize_launch(id)?;
        self.batch = None;
        let serial = self.last_launch.serial.wrapping_add(1);
        self.last_launch = LastLaunch {
            serial,
            requested: Some(Instant::now()),
            file: file.to_owned(),
            history,
            ..Default::default()
        };
        let key = LaunchId {
            epoch: self.work.epoch(),
            serial,
        };
        let ready = self.control.ready();
        self.dispatch = Dispatch::Single(key);
        self.launch_status(LaunchState::Starting);
        Ok(SingleLaunch {
            key,
            active,
            ready,
            attached,
        })
    }
    fn open_in(
        &mut self,
        file: String,
        args: String,
        admin: bool,
        interactive: bool,
        reuse: bool,
        cwd: Option<String>,
    ) -> Result<()> {
        let id = self.require(true)?;
        ensure!(
            !admin || elevated(),
            "当前为普通权限，请取消目标的管理员选项或以管理员身份重新运行 DesktopTwin.exe。"
        );
        match self
            .last_launch
            .admit(&file, self.dispatch.busy(), interactive)
        {
            Admission::Ignored => return Ok(()),
            Admission::Busy => bail!("正在处理上一次启动请求，请稍后再试"),
            Admission::ShowPrevious => {
                ui::update_launch(self.bar, self.last_launch.label());
                return Ok(());
            }
            Admission::Duplicate => bail!("该程序正在等待窗口出现，未重复启动"),
            Admission::Start => {}
        }
        let SingleLaunch {
            key,
            active,
            ready,
            attached,
        } = self.begin_single(id, &file, QuickHistory::new(interactive, admin, &args))?;
        let m = self.mail.clone();
        let background = self.role.agent();
        thread::spawn(move || {
            let start = Instant::now();
            let options = bridge::LaunchOptions {
                watch: true,
                reuse,
                interactive,
                cwd: cwd.as_deref(),
                attached,
            };
            let r = bridge::dispatch(id, &file, &args, admin, &active, ready.as_ref(), options);
            drop(ready);
            let elapsed = start.elapsed().as_millis() as u64;
            m.post(match r {
                Ok(bridge::Started::Focused(pid)) => Event::Launched(key, pid, elapsed, true),
                Ok(bridge::Started::Rejected(reason)) => Event::LaunchFailed(key, reason),
                Ok(bridge::Started::Process(pid, watch)) => {
                    m.post(Event::Launched(key, pid, elapsed, false));
                    if let Some(watch) = watch {
                        watch.track(&active, |state, _| {
                            m.post(Event::LaunchUpdate(key, pid, state))
                        });
                    }
                    return;
                }
                Ok(bridge::Started::Elevation(code)) if (interactive || background) && !admin => {
                    Event::NeedsApproval(key, file, args, code)
                }
                Ok(bridge::Started::Elevation(code)) => Event::LaunchFailed(
                    key,
                    format!("Windows 拒绝创建进程（{code}），请检查目标程序权限和分身兼容性。"),
                ),
                Err(e) => Event::LaunchFailed(
                    key,
                    format!(
                        "{}启动失败（{elapsed} ms） · {e:#}",
                        if admin { "管理员" } else { "普通" }
                    ),
                ),
            });
        });
        Ok(())
    }
    fn shutdown(&mut self, kind: CloseKind, confirmed: Option<Option<u32>>) -> Result<()> {
        self.diagnostics.ensure_no_repair()?;
        let disable = kind == CloseKind::Disable;
        ensure!(
            !self.control.attached(),
            "Attached agents cannot log off a desktop"
        );
        ensure!(!disable || elevated(), "更改系统子会话设置需要管理员权限。");
        ensure!(!self.phase.closing());
        let id = child()?;
        if let Some(expected) = confirmed {
            ensure!(expected == id, "Session changed")
        } else if (id.is_some() || disable || self.phase.connecting())
            && !self.ask(&if disable {
                format!(
                    "关闭系统 Child Sessions？\n{}",
                    tr("Main.ConfirmClose.Message")
                )
            } else {
                tr("Main.ConfirmClose.Message")
            })
        {
            return Ok(());
        }
        ensure!(child()? == id, "会话已改变，请重新确认");
        self.position();
        if let Err(e) = self.save()
            && (self.role.agent() || !self.ask(&format!("{e:#}\n不保存设置并退出？")))
        {
            return Err(e);
        }
        self.diagnostics.prepare_close()?;
        self.invalidate();
        let close = Close { kind, session: id };
        self.phase = Phase::Closing(close);
        self.rdp.disconnect();
        self.announce(id.map_or_else(
            || tr("Main.Status.Closing"),
            |session| tr("Main.Status.Closing.LoggingOff").replace("{0}", &session.to_string()),
        ));
        let epoch = self.work.epoch();
        let m = self.mail.clone();
        let started = Instant::now();
        self.timer(Timer::Logoff, crate::lifecycle::LOGOFF_TIMEOUT);
        thread::spawn(move || {
            let result = close.execute(
                child,
                |id| unsafe { yes(WTSLogoffSession(null_mut(), id, 0)) },
                || unsafe { yes(WTSEnableChildSessions(0)) },
                || started.elapsed(),
                || pause(100),
            );
            m.post(Event::Logoff(epoch, result))
        });
        Ok(())
    }
    fn fullscreen(&mut self) {
        unsafe {
            if let Some(previous) = self.frame.leave() {
                self.timer(Timer::Toolbar, 0);
                SetWindowLongPtrW(
                    self.h,
                    GWL_STYLE,
                    (WS_OVERLAPPEDWINDOW | WS_VISIBLE | WS_CLIPCHILDREN) as _,
                );
                position(self.h, fit(previous));
            } else {
                self.position();
                self.frame.enter(rect(self.h), Instant::now());
                SetWindowLongPtrW(
                    self.h,
                    GWL_STYLE,
                    (WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN) as _,
                );
                position(self.h, monitor(self.h, true));
                self.toolbar();
            }
            SetWindowPos(
                self.h,
                null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOZORDER | SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            self.layout();
            self.refresh()
        }
    }
    fn toolbar(&mut self) {
        let foreground = self.focus();
        let Frame::Full { toolbar, .. } = &mut self.frame else {
            return;
        };
        let update = toolbar.sample(
            Instant::now(),
            foreground,
            self.cfg.window.fullscreen_bar_pinned,
            |height| {
                let p = agent::cursor();
                let r = rect(self.h);
                p.x >= r.left && p.x < r.right && p.y >= r.top && p.y - r.top <= dpi(self.h, height)
            },
        );
        self.timer(Timer::Toolbar, update.delay);
        if update.changed {
            self.layout()
        }
    }
    fn present(&mut self, request: Request) {
        match request {
            Request::Hide | Request::Minimize => {
                self.position();
                self.release();
                unsafe {
                    ShowWindow(
                        self.h,
                        if matches!(request, Request::Minimize) {
                            SW_MINIMIZE
                        } else {
                            SW_HIDE
                        },
                    );
                }
            }
            Request::Activate => unsafe {
                ShowWindow(self.h, SW_RESTORE);
                position(
                    self.h,
                    if self.frame.full() {
                        monitor(self.h, true)
                    } else {
                        fit(rect(self.h))
                    },
                );
                SetForegroundWindow(self.h);
                self.layout();
            },
        }
        self.toolbar();
    }
    fn pin_top(&self) {
        unsafe {
            SetWindowPos(
                self.h,
                if self.cfg.session.topmost {
                    HWND_TOPMOST
                } else {
                    HWND_NOTOPMOST
                },
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
    fn action(&mut self, id: u32, tray: bool) -> Result<()> {
        if self.phase.closing() {
            return Ok(());
        }
        // Hidden clients exit only through a session-bound pipe acknowledgement.
        if self.role.agent() {
            return Ok(());
        }
        let mut reconnect = false;
        match id {
            0 => return Ok(()),
            CLOSE | DISABLE => {
                return self.shutdown(
                    if id == DISABLE {
                        CloseKind::Disable
                    } else {
                        CloseKind::Exit
                    },
                    None,
                );
            }
            MENU => {
                let result = self.dialog(|app| {
                    menu(
                        app.h,
                        app.bar,
                        &app.cfg,
                        tray,
                        app.phase == Phase::Live,
                        app.frame.full(),
                    )
                });
                return self
                    .action(result, false)
                    .with_context(|| crate::issue::action(result));
            }
            SHOW => self.present(Request::Activate),
            START => {
                if let Err(e) = self.connect(false, false) {
                    self.fail(format!("{e:#}"))
                }
            }
            HIDE => self.present(Request::Hide),
            MIN => self.present(Request::Minimize),
            MAX => {
                if !self.frame.full() {
                    self.present(Request::Activate)
                }
                self.fullscreen()
            }
            PIN => {
                self.cfg.window.fullscreen_bar_pinned ^= true;
                self.toolbar();
                self.mark()
            }
            SMALL => {
                if self.frame.full() {
                    self.fullscreen()
                }
                self.position();
                self.cfg.window.small_window_mode = self.frame.toggle_size();
                reset(self.h, &self.cfg);
                self.mark()
            }
            TOP => {
                self.cfg.session.topmost ^= true;
                self.pin_top();
                self.mark()
            }
            MUTE => {
                self.cfg.session.audio_muted ^= true;
                reconnect = true
            }
            KEYS => {
                self.cfg.session.send_system_shortcuts_to_remote ^= true;
                reconnect = true
            }
            WATCH => {
                self.cfg.session.watch_mode ^= true;
                if self.cfg.session.watch_mode {
                    self.dispatch.watch();
                    if self.batch.take().is_some() {
                        self.timer(Timer::Launch, 0);
                        ui::update_launch(self.bar, String::new());
                    }
                }
                self.apply_control();
                self.poll();
                self.mark()
            }
            TASK | DESK => {
                self.require(true)?;
                self.rdp.focus();
                self.rdp.shortcut(id == TASK).context(if id == TASK {
                    "分身切换窗口 Win+Tab"
                } else {
                    "分身显示桌面 Win+D"
                })?
            }
            SMART => {
                let next = !self.cfg.session.smart_sizing;
                if self.phase == Phase::Live {
                    self.rdp
                        .scale(next)
                        .context("切换自适应缩放，原设定已保留")?
                }
                self.cfg.session.smart_sizing = next;
                self.mark()
            }
            REL => {
                self.cfg.session.relative_mouse_mode ^= true;
                self.mouse();
                self.mark()
            }
            RES | 210..=213 => {
                let (x, y) = if id == RES {
                    let (a, b) = self.cfg.session.size();
                    let mut value = format!("{a} x {b}");
                    let mut hint = Session::range_text("Resolution.Range");
                    loop {
                        let (ans, input) = self.dialog(|app| {
                            prompt(
                                app.h,
                                &tr("Resolution.Title"),
                                &hint,
                                &value,
                                false,
                                &[&tr("Common.Apply")],
                            )
                        });
                        if ans != 1 {
                            return Ok(());
                        }
                        match Session::parse_size(&input) {
                            Ok(size) => break size,
                            Err(message) => {
                                hint = message;
                                value = input;
                            }
                        }
                    }
                } else {
                    RESOLUTIONS[id as usize - 210]
                };
                if (x, y) != self.cfg.session.size() {
                    self.cfg.session.desktop_width = x;
                    self.cfg.session.desktop_height = y;
                    reconnect = true
                }
            }
            SET | 200..=207 => {
                let file = self.dialog(|app| {
                    if id == SET {
                        choose(app.h).map(|p| p.to_string_lossy().into_owned())
                    } else {
                        app.cfg
                            .launch
                            .recent_targets
                            .get(id as usize - 200)
                            .cloned()
                    }
                });
                if let Some(file) = file {
                    self.cfg.launch.select(file, String::new());
                    self.mark()
                }
            }
            ARGS => {
                let p = self.cfg.launch.target_path.clone().context("No target")?;
                let (answer, s) = self.dialog(|app| {
                    prompt(
                        app.h,
                        "启动参数",
                        &p,
                        &app.cfg.launch.target_arguments,
                        false,
                        &["保存"],
                    )
                });
                if answer == 1 {
                    self.cfg.launch.select(p, s);
                    self.mark()
                }
            }
            ADMIN => {
                self.cfg.launch.toggle_admin();
                self.mark()
            }
            AUTO => {
                use crate::settings::AutoChange;
                let change = self.cfg.launch.auto_change();
                let confirmed = match &change {
                    AutoChange::ChooseTarget => {
                        self.dialog(|app| info(app.h, &tr("Startup.NeedTarget.Message")));
                        return Ok(());
                    }
                    AutoChange::Confirm { path, args } => {
                        self.ask(&format!("允许以管理员权限自动启动？\n{path}\n{args}"))
                    }
                    AutoChange::EnableStandard | AutoChange::Disable => false,
                };
                if self.cfg.launch.apply_auto(change, confirmed)? {
                    self.mark();
                    self.save()?
                }
            }
            LAUNCH_LIST => self.show_launch_list()?,
            QUICK | QUICK_ADMIN => self.select_once(id == QUICK_ADMIN)?,
            RECENTS => {
                self.require(true)?;
                let result = self.dialog(|app| ui::recent_menu(app.h, app.bar, &app.cfg));
                return self.action(result, false);
            }
            CLEAR_RECENTS => {
                self.cfg.launch.quick_targets.clear();
                self.last_launch.history = QuickHistory::Cleared;
                self.mark();
            }
            QUICK_FIRST..=QUICK_LAST => {
                if let Some(path) = self
                    .cfg
                    .launch
                    .quick_targets
                    .get((id - QUICK_FIRST) as usize)
                    .cloned()
                {
                    self.open_quick(path)?;
                }
            }
            SHOW_LAUNCH => {
                if let Some(batch) = &self.batch {
                    let (label, details) = (batch.label(), batch.details());
                    self.dialog(|app| {
                        prompt(app.h, "启动清单 · 结果", &label, &details, true, &[])
                    });
                } else if self.last_launch.state == LaunchState::HypAdmin
                    && !self.cfg.session.watch_mode
                {
                    let id = self.require(true)?;
                    if self.ask(&format!(
                        "{}\n\n要请求 Windows 授权，在当前分身启动一次 HoYoPlay 吗？不传递额外参数。",
                        self.last_launch.details()
                    )) && let Some(file) = self.dialog(|_| crate::hoyoplay::confirm_launch(id))? {
                        ensure!(self.require(true)? == id, "分身已改变，未启动。");
                        self.open_in(file, String::new(), true, true, false, None)?;
                    }
                } else {
                    self.dialog(|app| info(app.h, &app.last_launch.details()));
                }
            }
            DROP_EXE => {
                if let Some(file) = ui::take_drop(self.h) {
                    self.require(true)?;
                    crate::quick_open::check(&file)?;
                    if self.ask(&format!("在分身中打开此程序？\n\n{file}")) {
                        self.open_quick(file)?
                    }
                }
            }
            TOGGLE_FPS => {
                self.cfg.window.hide_live_fps ^= true;
                self.meter.reset();
                if !self.cfg.window.hide_live_fps && self.phase == Phase::Live {
                    let session = self.require(false)?;
                    self.meter.start(session, self.mail.clone());
                }
                self.mark();
            }
            SHOW_FPS => self.dialog(|app| info(app.h, &app.meter.detail())),
            GAME_STATUS => {
                let id = self.require(false)?;
                self.dialog(|app| -> Result<()> {
                    let summary = crate::game_status::inspect(id)
                        .context("检查分身内游戏和辅助程序的权限")?;
                    info(app.h, &fstr(&summary, "summary"));
                    Ok(())
                })?;
            }
            LAST_ISSUE => {
                let report = self.last_issue.report();
                if self.ask(&format!("{report}\n\n要复制这份错误信息吗？")) {
                    clipboard(self.h, &report)?
                }
            }
            LAUNCH => self.launch(false)?,
            FILES | LOGS => {
                let p = if id == LOGS {
                    data().join("logs")
                } else {
                    data()
                };
                fs::create_dir_all(&p)?;
                open(self.h, &p.to_string_lossy())
            }
            DIAG | RECHECK | COPY | FEED => {
                self.release();
                self.diagnostics
                    .request(self.mail.clone(), crate::diag::Job::Check(id))?;
                self.announce(tr("Diag.Checking"));
            }
            _ => {}
        }
        if reconnect {
            self.mark();
            if matches!(
                self.phase,
                Phase::Live | Phase::Connecting(_) | Phase::Wait(_) | Phase::Drain(_)
            ) && let Err(e) = self.connect(true, false)
            {
                self.fail(format!("{e:#}"))
            }
        }
        self.refresh();
        Ok(())
    }

    fn state(&mut self) -> Result<Json> {
        let id = child()?;
        let connected = if self.control.attached() {
            self.observe_attachment(id, bridge::session_active) as i32
        } else {
            self.rdp.state()
        };
        let logged = self.phase == Phase::Live
            && id.is_some()
            && id == self.control.session()
            && connected == 1;
        let status = self.phase.public(logged);
        let ready = self.agent_peer.ready(id);
        let mut state = json!({
            "processId":pid(), "status":status, "error":self.error, "sessionId":id,
            "connected":connected, "loggedIn":logged, "watchMode":self.watch_mode(),
            "settingsProtected":self.cfg.protected(), "receiverReady":ready,
            "launch":self.last_launch.snapshot()
        });
        if self.role.agent() {
            state["attached"] = json!(self.control.attached());
            state["canLogoff"] = json!(self.control.can_logoff(id));
            state["exitToken"] = json!(self.snapshot.observe(id));
            return Ok(state);
        }
        let f = unsafe { GetFocus() };
        let v = self.rdp.h;
        let (x, y) = self.rdp.desktop.current(self.cfg.session.size());
        state["exitToken"] = json!("");
        state["foreground"] = json!(self.focus());
        state["window"] = agent::bounds(rect(self.h));
        state["surface"] = agent::bounds(rect(v));
        state["desktop"] = json!({"width":x,"height":y});
        state["relativeRequested"] = json!(self.cfg.session.relative_mouse_mode);
        state["nativeAbsoluteResetAccepted"] = json!(self.rdp.abs);
        state["ignoreServerGeneratedMouseMoves"] = json!(self.rdp.ignore_server_moves);
        state["sessionInput"] = self.input.status();
        state["inputFocused"] = json!(f == v || unsafe { IsChild(v, f) != 0 });
        state["cursor"] = agent::cursor_state();
        Ok(state)
    }
    fn request(
        &mut self,
        q: Json,
        tx: mpsc::SyncSender<std::result::Result<Json, String>>,
        until: Instant,
    ) -> Result<Option<Json>> {
        ensure!(Instant::now() < until, "expired");
        let cmd = fstr(&q, "command");
        if cmd == "state" {
            return self.state().map(Some);
        }
        ensure!(
            self.interaction
                .available(unsafe { IsWindowEnabled(self.h) != 0 })
                && !self.phase.closing(),
            "busy"
        );
        match cmd.as_str() {
            "game_status" => return crate::game_status::inspect(self.require(false)?).map(Some),
            "fps" => {
                let id = self.require(false)?;
                let active = self.work.active().context("No active connection")?;
                thread::spawn(move || {
                    let v = fps::one(id).and_then(|v| {
                        ensure!(active.load(Ordering::Acquire), "session changed");
                        Ok(v)
                    });
                    let _ = tx.send(v.map_err(|e| e.to_string()));
                });
                return Ok(None);
            }
            "attach" if self.role.agent() => {
                ensure!(
                    self.phase == Phase::Idle && !self.control.attached() && !elevated(),
                    "Open a new standard agent to attach"
                );
                let id = child()?.context("No active child desktop")?;
                ensure!(bridge::session_active(id), "Child desktop is disconnected");
                ensure!(
                    id != session(pid())? && self.snapshot.saw(id),
                    "Read state before attaching"
                );
                self.control.attach(id)?;
                self.phase = Phase::Live;
                self.work.start();
                self.snapshot = Snapshot::Unread;
                return self.state().map(Some);
            }
            "inspect_item" | "open_item" if self.role.agent() => {
                let launch = cmd == "open_item";
                let id = self.require(launch)?;
                ensure!(
                    !elevated() && session(pid())? != id,
                    "Use a standard background agent"
                );
                let item = q["item"].as_str().context("Missing item")?;
                ensure!(crate::protocol::valid_item(item));
                let path = if Path::new(item).is_absolute() {
                    item.to_owned()
                } else {
                    crate::shell_selection::desktop_path(item)
                        .context("Desktop item not found or ambiguous")?
                };
                let t = crate::shell_target::resolve(&path)
                    .context("Unsupported or invalid local application")?;
                let name = Path::new(&t.file)
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                let accepted = launch && !t.needs_admin;
                if accepted {
                    ensure!(
                        Instant::now() < until && self.require(true)? == id,
                        "Request expired or desktop changed"
                    );
                    self.open_in(t.file, t.args, false, false, true, Some(t.cwd))?;
                }
                return Ok(Some(
                    json!({"accepted":accepted,"requiresApproval":t.needs_admin,"program":name,"sessionId":id}),
                ));
            }
            "connect" => {
                if self.role.agent() {
                    ensure!(!self.control.attached(), "Already attached");
                    if let Err(e) = self.connect(false, q["enablechildsessions"] == true) {
                        self.fail(format!("{e:#}"));
                        return Err(e);
                    }
                } else {
                    unsafe {
                        PostMessageW(self.h, ACTION, START as _, 0);
                    }
                }
            }
            "exit" if self.role.agent() => {
                let id = child()?;
                ensure!(
                    self.snapshot.accepts(
                        &ExitIntent::from_request(&q, id),
                        self.control.can_logoff(id)
                    ),
                    "Read state and confirm the current session before exit."
                );
                return Ok(Some(
                    json!({"accepted":true,"processId":pid(),"sessionId":id}),
                ));
            }
            "launch_target" => {
                if !self.role.agent() {
                    self.require_focus()?
                }
                self.launch(true)?
            }
            _ if self.role.agent() => {
                ensure!(
                    matches!(
                        cmd.as_str(),
                        "windows"
                            | "activate"
                            | "tap"
                            | "move"
                            | "type"
                            | "press"
                            | "scroll"
                            | "drag"
                            | "screenshot"
                    ),
                    "unknown command"
                );
                let input = !matches!(cmd.as_str(), "screenshot" | "windows");
                let id = self.require(input)?;
                let attached = self.control.attached();
                let cell = self.agent_peer.clone();
                let active = self.work.active().context("No active connection")?;
                thread::spawn(move || {
                    let r = cell.request(id, &active, attached, input, until, &q);
                    let _ = tx.send(r.map_err(|e| format!("{e:#}")));
                });
                return Ok(None);
            }
            "focus" => {
                self.present(Request::Activate);
                return Ok(Some(json!({"focused":self.focus()&&self.rdp.focus()})));
            }
            "resize" => {
                let (wi, he) = (number(&q, "width", 0), number(&q, "height", 0));
                ensure!(
                    !self.frame.full() && (415..=7680).contains(&wi) && (120..=4320).contains(&he)
                );
                let mut r = rect(self.h);
                r.right = r.left + dpi(self.h, wi);
                r.bottom = r.top + dpi(self.h, he);
                position(self.h, fit(r));
                self.layout();
                return self.state().map(Some);
            }
            _ => {
                self.require_focus()?;
                let x = number(&q, "x", 0);
                let y = number(&q, "y", 0);
                let hold = number(&q, "milliseconds", 100);
                ensure!((0..=1000).contains(&hold));
                let send = agent::send;
                let key = agent::key;
                let alt = q["alt"] == true
                    && matches!(cmd.as_str(), "key" | "mouse" | "click")
                    && !fstr(&q, "key").eq_ignore_ascii_case("ALT");
                let _modifier = if alt {
                    send(&[key(0, 0x38, 8)])?;
                    let guard = AltRelease;
                    if self.input.as_ref().is_some_and(Input::diagnostic_ready) {
                        let end = Instant::now() + ms(1200);
                        loop {
                            self.control_wait(20)?;
                            if self
                                .input
                                .as_ref()
                                .is_some_and(|i| !i.captured() && i.visible_cursor())
                            {
                                break;
                            }
                            ensure!(
                                Instant::now() < end,
                                "The game did not release its cursor for Alt"
                            )
                        }
                    } else {
                        self.control_wait(200)?
                    }
                    self.require_focus()?;
                    Some(guard)
                } else {
                    None
                };
                let r = rect(self.rdp.h);
                match cmd.as_str() {
                    "probe_focus" => unsafe {
                        let before = self.state()?;
                        self.release();
                        let h = CreateWindowExW(
                            WS_EX_TOOLWINDOW,
                            w("STATIC").as_ptr(),
                            null(),
                            WS_POPUP | WS_VISIBLE,
                            r.left,
                            r.top,
                            10,
                            10,
                            self.h,
                            null_mut(),
                            GetModuleHandleW(null()),
                            null(),
                        );
                        ensure!(!h.is_null());
                        SetForegroundWindow(h);
                        let during = self.state();
                        DestroyWindow(h);
                        SetForegroundWindow(self.h);
                        self.rdp.focus();
                        self.poll();
                        return Ok(Some(
                            json!({"before":before,"during":during?,"after":self.state()?}),
                        ));
                    },
                    "release_mouse" => {
                        send(&[key(17, 0, 0), key(18, 0, 0)])?;
                        let result = self.control_wait(hold as _);
                        send(&[key(18, 0, 2), key(17, 0, 2)])?;
                        result?
                    }
                    "mouse" => {
                        ensure!(x.unsigned_abs() <= 500 && y.unsigned_abs() <= 500);
                        if let Some(i) = self.input.as_mut().filter(|i| i.captured()) {
                            ensure!(i.send(Packet(1, x, y)), "Input channel closed");
                        } else {
                            let at = agent::cursor();
                            ensure!(unsafe { PtInRect(&r, at) != 0 });
                            send(&[agent::mouse(
                                x.clamp(r.left - at.x, r.right - 1 - at.x),
                                y.clamp(r.top - at.y, r.bottom - 1 - at.y),
                                1,
                                0,
                            )])?
                        }
                    }
                    "key" => {
                        let scan = match fstr(&q, "key").to_ascii_uppercase().as_str() {
                            "W" => 17,
                            "A" => 30,
                            "S" => 31,
                            "D" => 32,
                            "ESCAPE" => 1,
                            "ENTER" => 28,
                            "TAB" => 15,
                            "ALT" => 56,
                            "SPACE" => 57,
                            _ => bail!("unsupported key"),
                        };
                        if let Some(i) = self.input.as_mut().filter(|i| i.diagnostic_ready()) {
                            ensure!(i.diagnostic(Packet(3, scan, 1)));
                            let start = Instant::now();
                            while start.elapsed() < ms(hold as _)
                                && unsafe { GetForegroundWindow() == self.h }
                            {
                                pause(hold.min(25) as _);
                                i.tick(self.h, self.rdp.h);
                            }
                            ensure!(i.diagnostic(Packet(3, scan, 0)))
                        } else {
                            send(&[key(0, scan as _, 8)])?;
                            let result = self.control_wait(hold as _);
                            send(&[key(0, scan as _, 10)])?;
                            result?
                        }
                    }
                    "click" => {
                        ensure!(x >= 0 && x < r.right - r.left && y >= 0 && y < r.bottom - r.top);
                        if let Some(i) = self.input.as_mut().filter(|i| i.captured()) {
                            ensure!(
                                i.send(Packet(2, 1, 1)) && i.send(Packet(2, 1, 0)),
                                "Input channel closed"
                            );
                        } else {
                            unsafe { yes(SetCursorPos(r.left + x, r.top + y))? }
                            self.control_wait(150)?;
                            self.require_focus()?;
                            let p = agent::cursor();
                            ensure!(
                                unsafe { PtInRect(&r, p) != 0 },
                                "Cursor left the RDP surface"
                            );
                            send(&[agent::button(1, true)])?;
                            let result = self.control_wait(hold as _);
                            send(&[agent::button(1, false)])?;
                            result?;
                            self.control_wait(250)?;
                        }
                    }
                    _ => bail!("unknown command"),
                };
                return self.state().map(Some);
            }
        }
        Ok(Some(json!({"accepted":true})))
    }
    // Deliver synthetic input to ActiveX while the command is in progress.
    // Avoid dispatching reentrant control requests or queued window actions.
    fn control_wait(&mut self, duration: u64) -> Result<()> {
        let end = Instant::now() + ms(duration);
        loop {
            ensure!(self.focus(), "Focus changed");
            unsafe {
                let mut message: MSG = zeroed();
                for (min, max) in [
                    (WM_KEYDOWN, WM_SYSKEYUP),
                    (WM_MOUSEMOVE, WM_MOUSEHWHEEL),
                    (WM_INPUT, WM_INPUT),
                ] {
                    for _ in 0..32 {
                        if PeekMessageW(&mut message, self.h, min, max, PM_REMOVE) == 0 {
                            break;
                        }
                        if message.message == WM_QUIT {
                            PostQuitMessage(message.wParam as _);
                            bail!("Closing")
                        }
                        self.msg(&message)?
                    }
                }
            }
            self.poll();
            let remember = end.saturating_duration_since(Instant::now());
            if remember.is_zero() {
                return Ok(());
            }
            thread::sleep(remember.min(ms(12)))
        }
    }
    fn require_focus(&mut self) -> Result<()> {
        self.require(true)?;
        let f = unsafe { GetFocus() };
        ensure!(
            self.focus()
                && (f == self.rdp.h || unsafe { IsChild(self.rdp.h, f) != 0 } || self.rdp.focus()),
            "RDP input needs foreground focus"
        );
        Ok(())
    }
    fn accepts_desktop_event(&self, source: DesktopSource) -> bool {
        self.phase == Phase::Live
            && self.control.session() == Some(source.session)
            && source.epoch == self.work.epoch()
            && self.control.accepts(source)
    }
    fn finish_single(&mut self, id: LaunchId) -> bool {
        id.epoch == self.work.epoch()
            && id.serial == self.last_launch.serial
            && self.dispatch.finish(Dispatch::Single(id))
    }
    fn event(&mut self, e: Event) -> Result<()> {
        if self.process == Process::ExitRequested {
            return Ok(());
        }
        match e {
            Event::Timer(key) => {
                if let Some(timer) = timers::consume(self.h, key) {
                    self.tick(timer)?;
                }
            }
            Event::Reply(q, tx, t) => {
                let r = self.request(q, tx.clone(), t);
                if !matches!(r, Ok(None)) {
                    let _ = tx.send(r.map(|x| x.unwrap()).map_err(|e| format!("{e:#}")));
                }
            }
            Event::Exit(intent) => {
                if self.snapshot.confirm(&intent, &self.control, child) {
                    if intent.logoff {
                        self.shutdown(CloseKind::Exit, Some(intent.session))?
                    } else {
                        self.process = Process::ExitRequested
                    }
                }
            }
            Event::ListProgress(key, i, progress) if key.epoch == self.work.epoch() => {
                if let Some(batch) = self.batch.as_mut().filter(|b| b.key == key)
                    && batch.update(i, progress)
                {
                    self.show_batch_progress();
                }
            }
            Event::ListDispatched(key)
                if key.epoch == self.work.epoch()
                    && self.batch.as_ref().is_some_and(|b| b.key == key)
                    && self.dispatch.finish(Dispatch::Batch(key)) =>
            {
                self.show_batch_progress();
            }
            Event::Rate(serial, sample)
                if self.phase == Phase::Live
                    && !self.role.agent()
                    && !self.cfg.window.hide_live_fps =>
            {
                if let Some(rate) = self.meter.accept(serial, sample) {
                    ui::update_rate(self.bar, rate);
                }
            }
            Event::DesktopOpen(source, file, args, cwd) if self.accepts_desktop_event(source) => {
                if self.role.agent() {
                    // Background clients may report a pending approval, never grant it.
                    if !self.dispatch.busy() {
                        self.last_launch = LastLaunch {
                            file,
                            serial: self.last_launch.serial.wrapping_add(1),
                            ..Default::default()
                        };
                        self.launch_status(LaunchState::ApprovalRequired);
                    }
                } else if self.dispatch.busy() {
                    self.announce("正在处理上一次启动请求，本次双击未启动。".into());
                } else {
                    log("桌面双击 · 等待用户确认");
                    self.approve(file, args, Some(cwd), "此程序或快捷方式要求管理员权限。")?;
                }
            }
            Event::LaunchHint(source, file, elevation)
                if self.accepts_desktop_event(source)
                    && !self.role.agent()
                    && !self.dispatch.busy()
                    && self.focus() =>
            {
                self.require(true)?;
                self.remember("分身资源管理器拒绝了打开程序的请求。未自动重试。");
                let Some(file) = file.filter(|p| crate::quick_open::check(p).is_ok()) else {
                    if self.ask("分身中的 Windows 不支持此次启动请求，无法确定目标程序。是否选择一个 .exe 在分身中打开？") {
                        self.select_once(false)?;
                    }
                    return Ok(());
                };
                if elevation || crate::shell_target::resolve(&file).is_some_and(|t| t.needs_admin) {
                    self.approve(file, String::new(), None,
                        "程序要求提升权限。请核对完整路径。此次不带快捷方式参数。")?;
                } else if self.ask(&format!(
                    "资源管理器不支持此次请求。改用普通权限在分身中打开？\n\n{file}\n\n此次不带快捷方式参数。"
                )) {
                    self.open_quick(file)?;
                }
            }
            Event::NeedsApproval(key, file, args, code) if self.finish_single(key) => {
                self.last_launch.detail = format!("Windows 要求提升权限（{code}）。");
                self.launch_status(LaunchState::ApprovalRequired);
                if self.phase == Phase::Live && !self.watch_mode() && !self.role.agent() {
                    self.approve(file, args, None, "Windows 要求提升权限（740）。")?;
                }
            }
            Event::LaunchFailed(key, s) if self.finish_single(key) => {
                self.remember(&s);
                if s.contains("BetterGI 已以普通权限运行") {
                    self.dialog(|app| info(app.h, &s))
                }
                self.last_launch.detail = s;
                self.launch_status(LaunchState::Failed);
            }
            Event::Launched(key, pid, elapsed, focused) if self.finish_single(key) => {
                self.last_launch.pid = pid;
                self.last_launch.detail = format!(
                    "{}耗时 {elapsed} ms",
                    if focused {
                        "切换窗口"
                    } else {
                        "助手响应"
                    }
                );
                self.launch_status(if focused {
                    LaunchState::Focused
                } else {
                    LaunchState::Waiting
                })
            }
            Event::LaunchUpdate(key, pid, state)
                if self.last_launch.follows(self.work.epoch(), key, pid) =>
            {
                self.launch_status(state);
            }
            Event::InputFailed(id, s)
                if id.epoch == self.work.epoch() && self.input.fail(id, &s) =>
            {
                self.timer(Timer::Input, 0);
                self.remember(&s);
                self.announce(s)
            }
            Event::Report(report) => {
                use crate::diag::Delivery;
                match self.diagnostics.receive(report) {
                    Delivery::Ignore => {}
                    Delivery::RepairNotice(message) => self.dialog(|app| info(app.h, &message)),
                    Delivery::Present { cmd, text } => {
                        self.announce(if self.phase.failed() {
                            self.error.clone().unwrap_or_default()
                        } else {
                            String::new()
                        });
                        if let Some(job) = self
                            .dialog(|app| crate::diag::show(app.h, cmd, &text, &app.diagnostics))?
                        {
                            self.diagnostics.request(self.mail.clone(), job)?;
                        }
                    }
                }
            }

            Event::Logoff(n, result) if n == self.work.epoch() => {
                let action = self.phase.logoff(result);
                if action != Logoff::Stale {
                    self.timer(Timer::Logoff, 0);
                }
                match action {
                    Logoff::Disabled => {
                        self.control.clear();
                        self.announce(tr("Svc.Status.ChildSessionsDisabled"))
                    }
                    Logoff::Exit => self.process = Process::ExitRequested,
                    Logoff::Failed(s) => self.fail(s),
                    Logoff::Stale => {}
                }
            }
            Event::Rdp(n, kind, a, b) if n == self.rdp.epoch && !self.phase.closing() => match kind
            {
                3 | 33 => {
                    if let Err(e) = self.login() {
                        self.fail(format!("{e:#}"))
                    }
                }
                4 | 10 => {
                    let detail = self
                        .rdp
                        .c
                        .get("ExtendedDisconnectReason")
                        .map(|v| v.int())
                        .unwrap_or(0);
                    let text = if a == 2055 {
                        format!(
                            "RDP 登录失败（2055，扩展原因 {detail}），请检查 Windows 登录环境。"
                        )
                    } else {
                        let reason = self
                            .rdp
                            .c
                            .call("GetErrorDescription", &mut [a.into(), detail.into()])
                            .map(|v| v.text())
                            .unwrap_or_default();
                        format!("RDP 连接失败（{a}，扩展原因 {detail}）{reason}")
                    };
                    if self.phase == Phase::Live {
                        self.fail(text)
                    } else if matches!(self.phase, Phase::Drain(_)) {
                        self.timer(Timer::Connection, 20)
                    } else {
                        self.retry(text)
                    }
                }
                12 if self.rdp.desktop.observe(a, b) => self.layout(),
                22 if ![-5, -4, -3, -2, 3].contains(&a) => self.retry(format!("登录错误 {a}")),
                _ => {}
            },
            _ => {}
        }
        Ok(())
    }
    fn tick(&mut self, id: Timer) -> Result<()> {
        match id {
            Timer::Connection => {
                let r = match self.phase.due(Instant::now()) {
                    Due::Advance => self.advance(),
                    Due::Retry => self.begin(),
                    Due::Timeout => {
                        self.fail("RDP 连接超时".into());
                        Ok(())
                    }
                    Due::Rearm(delay) => {
                        self.timer(Timer::Connection, delay);
                        Ok(())
                    }
                    Due::Ignore => Ok(()),
                };
                if let Err(e) = r {
                    self.fail(format!("{e:#}"))
                }
            }
            Timer::Save => self.save()?,
            Timer::Input => self.poll(),
            Timer::Toolbar => self.toolbar(),
            Timer::Logoff if self.phase.closing() => {
                self.fail("注销超时，请检查分身会话状态。".into())
            }
            Timer::Position => self.position(),
            Timer::Launch
                if self.dispatch.busy() && self.last_launch.state == LaunchState::Starting =>
            {
                self.launch_status(LaunchState::Preparing)
            }
            Timer::Launch => ui::update_launch(self.bar, String::new()),
            Timer::Logoff => {}
        }
        Ok(())
    }
    fn msg(&mut self, m: &MSG) -> Result<()> {
        unsafe {
            if m.hwnd == self.h {
                match m.message {
                    ACTION => {
                        if !ui::action_current(m.wParam as u32, m.lParam) {
                            return Ok(());
                        }
                        self.action(m.wParam as _, m.lParam != 0)
                            .with_context(|| crate::issue::action(m.wParam as u32))?;
                        return Ok(());
                    }
                    LAYOUT => {
                        if m.wParam != 0 {
                            position(
                                self.h,
                                if self.frame.full() {
                                    monitor(self.h, true)
                                } else {
                                    fit(rect(self.h))
                                },
                            )
                        }
                        self.layout();
                        return Ok(());
                    }
                    NOTICE => {
                        if m.wParam == 0 {
                            self.release()
                        } else {
                            self.poll()
                        }
                        self.toolbar();
                        return Ok(());
                    }
                    APP_EVENT => return Ok(()),
                    _ => {}
                }
            }
            if self.phase == Phase::Live
                && !self.watch_mode()
                && (m.message == WM_INPUT
                    || (0x100..=0x109).contains(&m.message)
                    || (0x200..=0x20e).contains(&m.message))
                && self.focus()
                && self
                    .input
                    .as_mut()
                    .is_some_and(|input| input.filter(m, self.rdp.h))
            {
                return Ok(());
            }
            TranslateMessage(m);
            DispatchMessageW(m);
            Ok(())
        }
    }
    fn remember(&mut self, cause: &str) {
        let connected = self.rdp.state();
        let size = client(self.h);
        let bar = client(self.bar);
        let view = client(self.rdp.h);
        let detail = crate::issue::describe(
            cause,
            connected,
            self.frame.full(),
            size,
            bar,
            view,
            self.rdp.desktop.current(self.cfg.session.size()),
        );
        self.last_issue.remember(detail);
    }
    fn report(&mut self, e: anyhow::Error) {
        let msg = format!("{e:#}");
        if self.role.agent() {
            // An event failure must retire the same permits, worker and
            // generation as a connection failure. Request errors go to the client.
            self.fail(msg)
        } else {
            self.remember(&msg);
            self.announce(msg.clone());
            self.dialog(|app| info(app.h, app.last_issue.latest().unwrap_or(&msg)))
        }
    }
}
pub fn run(pipe: Option<&str>, role: Role) -> Result<i32> {
    let agent = role.agent();
    unsafe {
        let _apt = crate::com::Apartment::new()?;
        let ev = Handle::wrap(CreateEventW(
            null(),
            0,
            0,
            w(if agent {
                r"Global\DesktopTwin.Agent.Activate"
            } else {
                r"Global\DesktopTwin.Activate"
            })
            .as_ptr(),
        ))?;
        let _lock = Handle::wrap(CreateMutexW(
            null(),
            0,
            w(if agent {
                r"Global\DesktopTwin.Agent.SingleInstance"
            } else {
                r"Global\DesktopTwin.SingleInstance"
            })
            .as_ptr(),
        ))?;
        // A GUI is unique. Independent local clients may inspect a running
        // session, but the RDP connection mutex still has a single owner.
        if role.entry(true, GetLastError() == ERROR_ALREADY_EXISTS) == Entry::ActivateExisting {
            SetEvent(ev.0);
            return Ok(3);
        }
        if !agent && let Err(e) = guard::recover() {
            log(e.to_string())
        }
        let cfg = Settings::load();
        let (h, bar) = create()?;
        let (send, rx) = mpsc::channel();
        let mail = Mail {
            hwnd: h as usize,
            send,
        };
        let timers = timers::bind(h, mail.clone());
        let mut a = App::new(h, bar, mail.clone(), cfg, role)?;
        reset(h, &a.cfg);
        a.pin_top();
        a.layout();
        a.refresh();
        if let Some(name) = pipe {
            bridge::listen(name.to_owned(), agent, mail)?
        }
        if !agent {
            thread::spawn(crate::maintenance::cleanup);
            tray(h, NIM_ADD);
            ShowWindow(h, SW_SHOW);
            UpdateWindow(h);
            if a.cfg.protected() {
                let path = data().join("settings.json");
                info(
                    h,
                    &tr("App.SettingsProtected").replace("{0}", &path.to_string_lossy()),
                )
            }
        }
        let mut m: MSG = zeroed();
        while a.process == Process::Running {
            let res = MsgWaitForMultipleObjectsEx(
                1,
                &ev.0,
                timers::wait(h),
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            );
            if res == WAIT_FAILED {
                return Err(err());
            }
            if res == WAIT_OBJECT_0 && !agent {
                a.present(Request::Activate)
            }
            while PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if m.message == WM_QUIT {
                    a.process = Process::ExitRequested;
                    break;
                }
                if let Err(e) = a.msg(&m) {
                    a.report(e)
                }
                while let Ok(e) = rx.try_recv() {
                    if let Err(e) = a.event(e) {
                        a.report(e)
                    }
                }
                if a.process == Process::ExitRequested {
                    break;
                }
            }
        }
        a.invalidate();
        let _ = a.save();
        if !agent {
            tray(h, NIM_DELETE)
        }
        bridge::await_task_cleanup();
        drop(a);
        drop(timers);
        DestroyWindow(h);
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn queued_launch_timer(a: &mut App, events: &mpsc::Receiver<Event>) -> Result<Event> {
        a.timer(Timer::Launch, 10);
        let deadline = Instant::now() + ms(3000);
        let mut msg: MSG = unsafe { zeroed() };
        while Instant::now() < deadline {
            if unsafe { PeekMessageW(&mut msg, a.h, WM_TIMER, WM_TIMER, PM_REMOVE) } != 0 {
                a.msg(&msg)?;
                for event in events.try_iter() {
                    if matches!(event, Event::Timer(key) if key == msg.wParam) {
                        return Ok(event);
                    }
                }
            }
            thread::sleep(ms(1));
        }
        bail!("host did not deliver WM_TIMER")
    }

    #[test]
    #[ignore = "Creates the hidden Windows host and ActiveX control without connecting"]
    fn host_dispatch_survives_rearm_watch_and_late_worker_events() -> Result<()> {
        let _apt = crate::com::Apartment::new()?;
        let (h, bar) = create()?;
        let (send, events) = mpsc::channel();
        let mail = Mail {
            hwnd: h as usize,
            send,
        };
        let binding = timers::bind(h, mail.clone());
        let mut a = App::new(h, bar, mail, Settings::default(), Role::Gui)?;
        a.work.invalidate();
        a.work.start();
        a.phase = Phase::Live;
        a.cfg.session.watch_mode = false;
        let epoch = a.work.epoch();
        let source = a.control.simulated_owner(epoch, 17)?;
        let input = InputId { epoch, serial: 4 };
        a.input = RelativeInput::simulated_ready(input);
        let single = a.begin_single(17, "first.exe", QuickHistory::Ineligible)?;
        let key = single.key;
        assert!(single.ready.is_some());
        assert_eq!(a.last_launch.state, LaunchState::Starting);

        // Simulate a nested loop delivering the timer before a rearm.
        let stale = queued_launch_timer(&mut a, &events)?;
        a.timer(Timer::Launch, 5000);
        a.event(stale)?;
        assert_eq!(a.last_launch.state, LaunchState::Starting);
        let current = queued_launch_timer(&mut a, &events)?;
        a.event(current)?;
        assert_eq!(a.last_launch.state, LaunchState::Preparing);

        a.action(WATCH, false)?;
        assert!(a.watch_mode() && a.control.ready().is_none());
        assert!(!a.control.accepts(source));
        assert!(single.active.load(Ordering::Acquire));
        assert_eq!(a.dispatch, Dispatch::Single(key));
        a.event(Event::InputFailed(
            InputId { serial: 3, ..input },
            "late".into(),
        ))?;
        assert_eq!(a.input.status()["ready"], true);
        a.event(Event::InputFailed(input, "broken".into()))?;
        assert_eq!(a.input.status()["failure"], "broken");
        a.event(Event::LaunchFailed(
            LaunchId { serial: 0, ..key },
            "stale".into(),
        ))?;
        assert_eq!(a.dispatch, Dispatch::Single(key));
        a.event(Event::Launched(key, 42, 10, false))?;
        a.event(Event::LaunchFailed(key, "duplicate".into()))?;
        a.event(Event::LaunchUpdate(key, 43, LaunchState::Visible))?;
        assert_eq!(a.last_launch.state, LaunchState::Waiting);
        a.event(Event::LaunchUpdate(key, 42, LaunchState::Visible))?;
        assert_eq!(a.last_launch.state, LaunchState::Visible);
        assert_eq!(a.dispatch, Dispatch::Idle);
        assert!(
            a.begin_single(17, "blocked.exe", QuickHistory::Ineligible)
                .is_err()
        );
        assert_eq!(a.last_launch.file, "first.exe");

        // A 740 reply can report a need for approval, never grant it in Watch.
        a.cfg.session.watch_mode = false;
        a.control.simulated_owner(epoch, 17)?;
        let second = a.begin_single(17, "second.exe", QuickHistory::Ineligible)?;
        a.action(WATCH, false)?;
        a.event(Event::NeedsApproval(
            second.key,
            "second.exe".into(),
            String::new(),
            740,
        ))?;
        assert_eq!(a.last_launch.state, LaunchState::ApprovalRequired);
        assert_eq!(a.dispatch, Dispatch::Idle);
        a.invalidate();
        assert!(!single.active.load(Ordering::Acquire));
        a.event(Event::Launched(second.key, 45, 12, false))?;
        assert_eq!(a.last_launch.state, LaunchState::Idle);
        a.role = Role::Agent;
        a.work.start();
        a.phase = Phase::Live;
        let owner = a.control.simulated_owner(a.work.epoch(), 17)?;
        let active = a.work.active().unwrap();
        a.report(anyhow!("failed event"));
        assert!(a.phase.failed() && !a.control.accepts(owner));
        assert!(!active.load(Ordering::Acquire));
        assert!(!a.control.can_logoff(Some(17)));

        // A request can detect disconnection before the next status poll.
        a.control.clear();
        a.control.attach(17)?;
        a.work.start();
        let attached = a.work.active().unwrap();
        a.phase = Phase::Live;
        assert!(a.observe_attachment(Some(17), |_| true));
        assert!(!a.observe_attachment(Some(17), |_| false));
        assert!(a.phase.failed() && !attached.load(Ordering::Acquire));
        assert!(!a.observe_attachment(Some(17), |_| panic!("cannot rebind")));

        a.process = Process::ExitRequested;
        a.input = RelativeInput::simulated_ready(InputId {
            epoch: a.work.epoch(),
            ..input
        });
        a.event(Event::InputFailed(
            InputId {
                epoch: a.work.epoch(),
                ..input
            },
            "too late".into(),
        ))?;
        assert_eq!(a.input.status()["ready"], true);
        drop(a);
        drop(binding);
        unsafe {
            yes(DestroyWindow(h))?;
        }
        Ok(())
    }

    #[test]
    fn delay() {
        for (reconfigure, delays) in [(true, vec![2000, 4000, 8000]), (false, vec![4000])] {
            let mut attempts = Attempts::new(reconfigure);
            let now = Instant::now();
            for delay in delays {
                let mut phase = Phase::Connecting(now + ms(60000));
                assert_eq!(attempts.retry(&mut phase, now), Retry::Backoff(delay));
                assert_eq!(phase, Phase::Wait(now + ms(delay as u64)));
            }
        }
    }
}
