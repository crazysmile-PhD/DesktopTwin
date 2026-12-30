use crate::{com::*, common::*, launch_watch::Watch};
use std::sync::{Condvar, mpsc};
use windows_sys::Win32::System::Time::FileTimeToSystemTime;
use windows_sys::Win32::{
    Security::{Authorization::*, *},
    Storage::FileSystem::*,
    System::{IO::*, Pipes::*},
};

// The connection owner publishes its live control mode to attached clients.
// A client never sets the event or keeps it open between requests.
pub struct InputPermit(Handle);
impl InputPermit {
    fn name(id: u32) -> Vec<u16> {
        w(format!(r"Local\DesktopTwin.InputEnabled.{id}"))
    }
    pub fn publish(id: u32) -> Result<Self> {
        unsafe {
            let event = Handle::wrap(CreateEventW(null(), 1, 0, Self::name(id).as_ptr()))?;
            yes(SetEvent(event.0))?;
            Ok(Self(event))
        }
    }
    pub fn allowed(id: u32) -> bool {
        unsafe {
            Handle::wrap(OpenEventW(
                SYNCHRONIZATION_SYNCHRONIZE,
                0,
                Self::name(id).as_ptr(),
            ))
            .is_ok_and(|event| WaitForSingleObject(event.0, 0) == WAIT_OBJECT_0)
        }
    }
}
impl Drop for InputPermit {
    fn drop(&mut self) {
        unsafe {
            ResetEvent(self.0.0);
        }
    }
}

pub fn session_active(id: u32) -> bool {
    let mut data = null_mut();
    let mut bytes = 0;
    unsafe {
        if WTSQuerySessionInformationW(null_mut(), id, WTSConnectState, &mut data, &mut bytes) == 0
            || data.is_null()
        {
            return false;
        }
        let active = bytes as usize >= size_of::<WTS_CONNECTSTATE_CLASS>()
            && data.cast::<WTS_CONNECTSTATE_CLASS>().read_unaligned() == WTSActive;
        WTSFreeMemory(data.cast());
        active
    }
}

pub struct Pipe {
    file: Handle,
    ready: Handle,
}
fn path(name: &str) -> Vec<u16> {
    w(format!(r"\\.\pipe\{name}"))
}
pub fn valid(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .is_some_and(|v| v.len() == 32 && v.as_bytes().iter().all(u8::is_ascii_hexdigit))
}
impl Pipe {
    fn new(file: Handle) -> Result<Self> {
        Ok(Self {
            file,
            ready: Handle::wrap(unsafe { CreateEventW(null(), 1, 0, null()) })?,
        })
    }
    pub fn server(name: &str) -> Result<Self> {
        unsafe {
            let acl = format!("D:P(D;;GA;;;NU)(A;;GA;;;{})", sid()?);
            let mut sd = null_mut();
            yes(ConvertStringSecurityDescriptorToSecurityDescriptorW(
                w(acl).as_ptr(),
                1,
                &mut sd,
                null_mut(),
            ))?;
            let sa = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd,
                bInheritHandle: 0,
            };
            let file = Handle::wrap(CreateNamedPipeW(
                path(name).as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
                PIPE_REJECT_REMOTE_CLIENTS,
                1,
                65536,
                16384,
                0,
                &sa,
            ));
            LocalFree(sd);
            Self::new(file?)
        }
    }
    pub fn open(name: &str, parent: u32) -> Result<Self> {
        unsafe {
            let h = Handle::wrap(CreateFileW(
                path(name).as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                null_mut(),
            ))?;
            let mut id = 0;
            yes(GetNamedPipeServerProcessId(h.0, &mut id))?;
            ensure!(id == parent);
            Self::new(h)
        }
    }
    fn op(
        &mut self,
        until: Option<Instant>,
        f: impl FnOnce(HANDLE, *mut OVERLAPPED) -> i32,
        connect: bool,
    ) -> Result<usize> {
        unsafe {
            let mut ov: OVERLAPPED = zeroed();
            let h = self.file.0;
            ov.hEvent = self.ready.0;
            ResetEvent(ov.hEvent);
            let mut done = 0;
            if f(h, &mut ov) == 0 {
                let e = GetLastError();
                if connect && e == ERROR_PIPE_CONNECTED {
                    return Ok(0);
                }
                if e != ERROR_IO_PENDING {
                    return Err(io::Error::from_raw_os_error(e as i32).into());
                }
                let budget = until.map_or(INFINITE, |t| {
                    t.saturating_duration_since(Instant::now())
                        .as_millis()
                        .min(0xfffffffe) as u32
                });
                if WaitForSingleObject(ov.hEvent, budget) != WAIT_OBJECT_0 {
                    CancelIoEx(h, &ov);
                    GetOverlappedResult(h, &ov, &mut done, 1);
                    bail!("IPC timeout")
                }
            }
            yes(GetOverlappedResult(h, &ov, &mut done, 0))?;
            Ok(done as usize)
        }
    }
    pub fn accept(&mut self, until: Option<Instant>) -> Result<u32> {
        self.op(until, |h, p| unsafe { ConnectNamedPipe(h, p) }, true)?;
        let mut id = 0;
        unsafe { yes(GetNamedPipeClientProcessId(self.file.0, &mut id))? };
        Ok(id)
    }
    pub fn read(&mut self, mut buf: &mut [u8], t: Option<Instant>) -> Result<()> {
        while !buf.is_empty() {
            let n = self.op(
                t,
                |h, p| unsafe { ReadFile(h, buf.as_mut_ptr(), buf.len() as _, null_mut(), p) },
                false,
            )?;
            ensure!(n > 0, "IPC closed");
            buf = &mut buf[n..]
        }
        Ok(())
    }
    pub fn write(&mut self, mut buf: &[u8], t: Instant) -> Result<()> {
        while !buf.is_empty() {
            let n = self.op(
                Some(t),
                |h, p| unsafe { WriteFile(h, buf.as_ptr(), buf.len() as _, null_mut(), p) },
                false,
            )?;
            ensure!(n > 0);
            buf = &buf[n..]
        }
        Ok(())
    }
    pub fn recv(&mut self, max: usize, t: Option<Instant>) -> Result<Json> {
        let mut n = [0; 4];
        self.read(&mut n, t)?;
        let n = u32::from_le_bytes(n) as usize;
        ensure!((1..=max).contains(&n), "bad length");
        let mut buf = vec![0; n];
        self.read(
            &mut buf,
            Some(t.unwrap_or_else(|| Instant::now() + ms(5000))),
        )?;
        Ok(serde_json::from_slice(&buf)?)
    }
    pub fn send(&mut self, v: &Json, t: Instant) -> Result<()> {
        let buf = serde_json::to_vec(v)?;
        ensure!(buf.len() <= 128 * 1024 * 1024);
        self.write(&(buf.len() as u32).to_le_bytes(), t)?;
        self.write(&buf, t)
    }
}
// Only an accepted agent exit produces a ticket. Consuming it requires
// the client's ACK, after the complete reply has been written.
enum ExitHandshake {
    Ordinary,
    AwaitAck(ExitIntent),
}
impl ExitHandshake {
    fn confirm(self, byte: u8) -> Option<ExitIntent> {
        match (self, byte) {
            (Self::AwaitAck(intent), 1) => Some(intent),
            _ => None,
        }
    }
}
fn serve(p: &mut Pipe, agent: bool, own: u32, id: u32, mail: &Mail) {
    let deadline = Instant::now() + ms(if agent { 25000 } else { 5000 });
    let mut exit = ExitHandshake::Ordinary;
    let r = (|| -> Result<Json> {
        ensure!(!agent || session(id)? == own, "wrong session");
        let raw = p.recv(4096, Some(deadline))?;
        let mut q = json!({});
        for (k, v) in raw.as_object().context("invalid request")? {
            let key = k.to_ascii_lowercase();
            ensure!(q.get(&key).is_none(), "Duplicate field");
            q[key] = v.clone()
        }
        crate::protocol::validate(&q, agent)?;
        let (tx, rx) = mpsc::sync_channel(1);
        let request = (agent && q["command"] == "exit").then(|| ExitIntent::from_request(&q, None));
        mail.post(Event::Reply(q, tx, deadline));
        let value = rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))?
            .map_err(|e| anyhow!(e))?;
        if let Some(mut intent) = request {
            ensure!(value["accepted"] == true, "Exit not accepted");
            intent.session = value["sessionId"].as_u64().map(|x| x as u32);
            exit = ExitHandshake::AwaitAck(intent);
        }
        Ok(value)
    })();
    let msg = match r {
        Ok(v) => json!({"ok":true,"result":v}),
        Err(e) => json!({"ok":false,"error":format!("{e:#}")}),
    };
    let mut ack = [0];
    if p.send(&msg, deadline).is_ok()
        && p.read(&mut ack, Some(deadline)).is_ok()
        && let Some(intent) = exit.confirm(ack[0])
    {
        mail.post(Event::Exit(intent));
    }
}

pub fn listen(name: String, agent: bool, mail: Mail) -> Result<()> {
    ensure!(
        valid(&name, "DesktopTwin.Control."),
        "Expected DesktopTwin.Control.<32 hex digits>"
    );
    let mut p = Pipe::server(&name)?;
    let own = session(pid())?;
    thread::spawn(move || {
        loop {
            let id = match p.accept(None) {
                Ok(id) => id,
                Err(e) => {
                    log(e.to_string());
                    break;
                }
            };
            serve(&mut p, agent, own, id, &mail);
            unsafe {
                DisconnectNamedPipe(p.file.0);
            }
        }
    });
    Ok(())
}

mod receipt;
mod task;
use receipt::{Issued, Receipt};
pub use task::await_task_cleanup;
use task::{TASKS, Task};

pub struct Peer {
    pub pipe: Pipe,
    pub session: u32,
    pub process: Handle,
}
pub fn launch(id: u32, mode: &str, admin: bool, active: &AtomicBool) -> Result<Peer> {
    let start = Instant::now();
    let _in_flight = TASKS.start();
    let _apt = Apartment::new()?;
    let check = || -> Result<()> {
        ensure!(
            active.load(Ordering::Acquire) && child()? == Some(id),
            "会话已改变"
        );
        Ok(())
    };
    check()?;
    let name = format!("DesktopTwin.Worker.{}", nonce());
    let mut pipe = Pipe::server(&name)?;
    let svc = Obj::create("Schedule.Service")?;
    svc.call("Connect", &mut [])?;
    let root = svc.call("GetFolder", &mut ["\\".into()])?.obj()?;
    let d = svc.call("NewTask", &mut [0.into()])?.obj()?;
    let st = d.obj("Settings")?;
    for (k, b) in [
        ("Enabled", true),
        ("Hidden", true),
        ("AllowDemandStart", true),
        ("DisallowStartIfOnBatteries", false),
        ("StopIfGoingOnBatteries", false),
    ] {
        st.set(k, b)?
    }
    // Task Scheduler defaults to priority 7 (below normal). That also
    // demotes the app launched by this worker during a busy desktop logon.
    // 5 is the interactive, normal class. It does not change the run level.
    st.set("Priority", 5i32)?;
    st.set("ExecutionTimeLimit", "PT0S")?;
    let user = sid()?;
    let expiry = d.obj("Triggers")?.call("Create", &mut [1.into()])?.obj()?;
    expiry.set("Enabled", false)?;
    let utc = |seconds: u64| unsafe {
        let mut ft: FILETIME = zeroed();
        GetSystemTimeAsFileTime(&mut ft);
        let ticks =
            ((ft.dwHighDateTime as u64) << 32) + ft.dwLowDateTime as u64 + seconds * 10000000;
        let out = FILETIME {
            dwLowDateTime: ticks as u32,
            dwHighDateTime: (ticks >> 32) as u32,
        };
        let mut dt = zeroed();
        FileTimeToSystemTime(&out, &mut dt);
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
            dt.wYear, dt.wMonth, dt.wDay, dt.wHour, dt.wMinute, dt.wSecond
        )
    };
    expiry.set("StartBoundary", utc(0).as_str())?;
    expiry.set("EndBoundary", utc(120).as_str())?;
    st.set("DeleteExpiredTaskAfter", "PT0S")?;
    let principal = d.obj("Principal")?;
    principal.set("UserId", user.as_str())?;
    principal.set("LogonType", 3)?;
    principal.set("RunLevel", admin as i32)?;
    let act = d.obj("Actions")?.call("Create", &mut [0.into()])?.obj()?;
    act.set("Path", exe().to_str().context("invalid path")?)?;
    act.set(
        "Arguments",
        format!("--worker {mode} {name} {} {id}", pid()).as_str(),
    )?;
    let taskname = format!("DesktopTwin-SessionLaunch-{}", nonce());
    check()?;
    let registering = Instant::now();
    let reg = root
        .call(
            "RegisterTaskDefinition",
            &mut [
                taskname.as_str().into(),
                Var::dispatch(&d),
                2.into(),
                user.as_str().into(),
                Var::default(),
                3.into(),
                Var::default(),
            ],
        )?
        .obj()?;
    let registered = Instant::now();
    let mut task = Task::registered(root, taskname);
    check()?;
    let running = Instant::now();
    let run = reg
        .call(
            "RunEx",
            &mut [Var::default(), 4.into(), (id as i32).into(), Var::default()],
        )?
        .obj()?;
    let dispatched = Instant::now();
    let t = dispatched + ms(15000);
    let who = pipe.accept(Some(t))?;
    let arrived = Instant::now();
    let h = verify_peer(who, id)?;
    ensure!(sid_of(h.token()?.0)? == sid()?, "Worker account mismatch");
    let engine = run.get("EnginePID")?.int() as u32;
    ensure!(engine == who, "Task owner mismatch");
    let hello = pipe.recv(512, Some(t))?;
    task.finish(&hello, who, id, mode, admin)?;
    check()?;
    pipe.write(&[1], t)?;
    log(format!(
        "助手 {mode} · 准备 {} ms · 注册任务 {} ms · RunEx {} ms · 等待接入 {} ms · 验证与清理 {} ms · 总计 {} ms",
        (registering - start).as_millis(),
        (registered - registering).as_millis(),
        (dispatched - running).as_millis(),
        (arrived - dispatched).as_millis(),
        arrived.elapsed().as_millis(),
        start.elapsed().as_millis(),
    ));
    Ok(Peer {
        pipe,
        session: id,
        process: h,
    })
}
// A GUI session owns at most one ready, ordinary-token worker. Dropping the
// last handle closes its command pipe. Elevated launches stay one-shot.
#[derive(Clone)]
pub struct Ready(Arc<WorkerSlot<Peer>>);
impl Ready {
    pub fn starting() -> Self {
        Self(Arc::new(WorkerSlot::starting()))
    }
}
enum WorkerState<T> {
    Starting,
    Borrowed,
    Available(T),
    Failed,
}
struct WorkerSlot<T> {
    state: Mutex<WorkerState<T>>,
    changed: Condvar,
}
impl<T> WorkerSlot<T> {
    fn starting() -> Self {
        Self {
            state: Mutex::new(WorkerState::Starting),
            changed: Condvar::new(),
        }
    }
    fn publish(&self, worker: Option<T>) {
        let mut state = self.state.lock().unwrap();
        if matches!(*state, WorkerState::Starting) {
            *state = worker.map_or(WorkerState::Failed, WorkerState::Available);
            self.changed.notify_all();
        }
    }
    fn use_worker<R>(
        &self,
        active: &AtomicBool,
        timeout: Duration,
        live: impl FnOnce(&T) -> bool,
        submit: impl FnOnce(&mut T) -> Result<R>,
    ) -> Result<Option<R>> {
        let Some(mut worker) = self.take(active, timeout)? else {
            return Ok(None);
        };
        let mut loan = Loan {
            slot: self,
            returned: None,
        };
        if !live(&worker) {
            return Ok(None);
        }
        // An unconfirmed write may already have started a process. Propagate
        // the failure, never replay the command on a replacement worker.
        let result = submit(&mut worker)?;
        loan.returned = Some(worker);
        Ok(Some(result))
    }
    // Only a confirmed failure allows a one-shot fallback. A timeout does not
    // prove the scheduler stopped, and must not create a competing worker.
    fn take(&self, active: &AtomicBool, timeout: Duration) -> Result<Option<T>> {
        let end = Instant::now() + timeout;
        let mut state = self.state.lock().unwrap();
        loop {
            ensure!(active.load(Ordering::Acquire), "分身已改变");
            match *state {
                WorkerState::Failed => return Ok(None),
                WorkerState::Available(_) => {
                    if let WorkerState::Available(worker) =
                        std::mem::replace(&mut *state, WorkerState::Borrowed)
                    {
                        return Ok(Some(worker));
                    }
                }
                WorkerState::Starting | WorkerState::Borrowed => {}
            }
            let left = end.saturating_duration_since(Instant::now());
            ensure!(
                !left.is_zero(),
                "启动助手尚未就绪，本次未发送启动请求，请稍后重试。"
            );
            // Cancellation only sets the atomic, so periodically check it while waiting.
            state = self
                .changed
                .wait_timeout(state, left.min(ms(200)))
                .unwrap()
                .0;
        }
    }
}
struct Loan<'a, T> {
    slot: &'a WorkerSlot<T>,
    returned: Option<T>,
}
impl<T> Drop for Loan<'_, T> {
    fn drop(&mut self) {
        let mut state = self.slot.state.lock().unwrap();
        *state = self
            .returned
            .take()
            .map_or(WorkerState::Failed, WorkerState::Available);
        self.slot.changed.notify_all();
    }
}

enum Notifications {
    Negotiating(DesktopSource),
    Listening(DesktopSource),
    Ended,
}
impl Notifications {
    fn accept(
        &mut self,
        expected: u32,
        sender: u32,
        alive: bool,
        active: bool,
        current: Option<u32>,
    ) -> Result<()> {
        let Self::Negotiating(source) = std::mem::replace(self, Self::Ended) else {
            bail!("Unexpected notification handshake")
        };
        ensure!(
            expected == sender && alive && active && current == Some(source.session),
            "Notification worker changed"
        );
        *self = Self::Listening(source);
        Ok(())
    }
    fn next(&mut self, active: bool, current: Option<u32>) -> Option<DesktopSource> {
        match *self {
            Self::Listening(source) if active && Some(source.session) == current => Some(source),
            _ => {
                *self = Self::Ended;
                None
            }
        }
    }
}

pub fn prepare(source: DesktopSource, active: Arc<AtomicBool>, mail: Mail) -> Ready {
    let id = source.session;
    // Publish the pending slot before the first launch can race the worker.
    let slot = Ready::starting();
    let shared = slot.clone();
    thread::spawn(move || {
        let mut stream = Notifications::Negotiating(source);
        let result = (|| -> Result<(Peer, Pipe)> {
            let mut peer = launch(id, "ready", false, &active)?;
            let name = format!("DesktopTwin.Notify.{}", nonce());
            let mut notifications = Pipe::server(&name)?;
            let end = Instant::now() + ms(4000);
            peer.pipe.send(&json!({"events":name}), end)?;
            let sender = notifications.accept(Some(end))?;
            stream.accept(
                unsafe { GetProcessId(peer.process.0) },
                sender,
                peer.process.alive(),
                active.load(Ordering::Acquire),
                child()?,
            )?;
            Ok((peer, notifications))
        })();
        let (peer, mut notifications) = match result {
            Ok(pair) => pair,
            Err(e) => {
                shared.0.publish(None);
                if active.load(Ordering::Acquire) {
                    log(format!("普通启动助手未就绪，保留单次启动入口 {e:#}"));
                }
                return;
            }
        };
        shared.0.publish(Some(peer));
        // This thread must not keep the worker alive after the UI disconnects.
        drop(shared);
        while let Ok(hint) = notifications.recv(65536, None) {
            let Some(source) = stream.next(active.load(Ordering::Acquire), child().ok().flatten())
            else {
                break;
            };
            if hint["desktopOpen"] == true {
                if let Some(target) = crate::shell_click::validated(&hint) {
                    mail.post(Event::DesktopOpen(
                        source,
                        target.file,
                        target.args,
                        target.cwd,
                    ));
                }
                continue;
            }
            let file = hint["file"]
                .as_str()
                .filter(|p| crate::quick_open::executable_name(p))
                .map(str::to_owned);
            mail.post(Event::LaunchHint(source, file, hint["elevation"] == true));
        }
    });
    slot
}
pub enum Started {
    Process(u32, Option<Watch>),
    Focused(u32),
    Elevation(u32),
    Rejected(String),
}
#[derive(Default)]
pub struct LaunchOptions<'a> {
    pub watch: bool,
    pub reuse: bool,
    pub interactive: bool,
    pub cwd: Option<&'a str>,
    pub attached: Option<crate::control::AttachedLaunch>,
}
impl LaunchOptions<'_> {
    fn connected(&self, id: u32, active: &AtomicBool) -> Result<bool> {
        let current = child()?;
        let connected = match &self.attached {
            Some(ticket) => ticket.valid(id, |session| {
                crate::control::attached_live(active, session, current, session_active)
            }),
            None => current == Some(id) && active.load(Ordering::Acquire),
        };
        Ok(connected)
    }
}
pub fn dispatch(
    id: u32,
    file: &str,
    args: &str,
    admin: bool,
    active: &AtomicBool,
    ready: Option<&Ready>,
    options: LaunchOptions<'_>,
) -> Result<Started> {
    crate::quick_open::check(file)?;
    ensure!(
        !args.contains('\0') && file.encode_utf16().count() + args.encode_utf16().count() < 32765,
        "启动参数过长"
    );
    ensure!(options.connected(id, active)?, "分身已改变");
    crate::game_status::check_existing(id, file, admin)?;
    if !admin
        && let Some(slot) = ready
        && let Some(result) = slot.0.use_worker(
            active,
            ms(8000),
            |peer| peer.session == id && peer.process.alive(),
            |peer| submit(peer, id, file, args, active, &options),
        )?
    {
        return Ok(result);
    }
    let mut p = launch(id, "launch", admin, active)?;
    submit(&mut p, id, file, args, active, &options)
}
// A window only identifies the executable, not a shortcut's workspace.
fn reusable(file: &str, args: &str, cwd: Option<&str>) -> bool {
    args.is_empty()
        && cwd.is_none_or(|dir| {
            Path::new(file)
                .parent()
                .and_then(Path::to_str)
                .is_some_and(|parent| parent.eq_ignore_ascii_case(dir))
        })
}

fn submit(
    p: &mut Peer,
    id: u32,
    file: &str,
    args: &str,
    active: &AtomicBool,
    options: &LaunchOptions<'_>,
) -> Result<Started> {
    let end = Instant::now() + ms(14000);
    let watch = options
        .watch
        .then(|| Watch::new(unsafe { GetProcessId(p.process.0) }))
        .transpose()?;
    let reuse = options.reuse && reusable(file, args, options.cwd);
    let command = json!({"file":file,"args":args,"cwd":options.cwd,"reuse":reuse,
        "watch":watch.as_ref().map(|w| &w.name), "interactive":options.interactive});
    // Creating the watch pipe and querying WTS can outlast a cancellation.
    // A batch owns a separate flag. A single launch keeps the connection's.
    ensure!(options.connected(id, active)?, "分身已断开或已改变");
    p.pipe.send(&command, end)?;
    let msg = p.pipe.recv(16384, Some(end))?;
    Receipt::decode(&msg, reuse)?.confirm(
        watch,
        |target| Ok(session(target)? == id && options.connected(id, active)?),
        |target| {
            let proc = Handle::process(target)
                .context("程序已创建，无法确认进程信息。请先查看分身，避免重复启动。")?;
            let created = proc.creation()?;
            Ok((proc, created))
        },
        || p.pipe.write(&[1], end),
    )
}
#[cfg(feature = "bench")]
pub fn target(id: u32, file: &str, args: &str, admin: bool, active: &AtomicBool) -> Result<String> {
    match dispatch(
        id,
        file,
        args,
        admin,
        active,
        None,
        LaunchOptions::default(),
    )? {
        Started::Process(pid, _) | Started::Focused(pid) => Ok(format!("{file}   PID {pid}")),
        Started::Elevation(code) => bail!("Workload launch failed {code}"),
        Started::Rejected(reason) => bail!("{reason}"),
    }
}
type Observer = Box<dyn FnOnce() + Send>;
fn run_request(p: &mut Pipe, q: Json, parent: u32, watch: impl FnOnce(Observer)) -> Result<()> {
    let mut file = fstr(&q, "file");
    let interactive = q["interactive"] == true;
    let ticket = crate::launch_watch::begin(interactive);
    let result = (|| -> Result<Issued> {
        crate::quick_open::check(&file)?;
        let args = fstr(&q, "args");
        if q["reuse"] == true && args.is_empty() && (interactive || !elevated()) {
            let core = crate::hoyoplay::core_for(&file);
            if let Some((id, created, focused)) =
                crate::launch_window::existing(core.as_deref().unwrap_or(&file))?
            {
                // If activation was refused, watch the existing window's executable.
                // A fresh launch must still start the original bootstrapper.
                if let Some(core) = core {
                    file = core;
                }
                return Ok(Issued::Existing {
                    pid: id,
                    created,
                    focused,
                });
            }
        }
        let mut cmd = Command::new(&file);
        // Use the same priority as an ordinary interactive launch, even
        // when policy has lowered the scheduler worker's priority.
        cmd.creation_flags(NORMAL_PRIORITY_CLASS);
        let cwd = q["cwd"]
            .as_str()
            .map(Path::new)
            .unwrap_or(Path::new(&file).parent().context("invalid folder")?);
        ensure!(
            cwd.is_absolute() && cwd.is_dir(),
            "快捷方式的工作目录不可用"
        );
        cmd.current_dir(cwd);
        ensure!(!args.contains('\0'));
        if !args.is_empty() {
            cmd.raw_arg(args);
        }
        let proc = cmd.spawn()?;
        // Retain the actual child handle until receipt, even when a bootstrapper
        // immediately hands off to a game or another launcher and exits.
        use std::os::windows::io::AsRawHandle;
        let handle = std::mem::ManuallyDrop::new(Handle(proc.as_raw_handle()));
        let created = handle
            .creation()
            .context("程序已创建，无法确认启动时间。")?;
        Ok(Issued::Created {
            child: proc,
            created,
        })
    })();
    let t = Instant::now() + ms(3000);
    match result {
        Ok(issued) => {
            let Some((target, created)) = issued.send(p, t)? else {
                return Ok(());
            };
            if let Some(name) = q["watch"].as_str().map(str::to_owned) {
                let observe = move || {
                    let _ =
                        crate::launch_watch::observe(&name, parent, &file, target, created, ticket);
                };
                watch(Box::new(observe));
            }
        }
        Err(e) => {
            let code = if e.chain().count() == 1 {
                e.downcast_ref::<io::Error>()
                    .and_then(io::Error::raw_os_error)
            } else {
                None
            };
            p.send(&json!({"ok":false,"error":format!("{e:#}"),"code":code}), t)?;
        }
    }
    Ok(())
}
// Losing the command pipe revokes shell input immediately, even on error.
// Keep the process alive only for observations already accepted by the host.
fn while_ready(
    commands: impl FnOnce(&dyn Fn(Observer)) -> Result<()>,
    listen: impl FnOnce(HANDLE) + Send,
) -> Result<()> {
    struct Stop<'a>(&'a Handle);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            crate::launch_watch::retire();
            unsafe {
                SetEvent(self.0.0);
            }
        }
    }
    let stop = Handle::wrap(unsafe { CreateEventW(null(), 1, 0, null()) })?;
    // The scoped listener cannot outlive the handle. Signal it before
    // joining the observers so it no longer intercepts new desktop clicks.
    let wait = stop.0 as usize;
    thread::scope(|scope| {
        let _stop = Stop(&stop);
        scope.spawn(move || listen(wait as HANDLE));
        commands(&|watch| {
            scope.spawn(watch);
        })
    })
}

pub fn worker(args: &[String]) -> Result<()> {
    ensure!(args.len() == 5);
    let mode = &args[1];
    let name = &args[2];
    let parent: u32 = args[3].parse()?;
    let id: u32 = args[4].parse()?;
    ensure!(
        valid(name, "DesktopTwin.Worker.") && session(pid())? == id && session(parent)? != id,
        "wrong session"
    );
    let mut p = Pipe::open(name, parent)?;
    let t = Instant::now() + ms(16000);
    p.send(
        &json!({"session":id,"pid":pid(),"mode":mode,"admin":elevated()}),
        t,
    )?;
    let mut ack = [0];
    p.read(&mut ack, Some(t))?;
    ensure!(ack == [1]);
    match mode.as_str() {
        "launch" => {
            let q = p.recv(131072, Some(t))?;
            run_request(&mut p, q, parent, |observe| observe())
        }
        "ready" => {
            ensure!(!elevated());
            let cfg = p.recv(512, Some(t))?;
            let name = fstr(&cfg, "events");
            ensure!(valid(&name, "DesktopTwin.Notify."));
            let signals = Pipe::open(&name, parent)?;
            while_ready(
                |watch| {
                    while let Ok(q) = p.recv(131072, None) {
                        run_request(&mut p, q, parent, watch)?;
                    }
                    Ok(())
                },
                move |stop| {
                    if let Err(e) = crate::quick_open::observe(signals, id, stop) {
                        log(format!("启动提示不可用 {e:#}"))
                    }
                },
            )
        }
        "input" => crate::input::receiver(p, id),
        "agent" => {
            ensure!(!elevated());
            while let Ok(q) = p.recv(4096, None) {
                let res = crate::agent::action(&q);
                p.send(
                    &match res {
                        Ok(v) => json!({"ok":true,"result":v}),
                        Err(e) => json!({"ok":false,"error":e.to_string()}),
                    },
                    Instant::now() + ms(15000),
                )?
            }
            Ok(())
        }
        _ => bail!("unknown worker"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_an_accepted_exit_with_ack_one_reaches_the_owner() -> Result<()> {
        // Real private local pipe with a mock UI, no session or logoff calls.
        let name = format!("DesktopTwin.Control.{}", nonce());
        let mut pipe = Pipe::server(&name)?;
        let (send, rx) = mpsc::channel();
        let mail = Mail { hwnd: 0, send };
        let server = thread::spawn(move || -> Result<()> {
            let own = session(pid())?;
            for _ in 0..4 {
                let source = pipe.accept(Some(Instant::now() + ms(6000)))?;
                serve(&mut pipe, true, own, source, &mail);
                unsafe {
                    DisconnectNamedPipe(pipe.file.0);
                }
            }
            Ok(())
        });
        let client = thread::spawn(move || -> Result<()> {
            for (n, ack) in [Some(1), None, Some(0), Some(1)].into_iter().enumerate() {
                let limit = Instant::now() + ms(5000);
                let mut p = loop {
                    if let Ok(p) = Pipe::open(&name, pid()) {
                        break p;
                    }
                    ensure!(Instant::now() < limit, "test listener unavailable");
                    pause(5);
                };
                p.send(
                    &json!({"command":"exit","exitToken":format!("test{n}")}),
                    limit,
                )?;
                let msg = p.recv(4096, Some(limit))?;
                assert_eq!(msg["ok"], n != 0);
                if let Some(ack) = ack {
                    p.write(&[ack], limit)?;
                }
            }
            Ok(())
        });
        for n in 0..4 {
            let Event::Reply(q, tx, _) = rx.recv_timeout(ms(6000))? else {
                bail!("exit before confirmation")
            };
            assert_eq!(q["exittoken"], format!("test{n}"));
            tx.send(if n == 0 {
                Err("rejected".into())
            } else {
                Ok(json!({"accepted":true,"sessionId":11}))
            })
            .unwrap();
        }
        let Event::Exit(intent) = rx.recv_timeout(ms(6000))? else {
            bail!("expected exit")
        };
        assert_eq!(
            intent,
            ExitIntent {
                token: "test3".into(),
                session: Some(11),
                logoff: false
            }
        );
        client.join().unwrap()?;
        server.join().unwrap()?;
        assert!(rx.try_recv().is_err());
        Ok(())
    }

    #[test]
    fn attached_input_stops_when_the_owner_returns_to_watch_mode() -> Result<()> {
        let test_id = 0x8000_0000 | pid();
        assert!(!InputPermit::allowed(test_id));
        let permit = InputPermit::publish(test_id)?;
        assert!(InputPermit::allowed(test_id));
        assert!(InputPermit::allowed(test_id));
        let reader = Handle::wrap(unsafe {
            OpenEventW(
                SYNCHRONIZATION_SYNCHRONIZE,
                0,
                InputPermit::name(test_id).as_ptr(),
            )
        })?;
        drop(permit);
        assert!(!InputPermit::allowed(test_id));
        assert_eq!(unsafe { WaitForSingleObject(reader.0, 0) }, WAIT_TIMEOUT);
        Ok(())
    }
    #[test]
    fn watch_stops_listening_before_draining_the_accepted_observation() {
        for fail in [false, true] {
            let (stopped, wait) = mpsc::sync_channel(0);
            let (report, reports) = mpsc::channel();
            let result = while_ready(
                |observe| {
                    observe(Box::new(move || {
                        wait.recv_timeout(ms(5000)).expect("listener left active");
                        report.send(LaunchState::Visible).unwrap();
                    }));
                    ensure!(!fail, "pipe failed");
                    Ok(())
                },
                move |stop| {
                    assert_eq!(unsafe { WaitForSingleObject(stop, 5000) }, WAIT_OBJECT_0);
                    stopped.send(()).unwrap();
                },
            );
            assert_eq!(result.is_err(), fail);
            // A detached thread would be killed by process exit at this point.
            assert_eq!(reports.try_recv(), Ok(LaunchState::Visible));
        }
    }

    #[test]
    fn first_launch_waits_for_the_preparing_worker() -> Result<()> {
        let active = AtomicBool::new(true);
        let slot = Arc::new(WorkerSlot::starting());
        let preparing = slot.clone();
        let worker = thread::spawn(move || {
            pause(25);
            preparing.publish(Some(42));
        });
        let result = slot.use_worker(
            &active,
            ms(2000),
            |_| true,
            |worker| {
                assert!(matches!(*slot.state.lock().unwrap(), WorkerState::Borrowed));
                assert!(slot.take(&active, Duration::ZERO).is_err());
                Ok(*worker)
            },
        )?;
        worker.join().unwrap();
        assert_eq!(result, Some(42));
        assert_eq!(slot.take(&active, Duration::ZERO)?, Some(42));
        Ok(())
    }
    #[test]
    fn a_negative_reply_returns_the_worker_but_uncertain_delivery_is_never_replayed() -> Result<()>
    {
        let slot = WorkerSlot::starting();
        let active = AtomicBool::new(true);
        assert!(slot.take(&active, Duration::ZERO).is_err());
        assert!(matches!(*slot.state.lock().unwrap(), WorkerState::Starting));
        slot.publish(Some(9));
        let negative = slot.use_worker(&active, Duration::ZERO, |_| true, |_| Ok(false))?;
        assert_eq!(negative, Some(false));
        let mut sends = 0;
        let lost: Result<Option<()>> = slot.use_worker(
            &active,
            Duration::ZERO,
            |_| true,
            |_| {
                sends += 1;
                bail!("lost reply")
            },
        );
        assert!(lost.is_err());
        assert_eq!(sends, 1);
        slot.publish(Some(10));
        assert_eq!(slot.take(&active, Duration::ZERO)?, None);
        Ok(())
    }
    #[test]
    fn notification_failure_does_not_poison_a_published_command_worker() -> Result<()> {
        let source = DesktopSource {
            epoch: 3,
            revision: 9,
            session: 8,
        };
        let mut wrong = Notifications::Negotiating(source);
        assert!(wrong.accept(5, 6, true, true, Some(8)).is_err());
        assert!(wrong.next(true, Some(8)).is_none());
        for (active, id) in [(false, Some(8)), (true, None), (true, Some(9))] {
            let mut stream = Notifications::Negotiating(source);
            stream.accept(5, 5, true, true, Some(8))?;
            let slot = WorkerSlot::starting();
            slot.publish(Some(5));
            assert_eq!(stream.next(true, Some(8)), Some(source));
            assert_eq!(stream.next(active, id), None);
            assert_eq!(stream.next(true, Some(8)), None);
            assert_eq!(slot.take(&AtomicBool::new(true), Duration::ZERO)?, Some(5));
        }
        Ok(())
    }
    #[test]
    fn only_confirmed_worker_failure_allows_fallback() -> Result<()> {
        let active = AtomicBool::new(true);
        let slot = WorkerSlot::<u32>::starting();
        slot.publish(None);
        assert_eq!(slot.take(&active, Duration::ZERO)?, None);
        active.store(false, Ordering::Release);
        assert!(slot.take(&active, Duration::ZERO).is_err());
        Ok(())
    }
    #[test]
    fn timeout_does_not_cancel_or_duplicate_slow_worker() -> Result<()> {
        let active = AtomicBool::new(true);
        let slot = WorkerSlot::starting();
        assert!(slot.take(&active, ms(20)).is_err());
        slot.publish(Some(7));
        assert_eq!(slot.take(&active, Duration::ZERO)?, Some(7));
        Ok(())
    }
    #[test]
    fn reuse_respects_shortcut_working_directory_and_arguments() {
        let exe = r"C:\Tools\app.exe";
        assert!(reusable(exe, "", None));
        assert!(reusable(exe, "", Some(r"c:\TOOLS")));
        assert!(!reusable(exe, "--open", None));
        for dir in [r"C:\Workspace A", r"C:\Workspace B", ""] {
            assert!(!reusable(exe, "", Some(dir)));
        }
    }
    #[test]
    fn names() {
        assert!(valid(
            &format!("DesktopTwin.Control.{}", nonce()),
            "DesktopTwin.Control."
        ));
        for s in ["..", "DesktopTwin.Control.b", "DesktopTwin.Input.1234"] {
            assert!(!valid(s, "DesktopTwin.Control."))
        }
    }
    #[test]
    fn real_pipe() {
        let name = nonce();
        let mut p = Pipe::server(&name).unwrap();
        let t = Instant::now() + ms(1500);
        let j = thread::spawn(move || {
            let mut client = Pipe::open(&name, pid()).unwrap();
            client.send(&json!({"x":42}), t).unwrap();
            let mut r = [0];
            client.read(&mut r, Some(t)).unwrap();
            assert_eq!(r, [4]);
        });
        assert_eq!(p.accept(Some(t)).unwrap(), pid());
        assert_eq!(p.recv(4096, Some(t)).unwrap()["x"], 42);
        p.write(&[4], t).unwrap();
        j.join().unwrap()
    }
    #[test]
    #[ignore = "Fixture for a launcher that takes a long time to show its UI"]
    fn slow_application() {
        if std::env::args().any(|s| s == "--exact") {
            thread::sleep(ms(3000))
        }
    }
    #[test]
    #[ignore = "Runs a real local process on a Windows runner"]
    fn process_receipt_precedes_window_and_worker_handles_multiple_requests() -> Result<()> {
        let name = nonce();
        let mut server = Pipe::server(&name)?;
        let end = Instant::now() + ms(15000);
        let j = thread::spawn(move || -> Result<()> {
            let mut client = Pipe::open(&name, pid())?;
            for _ in 0..3 {
                let q = client.recv(32768, Some(end))?;
                run_request(&mut client, q, pid(), |_| panic!("no watch requested"))?;
            }
            let q = client.recv(32768, Some(end))?;
            // An ordinary same-session window can be reused even if Windows
            // declines to bring it to the front on the isolated desktop.
            let h = unsafe {
                CreateWindowExW(
                    0,
                    w("STATIC").as_ptr(),
                    null(),
                    WS_POPUP | WS_VISIBLE,
                    0,
                    0,
                    60,
                    40,
                    null_mut(),
                    null_mut(),
                    GetModuleHandleW(null()),
                    null(),
                )
            };
            ensure!(!h.is_null());
            let result = run_request(&mut client, q, pid(), |_| panic!("no watch requested"));
            unsafe {
                DestroyWindow(h);
            }
            result
        });
        assert_eq!(server.accept(Some(end))?, pid());
        let file = exe()
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_owned();
        let mut children = Vec::new();
        for _ in 0..3 {
            let started = Instant::now();
            server.send(
                &json!({"file":file,"args":"--exact bridge::tests::slow_application --ignored"}),
                end,
            )?;
            let msg = server.recv(4096, Some(end))?;
            assert_eq!(msg["ok"], true, "{msg}");
            assert_eq!(msg["reused"], false);
            let target = msg["pid"].as_u64().unwrap() as u32;
            let h = Handle::process(target)?;
            assert_eq!(h.creation()?, msg["created"].as_u64().unwrap());
            assert_eq!(unsafe { GetPriorityClass(h.0) }, NORMAL_PRIORITY_CLASS);
            assert!(h.alive());
            server.write(&[1], end)?;
            println!(
                "Launcher process confirmed in {:.2} ms without waiting for its UI",
                started.elapsed().as_secs_f64() * 1000.
            );
            children.push(h);
        }
        // An invalid working directory makes a failed reuse attempt safe:
        // the test runner must never start another copy without arguments.
        server.send(
            &json!({"file":file,"args":"","cwd":"","reuse":true,"interactive":true}),
            end,
        )?;
        let msg = server.recv(4096, Some(end))?;
        assert_eq!(msg["ok"], true, "{msg}");
        assert_eq!(msg["reused"], true);
        assert_eq!(msg["pid"], pid());
        if msg["focused"] != true {
            server.write(&[1], end)?;
        }
        j.join().unwrap()?;
        for h in children {
            assert_eq!(unsafe { WaitForSingleObject(h.0, 6000) }, WAIT_OBJECT_0)
        }
        Ok(())
    }
    #[test]
    fn timeout() {
        let mut p = Pipe::server(&nonce()).unwrap();
        assert!(p.accept(Some(Instant::now() + ms(30))).is_err())
    }
}
