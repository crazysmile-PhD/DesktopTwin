use crate::{com::*, common::*};
use std::sync::mpsc;
use windows_sys::Win32::System::Time::FileTimeToSystemTime;
use windows_sys::Win32::{
    Security::{Authorization::*, *},
    Storage::FileSystem::*,
    System::{IO::*, Pipes::*},
};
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
            let deadline = Instant::now() + ms(if agent { 25000 } else { 5000 });
            let mut exit = None;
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
                let closing = agent && q["command"] == "exit";
                let token = closing.then(|| fstr(&q, "exittoken"));
                mail.post(Event::Reply(q, tx, deadline));
                let value = rx
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))?
                    .map_err(|e| anyhow!(e))?;
                if let Some(token) = token {
                    exit = Some((token, value["sessionId"].as_u64().map(|x| x as u32)))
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
                && ack == [1]
            {
                if let Some((tok, s)) = exit {
                    mail.post(Event::Exit(tok, s));
                }
            }
            unsafe {
                DisconnectNamedPipe(p.file.0);
            }
        }
    });
    Ok(())
}

// A temporary interactive-token task starts only this executable. Send the requested
// target after obtaining its exact process, checking the session and removing the task.
struct Task {
    folder: Obj,
    name: String,
}
impl Task {
    fn remove(&mut self) -> Result<()> {
        if !self.name.is_empty() {
            self.folder
                .call("DeleteTask", &mut [self.name.as_str().into(), 0.into()])?;
            self.name.clear()
        }
        Ok(())
    }
}
impl Drop for Task {
    fn drop(&mut self) {
        for _ in 0..3 {
            if self.remove().is_ok() {
                break;
            }
            pause(100)
        }
    }
}
pub struct Peer {
    pub pipe: Pipe,
    pub session: u32,
    pub process: Handle,
}
pub fn launch(id: u32, mode: &str, admin: bool, active: &AtomicBool) -> Result<Peer> {
    let _in_flight = InFlight::start();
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
    let mut task = Task {
        folder: root,
        name: taskname,
    };
    check()?;
    let run = reg
        .call(
            "RunEx",
            &mut [Var::default(), 4.into(), (id as i32).into(), Var::default()],
        )?
        .obj()?;
    let t = Instant::now() + ms(15000);
    let who = pipe.accept(Some(t))?;
    let h = verify_peer(who, id)?;
    ensure!(sid_of(h.token()?.0)? == sid()?, "Worker account mismatch");
    let engine = run.get("EnginePID")?.int() as u32;
    ensure!(engine == who, "Task owner mismatch");
    let hello = pipe.recv(512, Some(t))?;
    ensure!(
        hello["pid"] == who && hello["session"] == id && hello["mode"] == mode,
        "Worker mismatch"
    );
    ensure!(
        admin || hello["admin"] == false,
        "Windows 未能以普通权限启动，已取消"
    );
    let registered_name = task.name.clone();
    task.remove()?;
    ensure!(
        task.folder
            .call("GetTask", &mut [registered_name.as_str().into()])
            .is_err(),
        "Temporary task remains registered"
    );
    check()?;
    pipe.write(&[1], t)?;
    Ok(Peer {
        pipe,
        session: id,
        process: h,
    })
}
pub fn target(id: u32, file: &str, args: &str, admin: bool, active: &AtomicBool) -> Result<String> {
    let path = Path::new(file);
    ensure!(
        path.is_absolute()
            && path.is_file()
            && file.to_ascii_lowercase().ends_with(".exe")
            && !file.starts_with(r"\\")
            && !args.contains('\0'),
        "请选择本地 .exe"
    );
    let mut peer = launch(id, "launch", admin, active)?;
    ensure!(active.load(Ordering::Acquire) && child()? == Some(id));
    let end = Instant::now() + ms(14000);
    peer.pipe.send(&json!({"file":file,"args":args}), end)?;
    let msg = peer.pipe.recv(16384, Some(end))?;
    ensure!(msg["ok"] == true, "{}", fstr(&msg, "error"));
    let obj = Handle::process(number(&msg, "pid", 0) as u32)?;
    ensure!(
        msg["created"] == obj.creation()?
            && session(number(&msg, "pid", 0) as u32)? == id
            && child()? == Some(id)
            && obj.alive(),
        "启动回执不匹配"
    );
    peer.pipe.write(&[1], end)?;
    Ok(format!("{}   PID {}", file, msg["pid"]))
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
            let r = (|| -> Result<Json> {
                let file = PathBuf::from(fstr(&q, "file"));
                ensure!(
                    file.is_absolute()
                        && file.is_file()
                        && file
                            .to_string_lossy()
                            .to_ascii_lowercase()
                            .ends_with(".exe")
                        && !file.to_string_lossy().starts_with(r"\\")
                );
                let mut cmd = Command::new(&file);
                cmd.current_dir(file.parent().context("invalid folder")?);
                let args = fstr(&q, "args");
                if !args.is_empty() {
                    cmd.raw_arg(args);
                }
                let mut proc = cmd.spawn()?;
                let h = Handle::process(proc.id())?;
                let start = Instant::now();
                while start.elapsed() < ms(9000) {
                    ensure!(proc.try_wait()?.is_none(), "目标程序已经退出");
                    if !crate::agent::top_window(proc.id()).is_null() {
                        break;
                    }
                    pause(80)
                }
                ensure!(
                    !crate::agent::top_window(proc.id()).is_null(),
                    "进程已启动，未确认窗口"
                );
                Ok(json!({"ok":true,"pid":proc.id(),"created":h.creation()?}))
            })();
            p.send(
                &r.unwrap_or_else(|e| json!({"ok":false,"error":format!("{e:#}")})),
                Instant::now() + ms(2000),
            )?;
            let _ = p.read(&mut ack, Some(Instant::now() + ms(1500)));
            Ok(())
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

static RUNNING: AtomicU64 = AtomicU64::new(0);
struct InFlight;
impl InFlight {
    fn start() -> Self {
        RUNNING.fetch_add(1, Ordering::SeqCst);
        Self
    }
}
impl Drop for InFlight {
    fn drop(&mut self) {
        RUNNING.fetch_sub(1, Ordering::SeqCst);
    }
}
pub fn await_task_cleanup() {
    let start = Instant::now();
    while RUNNING.load(Ordering::SeqCst) != 0 && start.elapsed() < ms(18000) {
        pause(25)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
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
    fn timeout() {
        let mut p = Pipe::server(&nonce()).unwrap();
        assert!(p.accept(Some(Instant::now() + ms(30))).is_err())
    }
}
