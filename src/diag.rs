// Diagnostic inventory is read-only. Repairs are selected and confirmed individually.
use crate::{
    com::{Apartment, Obj},
    common::*,
    settings::tr,
    ui::*,
};
use std::collections::BTreeSet;
use windows_sys::Win32::System::Services::*;
use winreg::{RegValue, enums::REG_EXPAND_SZ};
const SERVICE: &str = r"SYSTEM\CurrentControlSet\Services\TermService";
const PARAM: &str = r"SYSTEM\CurrentControlSet\Services\TermService\Parameters";
const TS: &str = r"SYSTEM\CurrentControlSet\Control\Terminal Server";
const POLICY: &str = r"SOFTWARE\Policies\Microsoft\Windows NT\Terminal Services";
const DENY: &str = "fDenyTSConnections";
const DLL: &str = r"%SystemRoot%\System32\termsrv.dll";
fn service() -> Result<u32> {
    unsafe {
        let m = OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT);
        ensure!(!m.is_null(), "SCM {}", err());
        let h = OpenServiceW(m, w("TermService").as_ptr(), SERVICE_QUERY_STATUS);
        CloseServiceHandle(m);
        ensure!(!h.is_null(), "TermService unavailable");
        let mut st = zeroed();
        let ok = yes(QueryServiceStatus(h, &mut st));
        CloseServiceHandle(h);
        ok?;
        Ok(st.dwCurrentState)
    }
}
fn reg(key: &str) -> Result<RegKey> {
    Ok(RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(key, KEY_READ | KEY_WOW64_64KEY)?)
}
fn value(k: &str, name: &str) -> String {
    reg(k)
        .ok()
        .and_then(|k| k.get_value::<String, _>(name).ok())
        .unwrap_or_default()
}
fn match_tool(s: &str) -> bool {
    let s = s.to_ascii_lowercase();
    [
        "rdpwrap",
        "rdp wrapper",
        "rdp-wrapper",
        "rdp_wrapper",
        "superrdp",
        "termwrap",
        "umwrap",
        "endpwrap",
        "rdpwinst",
        "rdpwupdater",
        "rdp_cnc",
        "rdp-cnc",
    ]
    .iter()
    .any(|k| s.contains(k))
}
fn tasks(root: &Obj, depth: usize, deep: bool, hits: &mut Vec<String>) -> Result<()> {
    ensure!(depth < 30, "task recursion");
    let entries = root.call("GetTasks", &mut [1.into()])?.obj()?;
    for i in 1..=entries.get("Count")?.int() {
        let task = entries.invoke("Item", 2, &mut [i.into()])?.obj()?;
        let path = task.get("Path")?.text();
        if match_tool(&path)
            || ((deep || !path.to_ascii_lowercase().starts_with("\\microsoft\\"))
                && match_tool(&task.get("Xml")?.text()))
        {
            hits.push(path)
        }
    }
    let children = root.call("GetFolders", &mut [0.into()])?.obj()?;
    for i in 1..=children.get("Count")?.int() {
        tasks(
            &children.invoke("Item", 2, &mut [i.into()])?.obj()?,
            depth + 1,
            deep,
            hits,
        )?
    }
    Ok(())
}
fn scan(deep: bool) -> Vec<String> {
    let mut hits = vec![];
    for key in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        for sub in ["Run", "RunOnce"] {
            if let Ok(k) = RegKey::predef(key)
                .open_subkey(format!(r"Software\Microsoft\Windows\CurrentVersion\{sub}"))
            {
                for (v, s) in k.enum_values().flatten() {
                    if match_tool(&v) || match_tool(&s.to_string()) {
                        hits.push(format!("{sub} · {v}"))
                    }
                }
            }
        }
    }
    let r = (|| -> Result<()> {
        let _apt = Apartment::new()?;
        let sche = Obj::create("Schedule.Service")?;
        sche.call("Connect", &mut [])?;
        tasks(
            &sche.call("GetFolder", &mut ["\\".into()])?.obj()?,
            0,
            deep,
            &mut hits,
        )
    })();
    if let Err(e) = r {
        hits.push(format!("任务扫描不完整 {e:#}"))
    }
    hits
}
fn deviations() -> Vec<&'static str> {
    let mut v = vec![];
    let image = value(SERVICE, "ImagePath").to_lowercase();
    if !image.is_empty() && (!image.contains("svchost.exe") || !image.contains("-k networkservice"))
    {
        v.push("ImagePath")
    }
    let account = value(SERVICE, "ObjectName").to_lowercase();
    if !account.is_empty() && !account.contains("networkservice") {
        v.push("ObjectName")
    }
    if let Ok(k) = reg(SERVICE) {
        if let Ok(deps) = k.get_value::<Vec<String>, _>("DependOnService") {
            if !deps.is_empty()
                && dependencies()
                    .iter()
                    .any(|s| !deps.iter().any(|v| v.eq_ignore_ascii_case(s)))
            {
                v.push("DependOnService")
            }
        }
    }
    v
}
fn dependencies() -> Vec<&'static str> {
    let mut d = vec!["RPCSS"];
    if reg(r"SYSTEM\CurrentControlSet\Services\StateRepository").is_ok() {
        d.push("StateRepository")
    }
    d
}
fn bad_dll() -> bool {
    let dll = value(PARAM, "ServiceDll");
    !dll.is_empty()
        && !dll.eq_ignore_ascii_case(DLL)
        && !dll.eq_ignore_ascii_case(&system("termsrv.dll").to_string_lossy())
}
fn findings() -> BTreeSet<&'static str> {
    let mut v = BTreeSet::new();
    if enabled().is_err() {
        v.insert("OldSystem");
    }
    if numreg(SERVICE, "Start") == Some(4) {
        v.insert("TermDisabled");
    } else if service().ok() == Some(SERVICE_STOPPED) {
        v.insert("TermStopped");
    }
    if numreg(POLICY, DENY).or_else(|| numreg(TS, DENY)) == Some(1) {
        v.insert("RdpOff");
    }
    if bad_dll() {
        v.insert("Wrapper");
    } else if !reg(PARAM)
        .ok()
        .and_then(|k| k.get_raw_value("ServiceDll").ok())
        .is_some_and(|v| v.vtype == REG_EXPAND_SZ)
    {
        v.insert("DllType");
    }
    if !deviations().is_empty() {
        v.insert("ServiceKey");
    }
    v
}
fn verify() -> Result<String> {
    static G: Mutex<()> = Mutex::new(());
    let _lock = G.lock().unwrap();
    let mut p = run_hidden(system("sfc.exe"))
        .arg(format!("/verifyfile={}", system("termsrv.dll").display()))
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let pipe = p.stdout.take().unwrap();
    let reader = thread::spawn(move || {
        let mut b = vec![];
        let _ = pipe.take(65536).read_to_end(&mut b);
        b
    });
    let t = Instant::now();
    loop {
        if p.try_wait()?.is_some() {
            break;
        }
        if t.elapsed() > ms(60000) {
            let _ = p.kill();
            let _ = p.wait();
            bail!("SFC 超时")
        }
        pause(100)
    }
    let b = reader.join().unwrap_or_default();
    let out = String::from_utf16_lossy(
        &b.chunks_exact(2)
            .map(|v| u16::from_le_bytes([v[0], v[1]]))
            .collect::<Vec<_>>(),
    );
    Ok(out.trim().to_string())
}
pub fn report(deep: bool) -> String {
    collect(deep).1
}
fn collect(deep: bool) -> (BTreeSet<&'static str>, String) {
    let mut issues = findings();
    let hits = scan(deep);
    if !hits.is_empty() {
        issues.insert("Persistence");
    }
    let file = system("termsrv.dll");
    if !file.is_file() {
        issues.insert("Termsrv");
    }
    let mut out = format!(
        "DesktopTwin Rust  ·  {}  ·  Windows {}\r\n",
        stamp(false),
        value(
            r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
            "CurrentBuildNumber"
        )
    );
    out += &format!(
        "管理员 = {}   Child Sessions = {:?}   Session = {:?}\r\nTermService = {:?}   Start = {:?}   RDP Port = {:?}\r\n本机 fDenyTSConnections = {:?}   Policy = {:?}\r\nWindows Hello · DevicePasswordLessBuildVersion = {:?}\r\nServiceDll = {}   类型 = {:?}\r\nImagePath = {}\r\nObjectName = {}   偏差 = {:?}\r\ntermsrv.dll = {}   SFC = {}\r\n",
        elevated(),
        enabled().ok(),
        child().ok().flatten(),
        service().ok(),
        numreg(SERVICE, "Start"),
        numreg(
            r"SYSTEM\CurrentControlSet\Control\Terminal Server\WinStations\RDP-Tcp",
            "PortNumber"
        ),
        numreg(TS, DENY),
        numreg(POLICY, DENY),
        numreg(
            r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\PasswordLess\Device",
            "DevicePasswordLessBuildVersion"
        ),
        value(PARAM, "ServiceDll"),
        reg(PARAM)
            .ok()
            .and_then(|k| k.get_raw_value("ServiceDll").ok())
            .map(|v| v.vtype),
        value(SERVICE, "ImagePath"),
        value(SERVICE, "ObjectName"),
        deviations(),
        file.exists(),
        if deep {
            verify().unwrap_or_else(|e| e.to_string())
        } else {
            "仅在重新检测时校验".into()
        }
    );
    if issues.is_empty() {
        out += &tr("Check.NoIssues")
    }
    for key in &issues {
        out += &format!(
            "\r\n\r\n• {}\r\n{}",
            tr(&format!("Check.{key}.Title")),
            tr(&format!("Check.{key}.Summary"))
        )
    }
    if !hits.is_empty() {
        out += &format!("\r\n{}\r\n只作提示，需人工核对。", hits.join("\r\n"))
    }
    (issues, out)
}
fn no_remote() -> Result<()> {
    unsafe {
        let mut ptr = null_mut();
        let mut n = 0;
        yes(WTSEnumerateSessionsW(null_mut(), 0, 1, &mut ptr, &mut n))?;
        let console = WTSGetActiveConsoleSessionId();
        let ok = (0..n).all(|i| {
            let e = &*ptr.add(i as usize);
            e.SessionId == 0
                || e.SessionId == console
                || ![WTSActive, WTSConnected, WTSDisconnected].contains(&e.State)
        });
        WTSFreeMemory(ptr.cast());
        ensure!(ok && child()?.is_none(), "请先退出远程会话和分身");
        Ok(())
    }
}
fn sc(args: &[&str]) -> Result<()> {
    let ok = run_hidden(system("sc.exe")).args(args).output()?;
    ensure!(
        ok.status.success(),
        "sc.exe {:?} {:?}",
        args,
        ok.status.code()
    );
    Ok(())
}
fn put(k: &str, n: &str, v: &str) -> Result<()> {
    let b = w(v).into_iter().flat_map(u16::to_le_bytes).collect();
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(k, KEY_READ | KEY_WRITE)?
        .set_raw_value(
            n,
            &RegValue {
                vtype: REG_EXPAND_SZ,
                bytes: b,
            },
        )?;
    Ok(())
}
fn fix(key: &str) -> Result<()> {
    ensure!(
        elevated() && findings().contains(key),
        "环境已改变，需重新检测"
    );
    if matches!(key, "TermDisabled" | "TermStopped") {
        if key == "TermDisabled" {
            sc(&["config", "TermService", "start=", "demand"])?
        }
        if service()? != SERVICE_RUNNING {
            sc(&["start", "TermService"])?
        }
        return Ok(());
    }
    no_remote()?;
    let dir = data().join("backups");
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}.reg", nonce()));
    let target = if key == "RdpOff" { TS } else { SERVICE };
    let backup = run_hidden(system("reg.exe"))
        .args(["export", &format!(r"HKLM\{target}")])
        .arg(path)
        .output()?;
    ensure!(backup.status.success(), "备份失败");
    match key {
        "RdpOff" => {
            ensure!(numreg(POLICY, DENY).is_none(), "不能覆盖组织策略");
            RegKey::predef(HKEY_LOCAL_MACHINE)
                .open_subkey_with_flags(TS, KEY_WRITE)?
                .set_value(DENY, &0u32)?
        }
        "Wrapper" | "DllType" => {
            ensure!(system("termsrv.dll").is_file());
            put(PARAM, "ServiceDll", DLL)?
        }
        "ServiceKey" => {
            for n in deviations() {
                match n {
                    "ImagePath" => put(
                        SERVICE,
                        n,
                        r"%SystemRoot%\System32\svchost.exe -k NetworkService",
                    )?,
                    "ObjectName" => put(SERVICE, n, r"NT AUTHORITY\NetworkService")?,
                    _ => {
                        let k = RegKey::predef(HKEY_LOCAL_MACHINE)
                            .open_subkey_with_flags(SERVICE, KEY_READ | KEY_WRITE)?;
                        let mut d: Vec<String> = k.get_value(n)?;
                        for s in dependencies() {
                            if !d.iter().any(|v| v.eq_ignore_ascii_case(s)) {
                                d.push(s.to_owned())
                            }
                        }
                        k.set_value(n, &d)?
                    }
                }
            }
            return Ok(());
        }
        _ => bail!("No repair"),
    };
    if matches!(key, "RdpOff" | "Wrapper") {
        no_remote()?;
        if service()? == SERVICE_RUNNING {
            sc(&["stop", "TermService"])?;
            for _ in 0..50 {
                if service()? == SERVICE_STOPPED {
                    break;
                }
                pause(100)
            }
        }
        sc(&["start", "TermService"])?
    }
    Ok(())
}
/// Only the UI thread commits a report and advances the comparison set.
/// Background completion order and queued notifications cannot reorder it.
#[derive(Clone, Copy)]
pub enum Job {
    Check(u32),
    Repair(&'static str),
}
#[derive(Default)]
enum Request {
    #[default]
    Idle,
    Pending {
        serial: u64,
        cmd: u32,
    },
}
#[derive(Debug, PartialEq, Eq)]
pub enum Delivery {
    Ignore,
    RepairNotice(String),
    Present { cmd: u32, text: String },
}
#[derive(Default)]
pub struct Diagnostics {
    serial: u64,
    request: Request,
    repairs: BTreeSet<u64>,
    history: History,
}
#[derive(Default)]
struct History {
    previous: BTreeSet<&'static str>,
    deep_hit: bool,
}
impl History {
    fn commit(&mut self, mut issues: BTreeSet<&'static str>, deep: bool) -> Vec<&'static str> {
        // A shorter scan cannot establish that a deep-only finding went away.
        if deep {
            self.deep_hit = issues.contains("Persistence");
        } else if self.deep_hit {
            issues.insert("Persistence");
        }
        let resolved = self.previous.difference(&issues).copied().collect();
        self.previous = issues;
        resolved
    }
}
impl Diagnostics {
    fn begin(&mut self, job: Job) -> u64 {
        self.serial = self.serial.wrapping_add(1);
        let cmd = match job {
            Job::Check(cmd) => cmd,
            Job::Repair(_) => {
                self.repairs.insert(self.serial);
                DIAG
            }
        };
        self.request = Request::Pending {
            serial: self.serial,
            cmd,
        };
        self.serial
    }
    pub fn request(&mut self, mail: Mail, job: Job) {
        let serial = self.begin(job);
        thread::spawn(move || {
            let repair = match job {
                Job::Check(_) => None,
                Job::Repair(key) => Some(match fix(key) {
                    Ok(()) => "操作完成，请核对检测结果。".to_owned(),
                    Err(e) => format!("修复失败 {e:#}"),
                }),
            };
            let (issues, text) = collect(matches!(job, Job::Check(RECHECK)));
            mail.post(Event::Report(Diagnostic {
                serial,
                issues,
                text,
                repair,
            }))
        });
    }
    pub fn receive(&mut self, report: Diagnostic) -> Delivery {
        let was_repair = self.repairs.remove(&report.serial);
        let stale = || {
            if was_repair {
                report
                    .repair
                    .clone()
                    .map_or(Delivery::Ignore, Delivery::RepairNotice)
            } else {
                Delivery::Ignore
            }
        };
        let Request::Pending { serial, cmd } = self.request else {
            return stale();
        };
        if serial != report.serial {
            return stale();
        }
        self.request = Request::Idle;
        let resolved = self.history.commit(report.issues, cmd == RECHECK);
        let mut text = report.text;
        if let Some(message) = report.repair {
            text = format!("{message}\r\n{text}")
        }
        if !resolved.is_empty() {
            let titles: Vec<_> = resolved
                .iter()
                .map(|k| tr(&format!("Check.{k}.Title")))
                .collect();
            text += &format!(
                "\r\n{} · {}",
                tr("Diag.Section.Resolved"),
                titles.join("，")
            );
        }
        Delivery::Present { cmd, text }
    }
}

pub fn show(h: HWND, cmd: u32, text: &str) -> Result<Option<Job>> {
    match cmd {
        COPY | FEED => {
            clipboard(h, text)?;
            if cmd == FEED {
                open(
                    h,
                    "https://github.com/crazysmile-PhD/DesktopTwin/issues/new?template=bug_report.yml",
                )
            } else {
                info(h, &tr("Notify.EnvCopied.Title"))
            }
        }
        _ => {
            let (result, _) = prompt(
                h,
                &tr("Diag.Title"),
                &tr("Diag.Intro"),
                text,
                true,
                &[&tr("Diag.Button.Recheck"), "选择修复…", "复制", "重启…"],
            );
            match result {
                1 => return Ok(Some(Job::Check(RECHECK))),
                3 if !elevated() => info(
                    h,
                    "系统修复需要管理员权限。请先保存分身内的工作，再以管理员身份重新运行 DesktopTwin.exe。",
                ),
                3 => {
                    let list: Vec<_> = findings()
                        .into_iter()
                        .filter(|k| *k != "OldSystem")
                        .collect();
                    if list.is_empty() {
                        info(h, &tr("Check.NoIssues"));
                        return Ok(None);
                    }
                    let idx = unsafe {
                        let popup = CreatePopupMenu();
                        for (i, k) in list.iter().enumerate() {
                            AppendMenuW(
                                popup,
                                0,
                                i + 1,
                                w(tr(&format!("Check.{k}.Title"))).as_ptr(),
                            );
                        }
                        let p = crate::agent::cursor();
                        let r = TrackPopupMenu(popup, TPM_RETURNCMD, p.x, p.y, 0, h, null());
                        DestroyMenu(popup);
                        r
                    };
                    if idx > 0 {
                        let k = list[idx as usize - 1];
                        let details = match k {
                            "RdpOff" => {
                                "启用远程桌面监听，可能允许来自网络的连接。将尝试重启 TermService。"
                            }
                            "Wrapper" | "DllType" => {
                                "恢复 ServiceDll 为 Windows 自带的 termsrv.dll。可能需要重启服务。"
                            }
                            "ServiceKey" => {
                                "恢复 TermService 的异常启动路径、服务账户或缺少的依赖。"
                            }
                            "TermDisabled" => "改为手动并启动服务。",
                            _ => "启动远程桌面服务。",
                        };
                        if confirm(
                            h,
                            &format!("{}\n{}\n继续？", tr(&format!("Check.{k}.Title")), details),
                        ) {
                            return Ok(Some(Job::Repair(k)));
                        }
                    }
                }
                4 => clipboard(h, text)?,
                5 if confirm(h, &tr("Diag.Reboot.Message")) => {
                    run_hidden(system("shutdown.exe"))
                        .args(["/r", "/t", "5"])
                        .spawn()?;
                }
                _ => {}
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn report_for(serial: u64, issue: &'static str) -> Diagnostic {
        Diagnostic {
            serial,
            issues: [issue].into(),
            text: issue.into(),
            repair: None,
        }
    }
    #[test]
    fn stale_and_duplicate_reports_never_advance_history_or_reopen_a_dialog() {
        let mut d = Diagnostics::default();
        let old = d.begin(Job::Check(DIAG));
        let queued = report_for(old, "Wrapper");
        let new = d.begin(Job::Check(COPY));
        assert_eq!(d.receive(queued), Delivery::Ignore);
        assert!(d.history.previous.is_empty());
        assert_eq!(
            d.receive(report_for(new, "RdpOff")),
            Delivery::Present {
                cmd: COPY,
                text: "RdpOff".into()
            }
        );
        assert_eq!(d.receive(report_for(old, "Wrapper")), Delivery::Ignore);
        assert_eq!(d.receive(report_for(new, "Termsrv")), Delivery::Ignore);
        assert_eq!(d.history.previous, BTreeSet::from(["RdpOff"]));
    }
    #[test]
    fn superseded_repairs_still_deliver_the_outcome_once_without_committing_old_findings() {
        let mut d = Diagnostics::default();
        let repair = d.begin(Job::Repair("TermStopped"));
        let check = d.begin(Job::Check(DIAG));
        let event = || Diagnostic {
            repair: Some("done".into()),
            ..report_for(repair, "Wrapper")
        };
        assert_eq!(d.receive(event()), Delivery::RepairNotice("done".into()));
        assert_eq!(d.receive(event()), Delivery::Ignore);
        assert!(d.history.previous.is_empty());
        assert!(matches!(
            d.receive(report_for(check, "Termsrv")),
            Delivery::Present { cmd: DIAG, .. }
        ));
    }
    #[test]
    fn a_quick_scan_cannot_clear_a_deep_only_finding() {
        let mut history = History::default();
        assert!(
            history
                .commit(["Persistence", "Termsrv"].into(), true)
                .is_empty()
        );
        assert_eq!(history.commit(BTreeSet::new(), false), ["Termsrv"]);
        assert!(history.commit(BTreeSet::new(), false).is_empty());
        assert_eq!(history.commit(BTreeSet::new(), true), ["Persistence"]);
        assert!(history.commit(BTreeSet::new(), true).is_empty());
    }
}
