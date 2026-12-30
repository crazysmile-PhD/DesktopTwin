use crate::{
    com::{Apartment, Obj},
    common::*,
};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::{BufRead, BufReader},
};
use windows_sys::Win32::System::{Diagnostics::ToolHelp::*, ProcessStatus::*};
const PRESENTMON_SHA256: [u8; 32] = {
    const fn digit(c: u8) -> u8 {
        (c as char)
            .to_digit(16)
            .expect("invalid PresentMon SHA-256 digit") as u8
    }
    let hex = include_str!("../assets/PresentMon.sha256")
        .trim_ascii()
        .as_bytes();
    assert!(
        hex.len() == 64,
        "expected 64 hex digits in assets/PresentMon.sha256"
    );
    let mut hash = [0; 32];
    let mut i = 0;
    while i < hash.len() {
        hash[i] = (digit(hex[2 * i]) << 4) | digit(hex[2 * i + 1]);
        i += 1;
    }
    hash
};
const NAMES: [&str; 6] = [
    "Input Frames/Second",
    "Output Frames/Second",
    "Average Encoding Time",
    "Frames Skipped/Second - Insufficient Server Resources",
    "Frames Skipped/Second - Insufficient Client Resources",
    "Frames Skipped/Second - Insufficient Network Resources",
];
const KEYS: [&str; 6] = [
    "inputFps",
    "outputFps",
    "encodeMs",
    "serverSkippedPerSecond",
    "clientSkippedPerSecond",
    "networkSkippedPerSecond",
];
struct Query(PDH_HQUERY);
impl Drop for Query {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.0);
        }
    }
}
fn success(e: u32) -> Result<()> {
    ensure!(e == 0, "RemoteFX Graphics unavailable (0x{e:08X})");
    Ok(())
}
enum Instance {
    Unbound(u32),
    Bound { session: u32, name: String },
    Invalid,
}
impl Instance {
    fn bind(&mut self, name: String) -> Result<()> {
        match self {
            Self::Unbound(session) if !name.is_empty() && !name.eq_ignore_ascii_case("_Total") => {
                *self = Self::Bound {
                    session: *session,
                    name,
                };
                Ok(())
            }
            Self::Bound { name: bound, .. } if *bound == name => Ok(()),
            _ => {
                *self = Self::Invalid;
                bail!("RemoteFX instance changed")
            }
        }
    }
    fn read_in_session<T>(
        &mut self,
        mut current: impl FnMut() -> Result<Option<u32>>,
        read: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        // PDH and per-process sampling can block across a session change.
        ensure!(self.check(current()?), "Child session changed");
        let sample = read(self)?;
        ensure!(self.check(current()?), "Child session changed");
        Ok(sample)
    }
    fn check(&mut self, current: Option<u32>) -> bool {
        if matches!(self,Self::Bound{session,..} if Some(*session)==current) {
            return true;
        }
        *self = Self::Invalid;
        false
    }
}
struct SampleClock {
    origin: i64,
    last: i64,
    hz: i64,
}
impl SampleClock {
    fn new(origin: i64, hz: i64) -> Self {
        Self {
            origin,
            last: origin,
            hz,
        }
    }
    fn wait(&self, index: u32, now: i64) -> Duration {
        let ticks = self.origin + self.hz * i64::from(index) - now;
        Duration::from_secs_f64(ticks.max(0) as f64 / self.hz as f64)
    }
    fn advance(&mut self, end: i64) -> Result<i64> {
        let duration = (end - self.last) as f64 / self.hz as f64;
        ensure!((0.5..=1.5).contains(&duration), "Sampling paused");
        Ok(std::mem::replace(&mut self.last, end))
    }
}
fn read_one(c: PDH_HCOUNTER, raw: bool, instance: &mut Instance) -> Result<f64> {
    unsafe {
        let mut sz = 0;
        let mut n = 0;
        let read = |s: &mut u32, n: &mut u32, p: *mut u64| {
            if raw {
                PdhGetRawCounterArrayW(c, s, n, p.cast())
            } else {
                PdhGetFormattedCounterArrayW(c, 0x8200, s, n, p.cast())
            }
        };
        ensure!(
            read(&mut sz, &mut n, null_mut()) == 0x800007d2 && (24..=1048576).contains(&sz),
            "No RemoteFX sample"
        );
        let mut buf = vec![0u64; (sz as usize).div_ceil(8)];
        success(read(&mut sz, &mut n, buf.as_mut_ptr()))?;
        ensure!(n == 1, "Ambiguous RemoteFX counters");
        let item = &*buf.as_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
        let ptr = item.szName;
        let end = buf.as_ptr() as usize + buf.len() * 8;
        ensure!((buf.as_ptr() as usize..end).contains(&(ptr as usize)));
        let name = un(std::slice::from_raw_parts(ptr, (end - ptr as usize) / 2));
        instance.bind(name)?;
        if raw {
            return Ok(0.);
        }
        let val = item.FmtValue.Anonymous.doubleValue;
        ensure!(
            item.FmtValue.CStatus <= 1 && val.is_finite() && val >= 0.,
            "Invalid PDH data"
        );
        Ok(val)
    }
}
struct Sample {
    start: i64,
    end: i64,
    utc: String,
    values: [f64; 6],
    extra: String,
}
impl Sample {
    fn duration(&self) -> f64 {
        (self.end - self.start) as f64 / freq() as f64
    }
}
fn measure(id: u32, seconds: u32, mut extra: impl FnMut() -> String) -> Result<Vec<Sample>> {
    unsafe {
        ensure!(child()? == Some(id), "Session changed");
        let mut h = null_mut();
        success(PdhOpenQueryW(null(), 0, &mut h))?;
        let q = Query(h);
        let mut counters = [null_mut(); 6];
        for (i, k) in NAMES.iter().enumerate() {
            success(PdhAddEnglishCounterW(
                q.0,
                w(format!(r"\RemoteFX Graphics(*)\{k}")).as_ptr(),
                0,
                &mut counters[i],
            ))?
        }
        success(PdhCollectQueryData(h))?;
        let mut clock = SampleClock::new(qpc(), freq());
        let mut inst = Instance::Unbound(id);
        read_one(counters[0], true, &mut inst)?;
        let mut rows = Vec::with_capacity(seconds as usize);
        for idx in 1..=seconds {
            let wait = clock.wait(idx, qpc());
            if !wait.is_zero() {
                thread::sleep(wait)
            }
            let row = inst.read_in_session(child, |instance| {
                success(PdhCollectQueryData(h))?;
                let end = qpc();
                let mut row = Sample {
                    start: clock.advance(end)?,
                    end,
                    values: [0.; 6],
                    utc: stamp(true),
                    extra: String::new(),
                };
                for (i, c) in counters.iter().enumerate() {
                    row.values[i] = read_one(*c, false, instance)?
                }
                row.extra = extra();
                Ok(row)
            })?;
            rows.push(row);
        }
        Ok(rows)
    }
}
fn summary(id: u32, rows: &[Sample]) -> Json {
    let dur: f64 = rows.iter().map(Sample::duration).sum();
    let mut r = json!({"sessionId":id,"sampleCount":rows.len(),"elapsedSeconds":dur});
    for (i, k) in KEYS.iter().enumerate() {
        r[*k] = json!(rows.iter().map(|x| x.values[i] * x.duration()).sum::<f64>() / dur)
    }
    r
}
pub fn one(id: u32) -> Result<Json> {
    Ok(summary(id, &measure(id, 1, String::new)?))
}
// Reuse one query while visible. Only the two RDP counters are read here.
// No polling the foreground process, no game hooks and no files on disk.
struct Stream {
    query: Query,
    counters: [PDH_HCOUNTER; 2],
    instance: Instance,
}
impl Stream {
    fn new(id: u32) -> Result<Self> {
        unsafe {
            let mut h = null_mut();
            success(PdhOpenQueryW(null(), 0, &mut h))?;
            let query = Query(h);
            let mut counters = [null_mut(); 2];
            for (i, c) in counters.iter_mut().enumerate() {
                success(PdhAddEnglishCounterW(
                    h,
                    w(format!(r"\RemoteFX Graphics(*)\{}", NAMES[i])).as_ptr(),
                    0,
                    c,
                ))?;
            }
            success(PdhCollectQueryData(h))?;
            let mut instance = Instance::Unbound(id);
            read_one(counters[0], true, &mut instance)?;
            Ok(Self {
                query,
                counters,
                instance,
            })
        }
    }
    fn sample(&mut self) -> Result<(f64, f64)> {
        self.instance.read_in_session(child, |instance| {
            unsafe { success(PdhCollectQueryData(self.query.0))? }
            Ok((
                read_one(self.counters[0], false, instance)?,
                read_one(self.counters[1], false, instance)?,
            ))
        })
    }
}
pub fn live_console() -> Result<()> {
    let id = child()?.context("No active child desktop")?;
    let mut s = Stream::new(id)?;
    println!(
        "DesktopTwin   |   Session {id}   |   Remote desktop updates per second   |   Ctrl+C to stop"
    );
    loop {
        thread::sleep(ms(1000));
        let (input, output) = s.sample()?;
        let time = stamp(false);
        writeln!(
            io::stdout(),
            "{}   RDP output  {output:6.1} FPS   |   input  {input:6.1} FPS",
            &time[11..19]
        )?;
    }
}
#[derive(Default)]
pub struct History {
    serial: u64,
    sampling: Sampling,
}
#[derive(Default)]
enum Sampling {
    #[default]
    Stopped,
    Running {
        _stop: std::sync::mpsc::Sender<()>,
        reading: Reading,
    },
}
enum Reading {
    Waiting,
    Samples(std::collections::VecDeque<(f64, f64)>),
    Retrying(String),
}
impl History {
    pub fn reset(&mut self) {
        self.serial = self.serial.wrapping_add(1);
        self.sampling = Sampling::Stopped;
    }
    fn subscribe(&mut self) -> (u64, std::sync::mpsc::Receiver<()>) {
        self.reset();
        let (sender, stop) = std::sync::mpsc::channel();
        self.sampling = Sampling::Running {
            _stop: sender,
            reading: Reading::Waiting,
        };
        (self.serial, stop)
    }
    pub fn start(&mut self, id: u32, m: Mail) {
        let (serial, stop) = self.subscribe();
        thread::spawn(move || {
            use std::sync::mpsc::RecvTimeoutError::Timeout;
            // Dropping the sender cancels waits immediately on close/reconnect.
            loop {
                let reading = (|| -> Result<()> {
                    let mut query = Stream::new(id)?;
                    while let Err(Timeout) = stop.recv_timeout(ms(1000)) {
                        let v = query.sample()?;
                        m.post(Event::Rate(serial, Ok(v)));
                    }
                    Ok(())
                })();
                let Err(e) = reading else { break };
                m.post(Event::Rate(serial, Err(e.to_string())));
                if !matches!(stop.recv_timeout(ms(3000)), Err(Timeout)) {
                    break;
                }
            }
        });
    }
    pub fn accept(
        &mut self,
        serial: u64,
        sample: std::result::Result<(f64, f64), String>,
    ) -> Option<String> {
        if serial != self.serial {
            return None;
        }
        let Sampling::Running { reading, .. } = &mut self.sampling else {
            return None;
        };
        Some(match sample {
            Ok(v) => {
                if let Reading::Samples(values) = reading {
                    if values.len() >= 10 {
                        values.pop_front();
                    }
                    values.push_back(v);
                } else {
                    *reading = Reading::Samples([v].into());
                }
                format!("RDP {:.1} FPS", v.1)
            }
            Err(e) => {
                *reading = Reading::Retrying(e);
                "RDP — FPS".into()
            }
        })
    }
    pub fn detail(&self) -> String {
        let values = match &self.sampling {
            Sampling::Running {
                reading: Reading::Samples(values),
                ..
            } => values,
            Sampling::Running {
                reading: Reading::Retrying(s),
                ..
            } => {
                return format!(
                    "目前无法读取分身帧率，将自动重试。\n{s}\n\n请确认分身已登录并且只有一个可用的 RemoteFX Graphics 实例。"
                );
            }

            _ => return "正在等待第一秒的画面数据…".into(),
        };
        let Some(&(input, output)) = values.back() else {
            return "正在等待第一秒的画面数据…".into();
        };
        let count = values.len();
        let mean = values.iter().map(|v| v.1).sum::<f64>() / count as f64;
        let peak = values.iter().map(|v| v.1).fold(0f64, f64::max);
        format!(
            "分身输出   {output:.1} FPS\n分身输入   {input:.1} FPS\n\n最近 {count} 次采样   平均 {mean:.1} FPS    峰值 {peak:.1} FPS\n\n每秒更新一次。这里测量的是 RDP 传输的画面。静止时数值可能降低。游戏自身的帧率可用独立记录器查看。"
        )
    }
}
pub fn processes(id: u32) -> Result<BTreeMap<u32, String>> {
    unsafe {
        let snap = Handle::wrap(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0))?;
        let mut e = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as _,
            ..Default::default()
        };
        let mut m = BTreeMap::new();
        yes(Process32FirstW(snap.0, &mut e))?;
        loop {
            if session(e.th32ProcessID).ok() == Some(id) {
                let name = un(&e.szExeFile);
                m.insert(e.th32ProcessID, stem(&name).to_owned());
            }
            if Process32NextW(snap.0, &mut e) == 0 {
                break;
            }
        }
        Ok(m)
    }
}
fn stem(name: &str) -> &str {
    if name.to_ascii_lowercase().ends_with(".exe") {
        &name[..name.len() - 4]
    } else {
        name
    }
}
fn working(id: u32, process: &str) -> String {
    let mut pids = vec![];
    let mut mem = vec![];
    for (pid, name) in processes(id).unwrap_or_default() {
        if !name.eq_ignore_ascii_case(process) {
            continue;
        }
        unsafe {
            if let Ok(h) = Handle::wrap(OpenProcess(
                PROCESS_QUERY_INFORMATION | PROCESS_VM_READ,
                0,
                pid,
            )) {
                let mut counters: PROCESS_MEMORY_COUNTERS = zeroed();
                if K32GetProcessMemoryInfo(
                    h.0,
                    &mut counters,
                    size_of::<PROCESS_MEMORY_COUNTERS>() as _,
                ) != 0
                {
                    pids.push(pid.to_string());
                    mem.push(counters.WorkingSetSize.to_string())
                }
            }
        }
    }
    format!(",{},{}", pids.join("|"), mem.join("|"))
}
fn wmi(pid: u32, id: u32, name: &str) -> Result<String> {
    let _apt = Apartment::new()?;
    let loc = Obj::create("WbemScripting.SWbemLocator")?;
    let svc = loc
        .call("ConnectServer", &mut [".".into(), r"root\cimv2".into()])?
        .obj()?;
    let proc = svc
        .call(
            "Get",
            &mut [format!("Win32_Process.Handle=\"{pid}\"").as_str().into()],
        )?
        .obj()?;
    let fields = proc.obj("Properties_")?;
    let prop = |key: &str| fields.call("Item", &mut [key.into()])?.obj()?.get("Value");
    ensure!(
        prop("SessionId")?.int() as u32 == id
            && stem(&prop("Name")?.text()).eq_ignore_ascii_case(name)
    );
    let s = prop("CreationDate")?.text();
    ensure!(s.len() >= 14);
    Ok(s)
}
#[derive(Default)]
enum Schema {
    #[default]
    AwaitHeader,
    Rows {
        width: usize,
        process: usize,
        chain: usize,
        time: usize,
        kind: usize,
    },
}
#[derive(Default)]
struct Frames {
    schema: Schema,
    items: Vec<(i64, u64)>,
}
impl Frames {
    fn ingest(&mut self, ln: &str, pid: u32) -> Result<()> {
        if ln.trim().is_empty() {
            return Ok(());
        }
        let v = ln.split(',').collect::<Vec<_>>();
        match self.schema {
            Schema::AwaitHeader => {
                let col = |name: &str| -> Result<usize> {
                    let mut matches = v.iter().enumerate().filter(|(_, x)| **x == name);
                    let (index, _) = matches.next().context("invalidTrace")?;
                    ensure!(matches.next().is_none(), "invalidTrace");
                    Ok(index)
                };
                ensure!(col("Application")? == 0, "invalidTrace");
                self.schema = Schema::Rows {
                    width: v.len(),
                    process: col("ProcessID")?,
                    chain: col("SwapChainAddress")?,
                    time: col("TimeInQPC")?,
                    kind: col("FrameType")?,
                };
            }
            Schema::Rows {
                width,
                process,
                chain,
                time,
                kind,
            } => {
                // The executable name can contain commas. Columns after it
                // are indexed from the right-hand side of the record.
                let extra = v.len().checked_sub(width).context("invalidTrace")?;
                if v[extra + process].parse::<u32>()? != pid || v[extra + kind] != "Application" {
                    return Ok(());
                }
                let stamp = v[extra + time].parse::<i64>()?;
                let address = v[extra + chain];
                ensure!(stamp > 0 && address.to_ascii_lowercase().starts_with("0x"));
                let id = u64::from_str_radix(&address[2..], 16)?;
                ensure!(self.items.len() < 4_194_304, "traceOverflow");
                self.items.push((stamp, id));
            }
        }
        Ok(())
    }
    fn complete(&self) -> bool {
        matches!(self.schema, Schema::Rows { .. })
    }
    fn counts(&mut self, rows: &[Sample]) -> Vec<usize> {
        self.items.sort_unstable();
        self.items.dedup();
        let mut idx = 0;
        let mut out = vec![];
        for r in rows {
            let mut counter = HashMap::<u64, usize>::new();
            while idx < self.items.len() && self.items[idx].0 < r.end {
                let (t, c) = self.items[idx];
                if t >= r.start {
                    *counter.entry(c).or_default() += 1
                }
                idx += 1
            }
            out.push(counter.values().max().copied().unwrap_or(0))
        }
        out
    }
}
#[derive(Debug, Default, Eq, PartialEq)]
enum Trace {
    #[default]
    Intact,
    Lost,
}
impl Trace {
    fn observe(&mut self, line: &str) {
        if [
            "ETW buffers were lost",
            "ETW events were lost",
            "overflowed present events",
        ]
        .iter()
        .any(|m| line.contains(m))
        {
            *self = Self::Lost;
        }
    }
}
fn trace_lost(input: impl BufRead) -> io::Result<bool> {
    let mut trace = Trace::default();
    for line in input.split(b'\n') {
        trace.observe(&String::from_utf8_lossy(&line?));
    }
    Ok(trace == Trace::Lost)
}

enum Identity {
    Handle(Handle),
    Created(String),
}
#[derive(Debug, Default, Eq, PartialEq)]
enum Validity {
    #[default]
    Consistent,
    Changed,
}
impl Validity {
    fn observe(&mut self, same: bool) {
        if !same {
            *self = Self::Changed
        }
    }
}
#[derive(Debug, Eq, PartialEq)]
enum Collection {
    Waiting,
    Ready,
    Failed,
    Timeout,
}
impl Collection {
    fn poll(exit: Option<bool>, elapsed: Duration) -> Self {
        match exit {
            Some(true) => Self::Ready,
            Some(false) => Self::Failed,
            None if elapsed >= ms(10000) => Self::Timeout,
            None => Self::Waiting,
        }
    }
}
struct Collector {
    task: std::process::Child,
    tool: PathBuf,
    session: String,
    readers: Option<Readers>,
}
impl Collector {
    fn wait(&mut self) -> Result<()> {
        let start = Instant::now();
        loop {
            let exit = self.task.try_wait()?.map(|s| s.success());
            match Collection::poll(exit, start.elapsed()) {
                Collection::Ready => return Ok(()),
                Collection::Failed => bail!("PresentMon failed"),
                Collection::Timeout => bail!("PresentMon timeout"),
                Collection::Waiting => pause(40),
            }
        }
    }
}
struct Readers {
    frames: thread::JoinHandle<Result<Frames>>,
    loss: thread::JoinHandle<io::Result<bool>>,
}
impl Readers {
    fn join(self, timeout: u32) -> Result<Frames> {
        use std::os::windows::io::AsRawHandle;
        // A successful process exit does not guarantee both pipes hit EOF.
        // Wait for both with one budget, retaining ownership of the handles.
        let handles = [self.frames.as_raw_handle(), self.loss.as_raw_handle()];
        let status = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 1, timeout) };
        ensure!(status == WAIT_OBJECT_0, "traceUnavailable");
        let frames = self.frames.join();
        let loss = self.loss.join();
        let trace = frames.map_err(|_| anyhow!("trace reader"))??;
        ensure!(
            !loss.map_err(|_| anyhow!("traceUnavailable"))??,
            "traceLost"
        );
        ensure!(trace.complete(), "missingTrace");
        Ok(trace)
    }
    fn finish(self, rows: &[Sample]) -> Result<Vec<usize>> {
        Ok(self.join(10_000)?.counts(rows))
    }
}
struct Game {
    pid: u32,
    id: u32,
    name: String,
    identity: Identity,
    validity: Validity,
    collector: Collector,
}
impl Game {
    fn start(id: u32, game: &str, req: u32, seconds: u32) -> Result<Self> {
        let choices: Vec<_> = processes(id)?
            .into_iter()
            .filter(|(pid, name)| {
                if req > 0 {
                    req == *pid
                } else {
                    name.eq_ignore_ascii_case(game)
                }
            })
            .collect();
        ensure!(!choices.is_empty(), "notFound");
        ensure!(choices.len() == 1, "ambiguous");
        let (pid, name) = choices.into_iter().next().unwrap();
        let identity = match Handle::process(pid) {
            Ok(handle) => Identity::Handle(handle),
            Err(_) => Identity::Created(wmi(pid, id, &name)?),
        };
        let tool = exe()
            .parent()
            .unwrap()
            .join(r"PresentMon\PresentMon-2.6.1-x64.exe");
        ensure!(
            Sha256::digest(fs::read(&tool)?) == PRESENTMON_SHA256,
            "PresentMon hash mismatch"
        );
        let session = format!("DesktopTwin_{}", nonce());
        let mut task = run_hidden(&tool)
            .args([
                "--session_name",
                &session,
                "--process_id",
                &pid.to_string(),
                "--output_stdout",
                "--qpc_time",
                "--no_console_stats",
                "--no_track_input",
                "--no_track_gpu",
                "--track_frame_type",
                "--timed",
                &(seconds + 5).to_string(),
                "--terminate_after_timed",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let stderr = task.stderr.take().unwrap();
        let lost = thread::spawn(move || trace_lost(BufReader::new(stderr)));
        let pipe = task.stdout.take().unwrap();
        let reader = thread::spawn(move || {
            let mut f = Frames::default();
            for line in BufReader::new(pipe).split(b'\n') {
                f.ingest(String::from_utf8_lossy(&line?).trim_end(), pid)?
            }
            Ok(f)
        });
        pause(700);
        Ok(Self {
            pid,
            id,
            name,
            identity,
            validity: Validity::default(),
            collector: Collector {
                task,
                tool,
                session,
                readers: Some(Readers {
                    frames: reader,
                    loss: lost,
                }),
            },
        })
    }
    fn observe(&mut self) {
        let alive = match &self.identity {
            Identity::Handle(h) => h.alive(),
            Identity::Created(_) => true,
        };
        self.validity.observe(
            alive
                && processes(self.id)
                    .ok()
                    .is_some_and(|m| m.get(&self.pid) == Some(&self.name)),
        );
    }
    fn finish(mut self, rows: &[Sample]) -> Result<Vec<usize>> {
        self.observe();
        ensure!(self.validity == Validity::Consistent, "gameChanged");
        if let Identity::Created(original) = &self.identity {
            ensure!(
                &wmi(self.pid, self.id, &self.name)? == original,
                "gameChanged"
            );
        }
        self.collector.wait()?;
        self.collector
            .readers
            .take()
            .context("missingTrace")?
            .finish(rows)
    }
}
impl Drop for Collector {
    fn drop(&mut self) {
        if self.task.try_wait().ok().flatten().is_none() {
            let _ = run_hidden(&self.tool)
                .args([
                    "--session_name",
                    &self.session,
                    "--terminate_existing_session",
                ])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
        }
        if let Some(readers) = self.readers.take() {
            // Measurement or identity checks failed before finish(). Give
            // both readers time to drain without hiding the original error.
            let _ = readers.join(2000);
        }
    }
}
#[derive(Default)]
struct Opt {
    list: bool,
    seconds: u32,
    out: PathBuf,
    process: String,
    game: String,
    pid: u32,
}
impl Opt {
    fn parse(args: &[String]) -> Result<Self> {
        let mut opt = Opt {
            seconds: 60,
            out: exe().parent().unwrap().join("FPS"),
            ..Default::default()
        };
        let mut seen = HashSet::new();
        let mut it = args.iter();
        while let Some(k) = it.next() {
            ensure!(seen.insert(k), "duplicate argument {k}");
            if k == "--list" {
                ensure!(args.len() == 1, "--list must be used alone");
                opt.list = true;
                continue;
            }
            let mut value = || {
                it.next()
                    .filter(|v| !v.trim().is_empty() && !v.starts_with("--"))
                    .with_context(|| format!("missing value for {k}"))
            };
            let number = |v: &str, max| {
                v.parse::<u32>()
                    .ok()
                    .filter(|n| (1..=max).contains(n) && v.bytes().all(|b| b.is_ascii_digit()))
                    .with_context(|| format!("{k} expects an integer from 1 to {max}"))
            };
            let process_name = |v: &str| -> Result<String> {
                let name = stem(v);
                ensure!(
                    !name.is_empty()
                        && name.trim() == name
                        && !name.ends_with('.')
                        && name.encode_utf16().count() <= 255
                        && !name.chars().any(|c| c.is_control())
                        && !name.contains(['/', ':', '\\', '*', '?', '<', '>', '|', '"']),
                    "expected executable name for {k}"
                );
                Ok(name.to_owned())
            };
            match k.as_str() {
                "--out" => opt.out = value()?.into(),
                "--seconds" => opt.seconds = number(value()?, 3600)?,
                "--game-pid" => opt.pid = number(value()?, i32::MAX as u32)?,
                "--game" => opt.game = process_name(value()?)?,
                "--process" => opt.process = process_name(value()?)?,
                _ => bail!("unknown argument {k}"),
            }
        }
        ensure!(
            [opt.pid != 0, !opt.game.is_empty(), !opt.process.is_empty()]
                .iter()
                .filter(|x| **x)
                .count()
                <= 1,
            "use only one of --game, --game-pid or --process"
        );
        ensure!(
            !matches!(
                opt.out.as_os_str().as_encoded_bytes(),
                [b'/' | b'\\', b'/' | b'\\', ..]
            ),
            "--out expects a local folder"
        );
        Ok(opt)
    }
    fn record(self) -> Result<Json> {
        let id = child()?.context("No active child desktop")?;
        if self.list {
            return Ok(
                json!({"ok":true,"sessionId":id,"processes":processes(id)?.iter().map(|(p,n)|json!({"pid":p,"name":n})).collect::<Vec<_>>()}),
            );
        }
        let start = stamp(true);
        let want = self.pid > 0 || !self.game.is_empty();
        let mut failure = String::new();
        let mut game = if want {
            match Game::start(id, &self.game, self.pid, self.seconds) {
                Ok(g) => Some(g),
                Err(e) => {
                    failure = e.to_string();
                    None
                }
            }
        } else {
            None
        };
        let pid = game.as_ref().map(|g| g.pid);
        let rows = measure(id, self.seconds, || {
            if let Some(g) = &mut game {
                g.observe()
            }
            if self.process.is_empty() {
                String::new()
            } else {
                working(id, &self.process)
            }
        })?;
        let counts = if let Some(g) = game {
            g.finish(&rows).unwrap_or_else(|e| {
                failure = e.to_string();
                vec![]
            })
        } else {
            vec![]
        };
        fs::create_dir_all(&self.out)?;
        let csv = self.out.join(format!(
            "DesktopTwin-{}-{}.csv",
            start.replace(':', "-"),
            nonce()
        ));
        let mut f = io::BufWriter::new(fs::File::create_new(&csv)?);
        writeln!(
            f,
            "utc,sessionId,elapsedSeconds,{}{}",
            KEYS.join(","),
            if want {
                ",gamePid,gameFrames,gameFps,gameStatus"
            } else if self.process.is_empty() {
                ""
            } else {
                ",processId,workingSetBytes"
            }
        )?;
        let (mut total, mut elapsed, mut samples) = (0, 0., 0);
        for (i, r) in rows.iter().enumerate() {
            write!(f, "{},{id},{:.6}", r.utc, r.duration())?;
            for v in r.values {
                write!(f, ",{v:.3}")?
            }
            if want {
                write!(f, ",{}", pid.map(|x| x.to_string()).unwrap_or_default())?;
                match counts.get(i) {
                    Some(&n) if n > 0 => {
                        write!(f, ",{n},{:.3},ok", n as f64 / r.duration())?;
                        total += n;
                        elapsed += r.duration();
                        samples += 1
                    }
                    _ => write!(
                        f,
                        ",,,{}",
                        if failure.is_empty() {
                            "noFrames"
                        } else {
                            match failure.as_str() {
                                "notFound" | "ambiguous" | "traceLost" | "exited"
                                | "gameChanged" | "missingTrace" => failure.as_str(),
                                _ => "traceUnavailable",
                            }
                        }
                    )?,
                }
            }
            writeln!(f, "{}", r.extra)?
        }
        f.flush()?;
        let mut report = summary(id, &rows);
        report["csv"] = json!(csv);
        report["startUtc"] = json!(start);
        report["endUtc"] = json!(stamp(true));
        report["ok"] = json!(!want || samples == rows.len());
        if !self.process.is_empty() {
            report["process"] = json!(self.process)
        }
        if want {
            report["gamePid"] = json!(pid);
            report["gameStatus"] = json!(if samples == rows.len() {
                "ok"
            } else if samples > 0 {
                "partial"
            } else if failure.is_empty() {
                "noFrames"
            } else {
                &failure
            });
            report["game"] = json!(self.game);
            report["gameSampleCount"] = json!(samples);
            report["gameFrames"] = json!((samples > 0).then_some(total));
            report["gameFps"] = json!((samples > 0).then(|| total as f64 / elapsed));
            if samples < rows.len() {
                report["error"] = json!(if failure.is_empty() {
                    "missingGameFrames"
                } else {
                    &failure
                })
            }
        }
        fs::write(
            csv.with_extension("json"),
            serde_json::to_vec_pretty(&report)?,
        )?;
        Ok(report)
    }
}
// The live meter shares the recorder binary but must never write a report,
// including when invoked with incorrect arguments or different filename casing.
fn live_mode(path: &Path, args: &[String]) -> Result<bool> {
    if args == ["--live"] {
        return Ok(true);
    }
    let live = path.file_stem().is_some_and(|name| {
        name.to_string_lossy()
            .to_ascii_lowercase()
            .ends_with("livefps")
    });
    ensure!(
        !live || args.is_empty(),
        "LiveFPS takes no arguments. Use DesktopTwin.FrameRecorder.exe to record."
    );
    Ok(live)
}
pub fn run(args: &[String]) -> i32 {
    match live_mode(&exe(), args) {
        Ok(false) => {}
        Ok(true) => {
            return match live_console() {
                Ok(()) => 0,
                Err(e) => {
                    println!("{}", json!({"ok":false,"error":format!("{e:#}")}));
                    1
                }
            };
        }
        Err(e) => {
            println!("{}", json!({"ok":false,"error":e.to_string()}));
            return 2;
        }
    }
    let mut dir = Some(exe().parent().unwrap().join("FPS"));
    let (code, v) = match Opt::parse(args) {
        Err(e) => (
            2,
            json!({"ok":false,"error":e.to_string(),"utc":stamp(true),"sampleCount":0}),
        ),
        Ok(opt) => {
            dir = (!opt.list).then(|| opt.out.clone());
            match opt.record() {
                Ok(v) => {
                    dir = None;
                    ((v["ok"] != true) as i32, v)
                }
                Err(e) => (
                    1,
                    json!({"ok":false,"error":format!("{e:#}"),"utc":stamp(true),"sampleCount":0}),
                ),
            }
        }
    };
    if let Some(dir) = dir {
        let persist = || -> Result<()> {
            fs::create_dir_all(&dir)?;
            let file = dir.join(format!(
                "DesktopTwin-{}-{}.json",
                stamp(true).replace(':', "-"),
                nonce()
            ));
            serde_json::to_writer(fs::File::create_new(file)?, &v)?;
            Ok(())
        };
        if let Err(e) = persist() {
            println!(
                "{}",
                json!({"ok":false,"error":format!("Could not save report · {e}"),"recording":v})
            );
            return code.max(1);
        }
    }
    println!("{v}");
    code
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_meter_never_falls_through_to_recording() {
        for name in ["DesktopTwin.LiveFPS.exe", "desktoptwin.livefps.EXE"] {
            let path = Path::new(name);
            assert!(live_mode(path, &[]).unwrap());
            assert!(live_mode(path, &["--live".into()]).unwrap());
            assert!(live_mode(path, &["--seconds".into(), "1".into()]).is_err());
            assert!(live_mode(path, &["--bad".into()]).is_err());
        }
        let path = Path::new("DesktopTwin.FrameRecorder.exe");
        assert!(!live_mode(path, &[]).unwrap());
        assert!(live_mode(path, &["--live".into()]).unwrap());
    }
    #[test]
    fn recorder_rejects_network_output_with_either_separator() {
        for prefix in [r"\\", "//", r"\/", r"/\"] {
            let path = format!("{prefix}host/share");
            assert!(Opt::parse(&["--out".into(), path]).is_err());
        }
        for path in [r".\FPS", "C:/Local Folder/FPS"] {
            assert!(Opt::parse(&["--out".into(), path.into()]).is_ok());
        }
    }
    #[test]
    fn recorder_errors_identify_the_bad_option() {
        for input in [
            "--seconds 0",
            "--game-pid 0",
            "--list --seconds 1",
            "--bad",
            "--out",
        ] {
            let args: Vec<_> = input.split_whitespace().map(str::to_owned).collect();
            let message = Opt::parse(&args).err().unwrap().to_string();
            assert!(message.contains(&args[0]), "{message}");
        }
    }
    #[test]
    fn reset_disconnects_the_sampler_and_stale_samples_cannot_replace_a_retry() {
        let mut history = History::default();
        let (first, stopped) = history.subscribe();
        let (second, _stop) = history.subscribe();
        assert!(matches!(
            stopped.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        ));
        history.accept(second, Err("retry".into()));
        assert_eq!(history.accept(first, Ok((1., 2.))), None);
        assert!(history.detail().contains("retry"));
        history.accept(second, Ok((1., 8.)));
        assert!(history.detail().contains("平均 8.0 FPS"));
        history.reset();
        assert!(history.accept(second, Ok((2., 4.))).is_none());
    }
    #[test]
    fn a_changed_counter_or_session_requires_a_fresh_query() -> Result<()> {
        for invalid in ["", "_total"] {
            assert!(Instance::Unbound(4).bind(invalid.into()).is_err())
        }
        let mut i = Instance::Unbound(4);
        i.bind("A".into())?;
        assert!(i.check(Some(4)));
        i.bind("A".into())?;
        assert!(i.bind("B".into()).is_err());
        assert!(i.bind("A".into()).is_err());
        let mut i = Instance::Unbound(4);
        i.bind("A".into())?;
        assert!(!i.check(Some(5)) && !i.check(Some(4)));
        let mut clock = SampleClock::new(100, 100);
        assert_eq!(clock.wait(1, 150), ms(500));
        assert_eq!(clock.advance(150)?, 100);
        assert_eq!(clock.advance(300)?, 150);
        assert_eq!(clock.wait(3, 401), Duration::ZERO);
        assert!(clock.advance(349).is_err());
        assert!(clock.advance(451).is_err());
        Ok(())
    }
    #[test]
    fn session_replacement_during_collection_discards_the_sample_and_its_baseline() -> Result<()> {
        let mut instance = Instance::Unbound(4);
        instance.bind("A".into())?;
        let current = std::cell::Cell::new(Some(4));
        let sample = instance.read_in_session(
            || Ok(current.get()),
            |_| {
                current.set(Some(5));
                Ok((24.0, 22.0))
            },
        );
        assert!(sample.is_err());
        assert!(!instance.check(Some(4)));
        assert!(
            instance
                .read_in_session::<()>(|| Ok(Some(4)), |_| panic!("stale"))
                .is_err()
        );
        Ok(())
    }
    #[test]
    fn live_display_distinguishes_zero_stale_and_missing_samples() {
        let mut history = History::default();
        let (id, _stop) = history.subscribe();
        assert_eq!(history.accept(id, Ok((35., 0.))).unwrap(), "RDP 0.0 FPS");
        for i in 1..=10 {
            history.accept(id, Ok((80., i as f64)));
        }
        assert!(history.detail().contains("平均 5.5 FPS"));
        assert_eq!(
            history.accept(id, Err("ambiguous".into())).unwrap(),
            "RDP — FPS"
        );
        assert!(history.detail().contains("ambiguous"));
        let serial = history.serial;
        history.reset();
        assert_ne!(serial, history.serial);
        assert!(history.detail().contains("等待"));
    }
    #[test]
    fn collector_requires_an_unbroken_identity_and_a_successful_exit() {
        let mut valid = Validity::default();
        for same in [true, false, true] {
            valid.observe(same)
        }
        assert_eq!(valid, Validity::Changed);
        assert_eq!(Collection::poll(None, ms(9999)), Collection::Waiting);
        assert_eq!(Collection::poll(None, ms(10000)), Collection::Timeout);
        assert_eq!(Collection::poll(Some(false), ms(10000)), Collection::Failed);
        assert_eq!(Collection::poll(Some(true), ms(10000)), Collection::Ready);
    }
    #[test]
    fn trace_and_loss_readers_are_joined_together_and_reject_incomplete_data() {
        let readers = |header, lost| Readers {
            frames: thread::spawn(move || {
                let mut f = Frames::default();
                if header {
                    f.ingest(
                        "Application,ProcessID,TimeInQPC,SwapChainAddress,FrameType",
                        7,
                    )?;
                }
                Ok(f)
            }),
            loss: thread::spawn(move || Ok(lost)),
        };
        assert_eq!(
            readers(false, false).finish(&[]).unwrap_err().to_string(),
            "missingTrace"
        );
        assert_eq!(
            readers(true, true).finish(&[]).unwrap_err().to_string(),
            "traceLost"
        );
        assert!(readers(true, false).finish(&[]).unwrap().is_empty());
    }
    #[test]
    fn a_stalled_trace_reader_cannot_block_completion_or_return_partial_counts() -> Result<()> {
        let (resume, blocked) = std::sync::mpsc::channel();
        let (stopped, done) = std::sync::mpsc::channel();
        let readers = Readers {
            frames: thread::spawn(move || {
                let mut frames = Frames::default();
                frames.ingest(
                    "Application,ProcessID,TimeInQPC,SwapChainAddress,FrameType",
                    7,
                )?;
                Ok(frames)
            }),
            loss: thread::spawn(move || {
                let _ = blocked.recv_timeout(ms(5000));
                let _ = stopped.send(());
                Ok(false)
            }),
        };
        let result = readers.join(0);
        resume.send(())?;
        done.recv_timeout(ms(5000))?;
        assert!(matches!(result, Err(e) if e.to_string() == "traceUnavailable"));
        Ok(())
    }
    #[test]
    fn ambiguous_trace_columns_cannot_be_counted_as_a_valid_sample() {
        let header = "Application,ProcessID,TimeInQPC,SwapChainAddress,FrameType";
        for column in header.split(',') {
            let mut f = Frames::default();
            assert!(
                f.ingest(&format!("{header},{column}"), 7).is_err(),
                "{column}"
            );
            assert!(!f.complete());
        }
    }
    #[test]
    fn frame_parser_filters_process_and_frame_kind_and_rejects_short_rows() -> Result<()> {
        let mut f = Frames::default();
        f.ingest("", 7)?;
        assert!(!f.complete());
        assert!(f.ingest("bad", 7).is_err());
        assert!(!f.complete());
        f.ingest(
            "Application,ProcessID,TimeInQPC,SwapChainAddress,FrameType",
            7,
        )?;
        assert!(f.ingest("short,7", 7).is_err());
        assert!(f.ingest("a,7,0,0x1,Application", 7).is_err());
        f.ingest("a,8,9,0x1,Application", 7)?;
        f.ingest("a,7,9,0x1,Repeated", 7)?;
        f.ingest("a,b,7,9,0x1,Application", 7)?;
        assert_eq!(f.items, [(9, 1)]);
        for warning in [
            "ETW events were lost",
            "ETW buffers were lost",
            "overflowed present events",
        ] {
            let mut trace = Trace::default();
            trace.observe(warning);
            trace.observe("OK");
            assert_eq!(trace, Trace::Lost);
        }
        Ok(())
    }
    #[test]
    fn etw_reports_loss() {
        assert!(trace_lost(&b"normal\n2 ETW events were lost\nmore\n"[..]).unwrap());
        assert!(!trace_lost(&b"normal\n"[..]).unwrap());
    }
    #[test]
    fn intervals() {
        let mut f = Frames::default();
        f.ingest(
            "Application,ProcessID,TimeInQPC,SwapChainAddress,FrameType",
            7,
        )
        .unwrap();
        for (t, c) in [(20, 2), (12, 1), (12, 1), (13, 1), (14, 2), (8, 2)] {
            f.ingest(&format!("a,b,7,{t},0x{c},Application"), 7)
                .unwrap()
        }
        let row = |start| Sample {
            start,
            end: start + 10,
            utc: String::new(),
            values: [0.; 6],
            extra: String::new(),
        };
        assert_eq!(f.counts(&[row(10), row(20)]), vec![2, 1]);
    }
    #[test]
    fn flags() {
        for a in [
            "--seconds 0",
            "--list --seconds 10",
            "--game-pid 44 --game a",
            "--out",
            "--process a --game b",
        ] {
            assert!(
                Opt::parse(&a.split_whitespace().map(str::to_owned).collect::<Vec<_>>()).is_err()
            )
        }
    }
}
