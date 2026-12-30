use crate::{
    agent, bridge,
    common::*,
    fps, guard,
    input::{Input, Packet},
    launch_watch::LastLaunch,
    rdp::Rdp,
    settings::{Position, Session, Settings, tr},
    ui::{self, *},
};
use std::sync::mpsc;
use windows_sys::Win32::UI::Shell::{NIM_ADD, NIM_DELETE};
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Idle,
    Drain,
    Wait,
    Connecting,
    Live,
    Closing,
    Failure,
}
struct App {
    h: HWND,
    bar: HWND,
    mail: Mail,
    rdp: Rdp,
    used: bool,
    cfg: Settings,
    agent: bool,
    attached: bool,
    connection_lock: Option<Handle>,
    input_permit: Option<bridge::InputPermit>,
    phase: Phase,
    deadline: Instant,
    attempt: u32,
    reconfigure: bool,
    auto: bool,
    epoch: u64,
    guard: Option<guard::Guard>,
    session: Option<u32>,
    active: Arc<AtomicBool>,
    agent_peer: Arc<Mutex<Option<bridge::Peer>>>,
    input: Option<Input>,
    token: String,
    reported: Option<u32>,
    error: Option<String>,
    status: String,
    full: bool,
    prev: RECT,
    shown: bool,
    last_over: Instant,
    dirty: bool,
    quit: bool,
    disable: bool,
    launching: bool,
    last_launch: LastLaunch,
    batch: Option<crate::batch::Batch>,
    ready: Option<bridge::Ready>,
    meter: fps::History,
    last_issue: Option<String>,
    closing_id: Option<u32>,
}
struct AltRelease;
impl Drop for AltRelease {
    fn drop(&mut self) {
        let _ = agent::send(&[agent::key(0, 0x38, 10)]);
    }
}
impl App {
    fn timer(&self, id: usize, delay: u32) {
        unsafe {
            KillTimer(self.h, id);
            if delay > 0 {
                SetTimer(self.h, id, delay, None);
            }
        }
    }
    fn mark(&mut self) {
        // Protected settings are read-only for this entire run. Retrying on
        // every window move or again on exit would only repeat the warning.
        if !self.agent && !self.cfg.protected {
            self.dirty = true;
            self.timer(2, 800)
        }
    }
    fn save(&mut self) -> Result<()> {
        if self.dirty {
            self.cfg.save()?;
            self.dirty = false
        }
        Ok(())
    }
    fn position(&mut self) {
        if self.full
            || self.agent
            || unsafe {
                IsIconic(self.h) != 0 || IsZoomed(self.h) != 0 || IsWindowVisible(self.h) == 0
            }
        {
            return;
        }
        let r = rect(self.h);
        let p = Position {
            left: r.left,
            top: r.top,
        };
        let w = &mut self.cfg.window;
        let slot = if w.small_window_mode {
            &mut w.small_position
        } else {
            &mut w.normal_position
        };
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
            self.full,
            self.shown,
            self.rdp.reported.unwrap_or(self.cfg.session.size()),
        )
    }
    fn refresh(&self) {
        if self.agent {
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
            matches!(self.phase, Phase::Idle | Phase::Failure),
            self.full,
            label,
        )
    }
    fn announce(&mut self, s: String) {
        log(&s);
        self.status = s;
        self.refresh()
    }
    fn launch_status(&mut self, status: &str) {
        if self.last_launch.state == status {
            return;
        }
        self.last_launch.state = status.to_owned();
        self.last_launch.elapsed_ms = self
            .last_launch
            .requested
            .map(|t| t.elapsed().as_millis() as u64);
        log(format!(
            "启动状态 {status} · PID {} · 请求后 {} ms",
            self.last_launch.pid,
            self.last_launch.elapsed_ms.unwrap_or_default()
        ));
        if self.agent {
            return;
        }
        if matches!(
            status,
            "visible" | "focused" | "minimized" | "handoff" | "background" | "hypWindow"
        ) && self.last_launch.remember
        {
            self.last_launch.remember = false;
            if self.cfg.launch.remember_quick(&self.last_launch.file) {
                self.mark();
                self.refresh();
            }
        }
        ui::update_launch(self.bar, self.last_launch.label());
        self.last_over = Instant::now();
        self.toolbar();
        self.timer(
            9,
            match status {
                "starting" => 1500,
                "preparing" | "waiting" | "slow" | "hung" | "hypWaiting" => 0,
                "visible" | "focused" | "hypWindow" => 4000,
                _ => 14000,
            },
        );
    }
    fn focus(&self) -> bool {
        unsafe {
            GetForegroundWindow() == self.h && IsIconic(self.h) == 0 && IsWindowVisible(self.h) != 0
        }
    }
    fn release(&mut self) {
        if let Some(i) = &mut self.input {
            i.off()
        }
        self.timer(4, 0)
    }
    fn poll(&mut self) {
        if !self.focus() || self.cfg.session.watch_mode {
            self.release();
            return;
        }
        if let Some(i) = &mut self.input {
            let delay = i.tick(self.h, self.rdp.h);
            self.timer(4, delay)
        }
    }
    fn mouse(&mut self) {
        self.release();
        self.input = None;
        if self.phase == Phase::Live && self.cfg.session.relative_mouse_mode && !self.agent {
            if let Some(s) = self.session {
                self.input = Some(Input::start(s, self.epoch, self.mail.clone()));
                self.poll()
            }
        }
    }
    fn invalidate(&mut self) {
        self.batch = None;
        self.input_permit = None;
        self.active.store(false, Ordering::Release);
        self.meter.reset();
        self.release();
        self.input = None;
        self.ready = None;
        self.agent_peer = Arc::new(Mutex::new(None));
        self.epoch += 1;
        self.launching = false;
        self.last_launch = LastLaunch::default();
        self.timer(9, 0);
        if !self.agent {
            ui::update_launch(self.bar, String::new());
        }
        self.guard.take();
        self.token.clear();
        self.timer(1, 0)
    }
    fn fail(&mut self, s: String) {
        self.invalidate();
        self.phase = Phase::Failure;
        self.error = Some(s.clone());
        self.remember(&s);
        self.rdp.disconnect();
        self.connection_lock = None;
        unsafe {
            ShowWindow(self.rdp.h, SW_HIDE);
        }
        self.announce(s)
    }
    fn connect(&mut self, settings: bool, allow: bool) -> Result<()> {
        ensure!(
            !self.attached,
            "Attached agents do not own the RDP connection"
        );
        ensure!(self.phase != Phase::Closing, "正在注销");
        if !settings && !matches!(self.phase, Phase::Idle | Phase::Failure) {
            return Ok(());
        }
        let existing = child()?;
        if let Some(old) = self.closing_id {
            ensure!(existing != Some(old), "正在等待旧分身完成注销");
            self.closing_id = None;
        }
        if !self.cfg.child_session_notice_accepted && !allow {
            if self.agent {
                bail!("请明确提供 -EnableChildSessions")
            }
            let message = if elevated() {
                tr("Startup.FirstRun.Message")
            } else {
                "将以普通权限连接 Windows 子会话，分身和主桌面使用同一账户及文件。关闭并注销分身会结束其中的程序，请先保存工作。是否继续？".into()
            };
            if !confirm(self.h, &message) {
                return Ok(());
            }
            self.cfg.child_session_notice_accepted = true;
            self.mark();
        }
        if !enabled()? {
            ensure!(
                elevated(),
                "请以管理员身份运行 DesktopTwin.exe，先启用 Windows 子会话。"
            );
            unsafe { yes(WTSEnableChildSessions(1))? }
        }
        if self.connection_lock.is_none() {
            let lock = Handle::wrap(unsafe {
                CreateMutexW(null(), 0, w(r"Global\DesktopTwin.Connection").as_ptr())
            })?;
            ensure!(
                unsafe { GetLastError() } != ERROR_ALREADY_EXISTS,
                "已有连接，请用 attach 接入当前分身。"
            );
            ensure!(child()? == existing, "分身已改变，请重新确认");
            self.connection_lock = Some(lock);
        }
        self.auto = existing.is_none() && !settings && !self.agent;
        self.session = existing;
        self.reconfigure = settings;
        self.attempt = 0;
        self.error = None;
        self.begin()
    }
    fn begin(&mut self) -> Result<()> {
        self.invalidate();
        self.phase = Phase::Drain;
        self.deadline = Instant::now() + ms(10000);
        self.rdp.disconnect();
        self.announce(tr("Main.Status.Connecting"));
        self.advance()
    }
    fn advance(&mut self) -> Result<()> {
        if self.rdp.state() != 0 {
            ensure!(Instant::now() < self.deadline, "RDP 释放超时");
            self.timer(1, 200);
            return Ok(());
        }
        if self.used {
            let next =
                Rdp::new(self.h, self.mail.clone(), self.epoch).context("重新创建 RDP 控件")?;
            self.rdp = next;
        }
        self.used = true;
        self.layout();
        let before = child()?;
        if let Some(id) = self.session {
            ensure!(before == Some(id), "会话已改变，已取消重连")
        }
        if before.is_some() {
            self.auto = false
        }
        self.active = Arc::new(AtomicBool::new(true));
        let (fb, hw) = self
            .rdp
            .setup(&self.cfg.session, self.agent)
            .context("设置 RDP 会话")?;
        self.guard = if !self.agent && before.is_none() {
            guard::start()
        } else {
            None
        };
        log(format!(
            "连接尝试 {} · 共享缓冲区请求={fb} 硬件解码请求={hw} 临时间隔={} ",
            self.attempt + 1,
            self.guard.is_some()
        ));
        self.phase = Phase::Connecting;
        self.deadline = Instant::now() + ms(60000);
        self.timer(1, 60000);
        unsafe {
            ShowWindow(self.rdp.h, SW_SHOWNA);
        }
        self.rdp.connect().context("连接 RDP 分身")
    }
    fn retry(&mut self, why: String) {
        if self.phase != Phase::Connecting {
            return;
        }
        self.guard.take();
        if self.attempt >= if self.reconfigure { 3 } else { 1 } {
            self.fail(why);
            return;
        }
        self.attempt += 1;
        let wait = retry_wait(self.reconfigure, self.attempt);
        self.phase = Phase::Wait;
        self.timer(1, wait);
        self.announce(format!("{}  ·  {} s 后重试", why, wait / 1000))
    }
    fn login(&mut self) -> Result<()> {
        if self.phase != Phase::Connecting {
            return Ok(());
        }
        self.guard.take();
        self.timer(1, 0);
        let id = child()?.context("Windows 未确认子会话")?;
        ensure!(self.session.is_none_or(|was| was == id), "分身已被替换");
        self.session = Some(id);
        self.phase = Phase::Live;
        self.error = None;
        self.token.clear();
        self.active.store(true, Ordering::Release);
        unsafe {
            EnableWindow(self.rdp.h, (!self.cfg.session.watch_mode) as _);
        }
        self.layout();
        if self.focus() && !self.cfg.session.watch_mode {
            self.rdp.focus();
        }
        self.mouse();
        self.warm();
        if !self.agent && !self.cfg.window.hide_live_fps {
            self.meter.start(id, self.mail.clone());
        }
        self.announce(format!("Session {id}"));
        if self.auto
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
                self.launch_status("skipped");
            } else if let Err(e) = self.launch(false) {
                self.announce(e.to_string())
            }
        }
        self.auto = false;
        Ok(())
    }
    fn require(&self, input: bool) -> Result<u32> {
        let id = self.session.context("No session")?;
        ensure!(
            self.phase == Phase::Live
                && (if self.attached {
                    bridge::session_active(id)
                } else {
                    self.rdp.state() == 1
                })
                && child()? == Some(id),
            "Active session required"
        );
        ensure!(!input || !self.watch_mode(), "Watch mode");
        Ok(id)
    }
    fn watch_mode(&self) -> bool {
        if self.attached {
            !self.session.is_some_and(bridge::InputPermit::allowed)
        } else {
            self.cfg.session.watch_mode
        }
    }
    fn warm(&mut self) {
        self.ready = None;
        self.input_permit = None;
        if !self.attached
            && self.phase == Phase::Live
            && !self.cfg.session.watch_mode
            && let Some(id) = self.session
        {
            self.input_permit = bridge::InputPermit::publish(id)
                .map_err(|e| log(format!("附加控制端仅可查看 {e:#}")))
                .ok();
            self.ready = Some(bridge::prepare(
                id,
                self.epoch,
                self.active.clone(),
                self.mail.clone(),
            ));
        }
    }
    fn launch(&mut self, control: bool) -> Result<()> {
        let l = self.cfg.launch.clone();
        let file = l.target_path.context("请先选择目标程序")?;
        ensure!(
            !control
                || (!l.run_as_administrator
                    && numreg(
                        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System",
                        "EnableLUA"
                    ) == Some(1)),
            "管理员目标需要手动启动"
        );
        self.open_once(
            file,
            l.target_arguments,
            l.run_as_administrator,
            !control,
            false,
        )
    }
    fn show_launch_list(&mut self) -> Result<()> {
        use crate::launch_list::{self, Choice};
        ensure!(!self.agent && elevated(), "请在桌面分身窗口操作。");
        let session = self.require(true).ok();
        let can_run = session.is_some()
            && !self.launching
            && !self.batch.as_ref().is_some_and(|b| b.pending());
        self.release();
        let result = launch_list::show(self.h, self.cfg.launch.items(), can_run);
        self.poll();
        let (items, run) = match result? {
            Choice::Cancel => return Ok(()),
            Choice::Save(list) => (list, false),
            Choice::Run(list) => (list, true),
        };
        if self.cfg.launch.launch_list.as_ref() != Some(&items) {
            let mut next = self.cfg.clone();
            next.launch.launch_list = Some(items.clone());
            next.save()?;
            self.cfg = next;
            self.dirty = false;
            self.refresh();
        }
        if !run {
            return Ok(());
        }
        let id = self.require(true)?;
        ensure!(
            can_run && session == Some(id),
            "分身或启动状态已改变，请重新确认。"
        );
        let serial = self.last_launch.serial.wrapping_add(1);
        let batch = crate::batch::Batch::start(&items, id, self.epoch, serial, self.mail.clone())?;
        self.last_launch = LastLaunch {
            serial,
            ..Default::default()
        };
        self.batch = Some(batch);
        self.launching = true;
        self.show_batch_progress();
        Ok(())
    }
    fn show_batch_progress(&mut self) {
        if let Some(batch) = &self.batch {
            ui::update_launch(self.bar, batch.label());
            self.timer(9, if batch.pending() { 0 } else { 18000 });
            self.last_over = Instant::now();
            self.toolbar();
        }
    }
    fn select_once(&mut self, admin: bool) -> Result<()> {
        self.require(true)?;
        self.release();
        let chosen = choose(self.h);
        self.poll();
        if let Some(path) = chosen {
            let file = path.to_str().context("无法读取路径")?.to_owned();
            if admin {
                self.approve(file, String::new(), "你已选择以管理员身份打开一次。")?
            } else {
                self.open_once(file, String::new(), false, true, true)?
            }
        }
        Ok(())
    }
    fn approve(&mut self, file: String, args: String, why: &str) -> Result<()> {
        self.approve_at(file, args, None, why)
    }
    fn approve_at(
        &mut self,
        file: String,
        args: String,
        cwd: Option<String>,
        why: &str,
    ) -> Result<()> {
        let id = self.require(true)?;
        ensure!(
            !self.agent && elevated(),
            "无法从当前控制通道请求管理员授权。"
        );
        crate::quick_open::check(&file)?;
        if self.last_launch.pending(&file) {
            ui::update_launch(self.bar, self.last_launch.label());
            return Ok(());
        }
        self.release();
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
        let accepted = unsafe {
            MessageBoxW(
                self.h,
                w(prompt).as_ptr(),
                w("DesktopTwin · 打开程序").as_ptr(),
                MB_OKCANCEL | MB_ICONQUESTION | MB_DEFBUTTON2,
            ) == IDOK
        };
        self.poll();
        if accepted {
            ensure!(self.require(true)? == id, "分身已改变，未启动。");
            self.open_in(file, args, true, true, true, cwd)
        } else {
            self.announce("已取消本次启动".into());
            Ok(())
        }
    }
    fn open_once(
        &mut self,
        file: String,
        args: String,
        admin: bool,
        interactive: bool,
        reuse: bool,
    ) -> Result<()> {
        self.open_in(file, args, admin, interactive, reuse, None)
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
        if interactive && self.launching && self.last_launch.file.eq_ignore_ascii_case(&file) {
            return Ok(());
        }
        ensure!(!self.launching, "正在处理上一次启动请求，请稍后再试");
        if self.last_launch.pending(&file) {
            if interactive {
                ui::update_launch(self.bar, self.last_launch.label());
                return Ok(());
            }
            bail!("该程序正在等待窗口出现，未重复启动")
        }
        self.batch = None;
        let serial = self.last_launch.serial.wrapping_add(1);
        self.last_launch = LastLaunch {
            serial,
            requested: Some(Instant::now()),
            file: file.clone(),
            remember: interactive && !admin && args.is_empty(),
            ..Default::default()
        };
        let active = self.active.clone();
        let epoch = self.epoch;
        let m = self.mail.clone();
        let ready = self.ready.clone();
        let attached = self.attached;
        let background = self.agent;
        self.launching = true;
        self.launch_status("starting");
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
                Ok(bridge::Started::Focused(pid)) => Event::Launched(epoch, pid, elapsed, true),
                Ok(bridge::Started::Rejected(reason)) => Event::LaunchFailed(epoch, reason),
                Ok(bridge::Started::Process(pid, watch)) => {
                    m.post(Event::Launched(epoch, pid, elapsed, false));
                    let update = |state| m.post(Event::LaunchUpdate(epoch, serial, pid, state));
                    if let Some(watch) = watch
                        && let Err(e) = watch.receive(&active, update)
                    {
                        log(format!("窗口检查失败 {e:#}"));
                        update("unknown".into());
                    }
                    return;
                }
                Ok(bridge::Started::Elevation(code)) if (interactive || background) && !admin => {
                    Event::NeedsApproval(epoch, file, args, code)
                }
                Ok(bridge::Started::Elevation(code)) => Event::LaunchFailed(
                    epoch,
                    format!("Windows 拒绝创建进程（{code}），请检查目标程序权限和分身兼容性。"),
                ),
                Err(e) => Event::LaunchFailed(
                    epoch,
                    format!(
                        "{}启动失败（{elapsed} ms） · {e:#}",
                        if admin { "管理员" } else { "普通" }
                    ),
                ),
            });
        });
        Ok(())
    }
    fn shutdown(&mut self, disable: bool, confirmed: Option<Option<u32>>) -> Result<()> {
        ensure!(!self.attached, "Attached agents cannot log off a desktop");
        ensure!(!disable || elevated(), "更改系统子会话设置需要管理员权限。");
        ensure!(self.phase != Phase::Closing);
        let id = child()?;
        if let Some(expected) = confirmed {
            ensure!(expected == id, "Session changed")
        } else if (id.is_some() || disable || self.phase == Phase::Connecting)
            && !confirm(
                self.h,
                &if disable {
                    format!(
                        "关闭系统 Child Sessions？\n{}",
                        tr("Main.ConfirmClose.Message")
                    )
                } else {
                    tr("Main.ConfirmClose.Message")
                },
            )
        {
            return Ok(());
        }
        ensure!(child()? == id, "会话已改变，请重新确认");
        self.position();
        if let Err(e) = self.save() {
            if self.agent || !confirm(self.h, &format!("{e:#}\n不保存设置并退出？")) {
                return Err(e);
            }
        }
        self.invalidate();
        self.disable = disable;
        self.phase = Phase::Closing;
        self.closing_id = id;
        self.rdp.disconnect();
        self.announce(id.map_or_else(
            || tr("Main.Status.Closing"),
            |session| tr("Main.Status.Closing.LoggingOff").replace("{0}", &session.to_string()),
        ));
        let epoch = self.epoch;
        let m = self.mail.clone();
        self.timer(7, 15000);
        thread::spawn(move || {
            let r = (|| -> Result<()> {
                if let Some(id) = id {
                    ensure!(child()? == Some(id), "分身已改变");
                    unsafe { yes(WTSLogoffSession(null_mut(), id, 0))? }
                    if disable {
                        let start = Instant::now();
                        while child()? == Some(id) {
                            ensure!(start.elapsed() < ms(12000), "注销未完成");
                            pause(100)
                        }
                    }
                }
                if disable {
                    ensure!(child()?.is_none());
                    unsafe { yes(WTSEnableChildSessions(0))? }
                }
                Ok(())
            })();
            m.post(Event::Logoff(epoch, r.map_err(|e| e.to_string())))
        });
        Ok(())
    }
    fn fullscreen(&mut self) {
        unsafe {
            if !self.full {
                self.position();
                self.prev = rect(self.h);
                self.full = true;
                SetWindowLongPtrW(
                    self.h,
                    GWL_STYLE,
                    (WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN) as _,
                );
                position(self.h, monitor(self.h, true));
                self.shown = true;
                self.last_over = Instant::now();
                self.toolbar()
            } else {
                self.full = false;
                self.timer(5, 0);
                SetWindowLongPtrW(
                    self.h,
                    GWL_STYLE,
                    (WS_OVERLAPPEDWINDOW | WS_VISIBLE | WS_CLIPCHILDREN) as _,
                );
                position(self.h, fit(self.prev))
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
        self.timer(5, 0);
        if !self.full {
            return;
        }
        let mut visible = self.focus();
        if visible && !self.cfg.window.fullscreen_bar_pinned {
            let p = agent::cursor();
            let r = rect(self.h);
            if p.x >= r.left
                && p.x < r.right
                && p.y >= r.top
                && p.y - r.top
                    <= if self.shown {
                        dpi(self.h, 50)
                    } else {
                        dpi(self.h, 6)
                    }
            {
                self.last_over = Instant::now()
            }
            visible = self.last_over.elapsed() < ms(6000);
            self.timer(5, 150);
        }
        if self.shown != visible {
            self.shown = visible;
            self.layout()
        }
    }
    fn show(&mut self) {
        unsafe {
            ShowWindow(self.h, SW_RESTORE);
            position(
                self.h,
                if self.full {
                    monitor(self.h, true)
                } else {
                    fit(rect(self.h))
                },
            );
            SetForegroundWindow(self.h);
            self.layout();
            self.toolbar();
        }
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
        if self.phase == Phase::Closing {
            return Ok(());
        }
        // Hidden clients exit only through a session-bound pipe acknowledgement.
        if self.agent {
            return Ok(());
        }
        let mut reconnect = false;
        match id {
            0 => return Ok(()),
            CLOSE | DISABLE => return self.shutdown(id == DISABLE, None),
            MENU => {
                self.release();
                let result = menu(
                    self.h,
                    self.bar,
                    &self.cfg,
                    tray,
                    self.phase == Phase::Live,
                    self.full,
                );
                self.poll();
                return self
                    .action(result, false)
                    .with_context(|| crate::issue::action(result));
            }
            SHOW => self.show(),
            START => {
                if let Err(e) = self.connect(false, false) {
                    self.fail(format!("{e:#}"))
                }
            }
            HIDE | MIN => {
                self.position();
                self.release();
                unsafe {
                    ShowWindow(self.h, if id == MIN { SW_MINIMIZE } else { SW_HIDE });
                }
                self.toolbar()
            }
            MAX => {
                if !self.full {
                    self.show()
                }
                self.fullscreen()
            }
            PIN => {
                self.cfg.window.fullscreen_bar_pinned ^= true;
                self.toolbar();
                self.mark()
            }
            SMALL => {
                if self.full {
                    self.fullscreen()
                }
                self.position();
                self.cfg.window.small_window_mode ^= true;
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
                if self.cfg.session.watch_mode && self.batch.take().is_some() {
                    self.launching = false;
                    self.timer(9, 0);
                    ui::update_launch(self.bar, String::new());
                }
                unsafe {
                    EnableWindow(self.rdp.h, (!self.cfg.session.watch_mode) as _);
                }
                self.poll();
                self.warm();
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
                        let (ans, input) = prompt(
                            self.h,
                            &tr("Resolution.Title"),
                            &hint,
                            &value,
                            false,
                            &[&tr("Common.Apply")],
                        );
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
                self.release();
                let file = if id == SET {
                    choose(self.h).map(|p| p.to_string_lossy().into_owned())
                } else {
                    self.cfg
                        .launch
                        .recent_targets
                        .get(id as usize - 200)
                        .cloned()
                };
                if let Some(file) = file {
                    self.cfg.launch.select(file, String::new());
                    self.mark()
                }
                self.poll()
            }
            ARGS => {
                let l = &mut self.cfg.launch;
                let p = l.target_path.clone().context("No target")?;
                let (answer, s) = prompt(
                    self.h,
                    "启动参数",
                    &p,
                    &l.target_arguments,
                    false,
                    &["保存"],
                );
                if answer == 1 {
                    l.select(p, s);
                    self.mark()
                }
            }
            ADMIN => {
                let l = &mut self.cfg.launch;
                l.run_as_administrator ^= true;
                l.elevated_auto_launch_consent = None;
                if l.run_as_administrator {
                    l.auto_launch_on_connect = false
                }
                self.mark()
            }
            AUTO => {
                let l = &mut self.cfg.launch;
                if !l.auto_launch_on_connect && l.run_as_administrator {
                    if l.target_path.is_none() {
                        info(self.h, &tr("Startup.NeedTarget.Message"));
                        return Ok(());
                    }
                    if !confirm(
                        self.h,
                        &format!(
                            "允许以管理员权限自动启动？\n{}\n{}",
                            l.target_path.as_deref().unwrap_or(""),
                            l.target_arguments
                        ),
                    ) {
                        return Ok(());
                    }
                    l.authorize()?
                } else {
                    l.elevated_auto_launch_consent = None
                }
                l.auto_launch_on_connect ^= true;
                self.mark();
                self.save()?
            }
            LAUNCH_LIST => self.show_launch_list()?,
            QUICK | QUICK_ADMIN => self.select_once(id == QUICK_ADMIN)?,
            RECENTS => {
                self.require(true)?;
                self.release();
                let result = ui::recent_menu(self.h, self.bar, &self.cfg);
                self.poll();
                return self.action(result, false);
            }
            CLEAR_RECENTS => {
                self.cfg.launch.quick_targets.clear();
                self.last_launch.remember = false;
                self.mark();
            }
            QUICK_FIRST..=227 => {
                if let Some(path) = self
                    .cfg
                    .launch
                    .quick_targets
                    .get((id - QUICK_FIRST) as usize)
                    .cloned()
                {
                    self.open_once(path, String::new(), false, true, true)?;
                }
            }
            SHOW_LAUNCH if self.batch.is_some() => {
                let b = self.batch.as_ref().unwrap();
                let (label, details) = (b.label(), b.details());
                self.release();
                prompt(self.h, "启动清单 · 结果", &label, &details, true, &[]);
                self.poll();
            }
            SHOW_LAUNCH => {
                let details = self.last_launch.details();
                if self.last_launch.state == "hypAdmin"
                    && !self.agent
                    && !self.cfg.session.watch_mode
                {
                    let id = self.require(true)?;
                    self.release();
                    let accepted = confirm(
                        self.h,
                        &format!(
                            "{details}\n\n要请求 Windows 授权，在当前分身启动一次 HoYoPlay 吗？不传递额外参数。"
                        ),
                    );
                    self.poll();
                    if accepted {
                        crate::hoyoplay::request(id)?;
                    }
                } else {
                    self.release();
                    info(self.h, &details);
                    self.poll();
                }
            }
            DROP_EXE => {
                if let Some(file) = ui::take_drop() {
                    self.require(true)?;
                    crate::quick_open::check(&file)?;
                    self.release();
                    let ok = confirm(self.h, &format!("在分身中打开此程序？\n\n{file}"));
                    self.poll();
                    if ok {
                        self.open_once(file, String::new(), false, true, true)?
                    }
                }
            }
            TOGGLE_FPS => {
                self.cfg.window.hide_live_fps ^= true;
                self.meter.reset();
                if !self.cfg.window.hide_live_fps && self.phase == Phase::Live {
                    self.meter.start(self.require(false)?, self.mail.clone());
                }
                self.mark();
            }
            SHOW_FPS => {
                self.release();
                info(self.h, &self.meter.detail());
                self.poll();
            }
            GAME_STATUS => {
                let id = self.require(false)?;
                self.release();
                let summary =
                    crate::game_status::inspect(id).context("检查分身内游戏和辅助程序的权限")?;
                info(self.h, &fstr(&summary, "summary"));
                self.poll();
            }
            LAST_ISSUE => {
                self.release();
                let report = self
                    .last_issue
                    .clone()
                    .or_else(crate::issue::previous)
                    .unwrap_or_else(|| "暂无错误记录。".to_owned());
                if confirm(self.h, &format!("{report}\n\n要复制这份错误信息吗？")) {
                    clipboard(self.h, &report)?
                }
                self.poll();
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
                crate::diag::request(self.mail.clone(), id);
                self.announce(tr("Diag.Checking"));
            }
            _ => {}
        }
        if reconnect {
            self.mark();
            if matches!(
                self.phase,
                Phase::Live | Phase::Connecting | Phase::Wait | Phase::Drain
            ) {
                if let Err(e) = self.connect(true, false) {
                    self.fail(format!("{e:#}"))
                }
            }
        }
        self.refresh();
        Ok(())
    }

    fn state(&mut self) -> Result<Json> {
        let id = child()?;
        if self.reported != id || self.token.is_empty() {
            self.reported = id;
            self.token = nonce()
        }
        let connected = if self.attached {
            let live = self.session == id && id.is_some_and(bridge::session_active);
            if !live && self.phase == Phase::Live {
                self.active.store(false, Ordering::Release);
                self.agent_peer = Arc::new(Mutex::new(None));
                self.phase = Phase::Failure;
                self.error = Some("分身已断开，请重新接入。".into());
            }
            (live && self.phase == Phase::Live) as i32
        } else {
            self.rdp.state()
        };
        let logged =
            self.phase == Phase::Live && id.is_some() && id == self.session && connected == 1;
        let status = match self.phase {
            Phase::Closing => "closing",
            Phase::Failure => "error",
            Phase::Idle => "idle",
            Phase::Live if logged => "ready",
            Phase::Live => "error",
            _ => "connecting",
        };
        let ready = self
            .agent_peer
            .try_lock()
            .ok()
            .is_some_and(|p| p.as_ref().is_some_and(|p| p.process.alive()));
        // Agent clients only need the compact response used by the original protocol.
        if self.agent {
            return Ok(
                json!({"processId":pid(),"status":status,"error":self.error,"sessionId":id,"attached":self.attached,"canLogoff":self.can_logoff(id),"exitToken":self.token,"connected":connected,"loggedIn":logged && connected==1,"watchMode":self.watch_mode(),"settingsProtected":self.cfg.protected,"receiverReady":ready,"launch":self.last_launch.snapshot()}),
            );
        }
        let f = unsafe { GetFocus() };
        let v = self.rdp.h;
        let (x, y) = self.rdp.reported.unwrap_or(self.cfg.session.size());
        Ok(
            json!({"processId":pid(),"status":status,"error":self.error,"sessionId":id,"exitToken":if self.agent{&self.token}else{""},"connected":connected,"loggedIn":logged,"watchMode":self.cfg.session.watch_mode,"settingsProtected":self.cfg.protected,"receiverReady":ready,"launch":self.last_launch.snapshot(),"foreground":self.focus(),"window":agent::bounds(rect(self.h)),"surface":agent::bounds(rect(v)),"desktop":{"width":x,"height":y},"relativeRequested":self.cfg.session.relative_mouse_mode,"nativeAbsoluteResetAccepted":self.rdp.abs,"sessionInput":self.input.as_ref().map(Input::status).unwrap_or(json!({"ready":false,"captured":false,"capturePolling":false,"rawMoves":0,"nativeClicks":0,"nativeKeys":0,"failure":null,"status":null})),"inputFocused":f==v||unsafe{IsChild(v,f)!=0},"cursor":agent::cursor_state()}),
        )
    }
    fn can_logoff(&self, id: Option<u32>) -> bool {
        !self.attached && self.connection_lock.is_some() && id.is_some() && self.session == id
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
            unsafe { IsWindowEnabled(self.h) != 0 } && self.phase != Phase::Closing,
            "busy"
        );
        match cmd.as_str() {
            "game_status" => return crate::game_status::inspect(self.require(false)?).map(Some),
            "fps" => {
                let id = self.require(false)?;
                let active = self.active.clone();
                thread::spawn(move || {
                    let v = fps::one(id).and_then(|v| {
                        ensure!(active.load(Ordering::Acquire), "session changed");
                        Ok(v)
                    });
                    let _ = tx.send(v.map_err(|e| e.to_string()));
                });
                return Ok(None);
            }
            "attach" if self.agent => {
                ensure!(
                    self.phase == Phase::Idle && !self.attached && !elevated(),
                    "Open a new standard agent to attach"
                );
                let id = child()?.context("No active child desktop")?;
                ensure!(bridge::session_active(id), "Child desktop is disconnected");
                ensure!(
                    id != session(pid())? && Some(id) == self.reported,
                    "Read state before attaching"
                );
                self.session = Some(id);
                self.attached = true;
                self.phase = Phase::Live;
                self.active = Arc::new(AtomicBool::new(true));
                self.token.clear();
                return self.state().map(Some);
            }
            "inspect_item" | "open_item" if self.agent => {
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
                if self.agent {
                    ensure!(!self.attached, "Already attached");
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
            "exit" if self.agent => {
                let id = child()?;
                ensure!(
                    !self.token.is_empty()
                        && q["exittoken"] == self.token
                        && self.reported == id
                        && self.can_logoff(id) == (q["logoff"] == true),
                    "Read state and confirm the current session before exit."
                );
                return Ok(Some(
                    json!({"accepted":true,"processId":pid(),"sessionId":id}),
                ));
            }
            "launch_target" => {
                if !self.agent {
                    self.require_focus()?
                }
                self.launch(true)?
            }
            _ if self.agent => {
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
                let attached = self.attached;
                let cell = self.agent_peer.clone();
                let active = self.active.clone();
                thread::spawn(move || {
                    let r = (|| -> Result<Json> {
                        let mut connection = cell.lock().unwrap();
                        if !connection
                            .as_ref()
                            .is_some_and(|p| p.process.alive() && p.session == id)
                        {
                            *connection = Some(bridge::launch(id, "agent", false, &active)?)
                        }
                        ensure!(
                            active.load(Ordering::Acquire)
                                && child()? == Some(id)
                                && (!attached
                                    || (bridge::session_active(id)
                                        && (!input || bridge::InputPermit::allowed(id))))
                                && Instant::now() < until,
                            "session or control mode changed"
                        );
                        let p = &mut connection.as_mut().unwrap().pipe;
                        let response = p
                            .send(&q, until)
                            .and_then(|_| p.recv(128 * 1024 * 1024, Some(until)));
                        if response.is_err() {
                            *connection = None
                        }
                        let mut r = response?;
                        ensure!(
                            active.load(Ordering::Acquire)
                                && child()? == Some(id)
                                && r["ok"] == true,
                            "{}",
                            fstr(&r, "error")
                        );
                        Ok(r["result"].take())
                    })();
                    let _ = tx.send(r.map_err(|e| format!("{e:#}")));
                });
                return Ok(None);
            }
            "focus" => {
                self.show();
                return Ok(Some(json!({"focused":self.focus()&&self.rdp.focus()})));
            }
            "resize" => {
                let (wi, he) = (number(&q, "width", 0), number(&q, "height", 0));
                ensure!(!self.full && (415..=7680).contains(&wi) && (120..=4320).contains(&he));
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
                                .is_some_and(|i| !i.captured && i.visible_cursor())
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
                        if !self
                            .input
                            .as_ref()
                            .is_some_and(|i| i.captured && i.send(Packet(1, x, y)))
                        {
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
                        if let Some(i) = self.input.as_ref().filter(|i| i.captured) {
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
    fn require_focus(&self) -> Result<()> {
        self.require(true)?;
        let f = unsafe { GetFocus() };
        ensure!(
            self.focus()
                && (f == self.rdp.h || unsafe { IsChild(self.rdp.h, f) != 0 } || self.rdp.focus()),
            "RDP input needs foreground focus"
        );
        Ok(())
    }
    fn event(&mut self, e: Event) -> Result<()> {
        match e {
            Event::Reply(q, tx, t) => {
                let r = self.request(q, tx.clone(), t);
                if !matches!(r, Ok(None)) {
                    let _ = tx.send(r.map(|x| x.unwrap()).map_err(|e| format!("{e:#}")));
                }
            }
            Event::Exit(tok, id) => {
                if !tok.is_empty() && self.token == tok && self.reported == id {
                    if !self.can_logoff(id) {
                        self.quit = true
                    } else {
                        self.shutdown(false, Some(id))?
                    }
                }
            }
            Event::ListProgress(epoch, serial, i, status, detail) if epoch == self.epoch => {
                if let Some(batch) = self.batch.as_mut().filter(|b| b.serial == serial) {
                    batch.update(i, status, detail);
                    self.show_batch_progress();
                }
            }
            Event::ListDispatched(epoch, serial)
                if epoch == self.epoch
                    && self.batch.as_ref().is_some_and(|b| b.serial == serial) =>
            {
                self.launching = false;
                self.show_batch_progress();
            }
            Event::Rate(serial, sample)
                if self.phase == Phase::Live
                    && serial == self.meter.serial
                    && !self.agent
                    && !self.cfg.window.hide_live_fps =>
            {
                ui::update_rate(self.bar, self.meter.accept(sample));
            }
            Event::DesktopOpen(n, id, _, _, _)
                if n == self.epoch
                    && self.session == Some(id)
                    && self.phase == Phase::Live
                    && !self.agent
                    && !self.cfg.session.watch_mode
                    && self.launching =>
            {
                self.announce("正在处理上一次启动请求，本次双击未启动。".into());
            }
            Event::DesktopOpen(n, id, file, _, _)
                if self.agent
                    && !self.attached
                    && n == self.epoch
                    && self.session == Some(id)
                    && self.phase == Phase::Live
                    && !self.cfg.session.watch_mode
                    && !self.launching =>
            {
                self.last_launch = LastLaunch {
                    file,
                    serial: self.last_launch.serial.wrapping_add(1),
                    ..Default::default()
                };
                self.launch_status("approvalRequired");
            }
            Event::DesktopOpen(n, id, file, args, cwd)
                if n == self.epoch
                    && self.session == Some(id)
                    && self.phase == Phase::Live
                    && !self.agent
                    && !self.cfg.session.watch_mode
                    && !self.launching =>
            {
                log("桌面双击 · 等待用户确认");
                self.approve_at(file, args, Some(cwd), "此程序或快捷方式要求管理员权限。")?;
            }
            Event::LaunchHint(n, id, file, elevation)
                if n == self.epoch
                    && self.session == Some(id)
                    && self.phase == Phase::Live
                    && !self.agent
                    && self.focus()
                    && !self.cfg.session.watch_mode
                    && !self.launching =>
            {
                self.require(true)?;
                self.remember("分身资源管理器拒绝了打开程序的请求。未自动重试。");
                if let Some(file) = file.filter(|p| crate::quick_open::check(p).is_ok()) {
                    if elevation
                        || crate::shell_target::resolve(&file).is_some_and(|t| t.needs_admin)
                    {
                        self.approve(
                            file,
                            String::new(),
                            "程序要求提升权限。请核对完整路径。此次不带快捷方式参数。",
                        )?;
                    } else {
                        self.release();
                        let accepted = confirm(
                            self.h,
                            &format!(
                                "资源管理器不支持此次请求。改用普通权限在分身中打开？\n\n{file}\n\n此次不带快捷方式参数。"
                            ),
                        );
                        self.poll();
                        if accepted {
                            self.open_once(file, String::new(), false, true, true)?;
                        }
                    }
                } else {
                    self.release();
                    let choose = confirm(
                        self.h,
                        "分身中的 Windows 不支持此次启动请求，无法确定目标程序。是否选择一个 .exe 在分身中打开？",
                    );
                    self.poll();
                    if choose {
                        self.select_once(false)?
                    }
                }
            }
            Event::NeedsApproval(n, file, args, code) if n == self.epoch => {
                self.launching = false;
                self.last_launch.detail = format!("Windows 要求提升权限（{code}）。");
                self.launch_status("approvalRequired");
                if self.phase == Phase::Live && !self.cfg.session.watch_mode && !self.agent {
                    self.approve(file, args, "Windows 要求提升权限（740）。")?;
                }
            }
            Event::LaunchFailed(n, s) if n == self.epoch => {
                self.launching = false;
                self.remember(&s);
                if s.contains("BetterGI 已以普通权限运行") {
                    self.release();
                    info(self.h, &s);
                    self.poll()
                }
                self.last_launch.detail = s;
                self.launch_status("failed");
            }
            Event::Launched(n, pid, elapsed, focused) if n == self.epoch => {
                self.launching = false;
                self.last_launch.pid = pid;
                self.last_launch.detail = format!(
                    "{}耗时 {elapsed} ms",
                    if focused {
                        "切换窗口"
                    } else {
                        "助手响应"
                    }
                );
                self.launch_status(if focused { "focused" } else { "waiting" })
            }
            Event::LaunchUpdate(n, serial, pid, state)
                if n == self.epoch
                    && serial == self.last_launch.serial
                    && pid == self.last_launch.pid =>
            {
                self.launch_status(&state);
            }
            Event::Error(n, s) if n == self.epoch => {
                self.input = None;
                self.remember(&s);
                self.announce(s)
            }
            Event::Report(s) => {
                self.announce(if self.phase == Phase::Failure {
                    self.error.clone().unwrap_or_default()
                } else {
                    String::new()
                });
                crate::diag::show(self.h, &s, self.mail.clone())?;
                self.poll()
            }

            Event::Logoff(n, result) if n == self.epoch => {
                self.timer(7, 0);
                match result {
                    Ok(()) if self.disable => {
                        self.connection_lock = None;
                        self.phase = Phase::Idle;
                        self.session = None;
                        self.closing_id = None;
                        self.announce(tr("Svc.Status.ChildSessionsDisabled"))
                    }
                    Ok(()) => self.quit = true,
                    Err(s) => {
                        self.closing_id = None;
                        self.fail(s)
                    }
                }
            }
            Event::Rdp(n, kind, a, b) if n == self.rdp.epoch && self.phase != Phase::Closing => {
                match kind {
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
                        } else if self.phase == Phase::Drain {
                            self.timer(1, 20)
                        } else {
                            self.retry(text)
                        }
                    }
                    12 if (1..=8192).contains(&a) && (1..=8192).contains(&b) => {
                        self.rdp.reported = Some((a, b));
                        self.layout()
                    }
                    22 if ![-5, -4, -3, -2, 3].contains(&a) => self.retry(format!("登录错误 {a}")),
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(())
    }
    fn tick(&mut self, id: usize) -> Result<()> {
        match id {
            1 => {
                let r = match self.phase {
                    Phase::Connecting => {
                        let now = Instant::now();
                        if now >= self.deadline {
                            self.fail("RDP 连接超时".into())
                        } else {
                            self.timer(1, (self.deadline - now).as_millis() as u32 + 1)
                        }
                        Ok(())
                    }
                    Phase::Drain => self.advance(),
                    Phase::Wait => self.begin(),
                    _ => Ok(()),
                };
                if let Err(e) = r {
                    self.fail(format!("{e:#}"))
                }
            }
            2 => self.save()?,
            4 => self.poll(),
            5 => self.toolbar(),
            7 if self.phase == Phase::Closing => self.fail("注销超时，请检查分身会话状态。".into()),
            8 => self.position(),
            9 if self.launching && self.last_launch.state == "starting" => {
                self.launch_status("preparing")
            }
            9 => ui::update_launch(self.bar, String::new()),
            _ => {}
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
                                if self.full {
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
                    TIMER => {
                        self.tick(m.wParam)?;
                        return Ok(());
                    }
                    APP_EVENT => return Ok(()),
                    _ => {}
                }
            }
            if self.phase == Phase::Live
                && self.input.is_some()
                && (m.message == WM_INPUT
                    || (0x100..=0x109).contains(&m.message)
                    || (0x200..=0x20e).contains(&m.message))
                && self.focus()
            {
                if let Some(i) = &mut self.input {
                    if i.filter(m, self.rdp.h) {
                        return Ok(());
                    }
                }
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
            self.full,
            size,
            bar,
            view,
            self.rdp.reported.unwrap_or(self.cfg.session.size()),
        );
        crate::issue::save(&detail);
        self.last_issue = Some(detail);
    }
    fn report(&mut self, e: anyhow::Error) {
        let msg = format!("{e:#}");
        self.remember(&msg);
        self.announce(msg.clone());
        if self.agent {
            self.error = Some(msg);
            self.phase = Phase::Failure
        } else {
            self.release();
            info(self.h, self.last_issue.as_deref().unwrap_or(&msg));
            self.poll()
        }
    }
}
pub fn run(pipe: Option<&str>, agent: bool) -> Result<i32> {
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
        if GetLastError() == ERROR_ALREADY_EXISTS && !agent {
            SetEvent(ev.0);
            return Ok(3);
        }
        if !agent {
            if let Err(e) = guard::recover() {
                log(e.to_string())
            }
        }
        let cfg = Settings::load();
        let (h, bar) = create()?;
        let (send, rx) = mpsc::channel();
        let mail = Mail {
            hwnd: h as usize,
            send,
        };
        let rdp = Rdp::new(h, mail.clone(), 1)?;
        let mut a = App {
            h,
            bar,
            mail: mail.clone(),
            rdp,
            used: false,
            cfg,
            agent,
            attached: false,
            connection_lock: None,
            input_permit: None,
            phase: Phase::Idle,
            deadline: Instant::now(),
            attempt: 0,
            reconfigure: false,
            auto: false,
            epoch: 0,
            guard: None,
            session: None,
            active: Arc::new(AtomicBool::new(false)),
            agent_peer: Arc::new(Mutex::new(None)),
            input: None,
            token: String::new(),
            reported: None,
            error: None,
            status: tr("Main.Status.NotStarted"),
            full: false,
            prev: zeroed(),
            shown: true,
            last_over: Instant::now(),
            dirty: false,
            quit: false,
            disable: false,
            launching: false,
            last_launch: LastLaunch::default(),
            batch: None,
            ready: None,
            meter: fps::History::default(),
            last_issue: None,
            closing_id: None,
        };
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
            if a.cfg.protected {
                let path = data().join("settings.json");
                info(
                    h,
                    &tr("App.SettingsProtected").replace("{0}", &path.to_string_lossy()),
                )
            }
        }
        let mut m: MSG = zeroed();
        while !a.quit {
            let res =
                MsgWaitForMultipleObjectsEx(1, &ev.0, INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            if res == WAIT_FAILED {
                return Err(err());
            }
            if res == WAIT_OBJECT_0 && !agent {
                a.show()
            }
            while PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if m.message == WM_QUIT {
                    a.quit = true;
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
                if a.quit {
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
        DestroyWindow(h);
        Ok(0)
    }
}

fn retry_wait(settings: bool, n: u32) -> u32 {
    if settings { 1000 << n } else { 4000 }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delay() {
        assert_eq!([1, 2, 3].map(|i| retry_wait(true, i)), [2000, 4000, 8000]);
        assert_eq!(retry_wait(false, 1), 4000)
    }
}
