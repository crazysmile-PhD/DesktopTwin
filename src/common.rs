pub use anyhow::{Context, Result, anyhow, bail, ensure};
pub use base64::{Engine, engine::general_purpose::STANDARD as B64};
pub use serde_json::{Value as Json, json};
use std::os::windows::fs::MetadataExt;
use std::sync::mpsc;
pub use std::{
    env, fs,
    io::{self, Read, Write},
    mem::{size_of, zeroed},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    ptr::{null, null_mut},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::Security::*;
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
pub use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{
        LibraryLoader::*, Performance::*, RemoteDesktop::*, SystemInformation::*, Threading::*,
    },
    UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
pub use winreg::{
    RegKey,
    enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY, KEY_WRITE},
};

pub fn w(s: impl AsRef<str>) -> Vec<u16> {
    s.as_ref().encode_utf16().chain([0]).collect()
}
pub fn un(s: &[u16]) -> String {
    String::from_utf16_lossy(&s[..s.iter().position(|x| *x == 0).unwrap_or(s.len())])
}
pub fn err() -> anyhow::Error {
    io::Error::last_os_error().into()
}
pub fn yes(ok: i32) -> Result<()> {
    if ok == 0 { Err(err()) } else { Ok(()) }
}
pub fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}
pub fn pause(n: u64) {
    thread::sleep(ms(n))
}
pub fn qpc() -> i64 {
    unsafe {
        let mut n = 0;
        QueryPerformanceCounter(&mut n);
        n
    }
}
pub fn freq() -> i64 {
    unsafe {
        let mut n = 0;
        QueryPerformanceFrequency(&mut n);
        n
    }
}
pub fn stamp(utc: bool) -> String {
    unsafe {
        let mut t = zeroed();
        if utc {
            GetSystemTime(&mut t)
        } else {
            GetLocalTime(&mut t)
        };
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}{}",
            t.wYear,
            t.wMonth,
            t.wDay,
            t.wHour,
            t.wMinute,
            t.wSecond,
            t.wMilliseconds,
            if utc { "Z" } else { "" }
        )
    }
}
pub fn nonce() -> String {
    let mut b = [0u8; 16];
    unsafe {
        assert_eq!(
            Cryptography::BCryptGenRandom(
                null_mut(),
                b.as_mut_ptr(),
                16,
                Cryptography::BCRYPT_USE_SYSTEM_PREFERRED_RNG
            ),
            0
        )
    };
    format!("{:032x}", u128::from_le_bytes(b))
}
pub fn exe() -> PathBuf {
    env::current_exe().unwrap()
}
// Check each ancestor before accessing its descendants, so a junction cannot redirect us.
pub fn check_path(path: &Path, directory: bool) -> Result<()> {
    ensure!(path.is_absolute(), "需要绝对路径");
    for part in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let meta = fs::symlink_metadata(part)?;
        ensure!(
            meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "不支持重解析点"
        );
        let dir = directory || part != path;
        ensure!(
            if dir { meta.is_dir() } else { meta.is_file() },
            "安装路径无效"
        );
    }
    Ok(())
}
// Regression tests can exercise failure logging without touching the user's
// configuration, diagnostic history or normal log directory.
#[cfg(test)]
pub fn data() -> PathBuf {
    exe().with_extension("test-data")
}
#[cfg(not(test))]
pub fn data() -> PathBuf {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        let mut p = [0u16; 260];
        unsafe {
            if windows_sys::Win32::UI::Shell::SHGetFolderPathW(
                null_mut(),
                0x1a,
                null_mut(),
                0,
                p.as_mut_ptr(),
            ) == 0
            {
                return PathBuf::from(un(&p)).join("DesktopTwin");
            }
        };
        exe().with_extension("data")
    })
    .clone()
}
pub fn log(s: impl AsRef<str>) {
    let d = data().join("logs");
    let _ = fs::create_dir_all(&d);
    let now = stamp(false);
    if let Ok(mut f) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(d.join(format!("desktop-twin-rust-{}.log", &now[..10])))
    {
        let _ = writeln!(f, "{now} {}", s.as_ref());
    }
}
pub fn child() -> Result<Option<u32>> {
    unsafe {
        let mut id = 0;
        if WTSGetChildSessionId(&mut id) == 0 {
            if GetLastError() == 1168 {
                return Ok(None);
            }
            return Err(err());
        }
        Ok((id > 0 && id != u32::MAX).then_some(id))
    }
}
pub fn enabled() -> Result<bool> {
    unsafe {
        let mut b = 0;
        yes(WTSIsChildSessionsEnabled(&mut b))?;
        Ok(b != 0)
    }
}
pub fn session(pid: u32) -> Result<u32> {
    unsafe {
        let mut s = 0;
        yes(ProcessIdToSessionId(pid, &mut s))?;
        Ok(s)
    }
}
pub fn pid() -> u32 {
    std::process::id()
}
pub struct Handle(pub HANDLE);
unsafe impl Send for Handle {}
impl Handle {
    pub fn wrap(h: HANDLE) -> Result<Self> {
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            Err(err())
        } else {
            Ok(Self(h))
        }
    }
    pub fn process(id: u32) -> Result<Self> {
        Self::wrap(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | 0x100000, 0, id) })
    }
    pub fn creation(&self) -> Result<u64> {
        unsafe {
            let (mut t, mut a, mut b, mut c) = (zeroed::<FILETIME>(), zeroed(), zeroed(), zeroed());
            yes(GetProcessTimes(self.0, &mut t, &mut a, &mut b, &mut c))?;
            Ok(((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64)
        }
    }
    pub fn path(&self) -> Result<PathBuf> {
        unsafe {
            let mut buf = vec![0u16; 32768];
            let mut n = buf.len() as u32;
            yes(QueryFullProcessImageNameW(
                self.0,
                0,
                buf.as_mut_ptr(),
                &mut n,
            ))?;
            Ok(PathBuf::from(un(&buf)))
        }
    }
    pub fn alive(&self) -> bool {
        unsafe { WaitForSingleObject(self.0, 0) == WAIT_TIMEOUT }
    }
    pub fn token(&self) -> Result<Handle> {
        process_token(self.0)
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
fn process_token(process: HANDLE) -> Result<Handle> {
    let mut token = null_mut();
    unsafe { yes(OpenProcessToken(process, TOKEN_QUERY, &mut token))? };
    Handle::wrap(token)
}
pub fn elevated() -> bool {
    process_token(unsafe { GetCurrentProcess() })
        .and_then(|token| token_elevated(&token))
        .unwrap_or(false)
}
pub fn token_elevated(token: &Handle) -> Result<bool> {
    unsafe {
        let mut elevation = TOKEN_ELEVATION::default();
        let mut n = 0;
        yes(GetTokenInformation(
            token.0,
            TokenElevation,
            std::ptr::from_mut(&mut elevation).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut n,
        ))?;
        Ok(elevation.TokenIsElevated != 0)
    }
}
pub fn token_integrity(token: &Handle) -> Result<u32> {
    unsafe {
        let mut label = [0u64; 96];
        let mut n = 0;
        yes(GetTokenInformation(
            token.0,
            TokenIntegrityLevel,
            label.as_mut_ptr().cast(),
            size_of::<[u64; 96]>() as u32,
            &mut n,
        ))?;
        let sid = (*label.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        ensure!(!sid.is_null() && IsValidSid(sid) != 0);
        let count = *GetSidSubAuthorityCount(sid);
        ensure!(count != 0);
        Ok(*GetSidSubAuthority(sid, u32::from(count - 1)))
    }
}
pub fn sid_of(h: HANDLE) -> Result<String> {
    unsafe {
        let mut buf = [0u64; 128];
        let mut n = 0;
        yes(GetTokenInformation(
            h,
            TokenUser,
            buf.as_mut_ptr().cast(),
            1024,
            &mut n,
        ))?;
        let mut p = null_mut();
        yes(Authorization::ConvertSidToStringSidW(
            (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid,
            &mut p,
        ))?;
        let mut len = 0;
        while *p.add(len) != 0 {
            len += 1
        }
        let s = un(std::slice::from_raw_parts(p, len));
        LocalFree(p.cast());
        Ok(s)
    }
}
pub fn sid() -> Result<String> {
    sid_of(Handle::process(pid())?.token()?.0)
}
pub fn verify_peer(id: u32, session_id: u32) -> Result<Handle> {
    let p = Handle::process(id)?;
    ensure!(
        session(id)? == session_id && p.path()? == exe() && p.alive(),
        "Peer identity changed"
    );
    Ok(p)
}
pub fn system(name: &str) -> PathBuf {
    unsafe {
        let mut b = [0u16; 512];
        GetSystemDirectoryW(b.as_mut_ptr(), 512);
        PathBuf::from(un(&b)).join(name)
    }
}
pub fn run_hidden(path: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut c = Command::new(path);
    c.creation_flags(CREATE_NO_WINDOW);
    c
}
pub fn confirm(h: HWND, s: &str) -> bool {
    unsafe {
        MessageBoxW(
            h,
            w(s).as_ptr(),
            w("DesktopTwin").as_ptr(),
            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
        ) == IDYES
    }
}
pub fn info(h: HWND, s: &str) {
    unsafe {
        MessageBoxW(
            h,
            w(s).as_ptr(),
            w("DesktopTwin").as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}
pub fn rect(h: HWND) -> RECT {
    unsafe {
        let mut r = zeroed();
        GetWindowRect(h, &mut r);
        r
    }
}
pub fn client(h: HWND) -> (i32, i32) {
    unsafe {
        let mut r = zeroed();
        GetClientRect(h, &mut r);
        (r.right, r.bottom)
    }
}
pub fn fstr(q: &Json, k: &str) -> String {
    q.get(k)
        .and_then(Json::as_str)
        .unwrap_or_default()
        .to_owned()
}
pub fn number(q: &Json, k: &str, def: i32) -> i32 {
    q.get(k)
        .and_then(Json::as_i64)
        .and_then(|i| i.try_into().ok())
        .unwrap_or(def)
}
pub fn numreg(key: &str, name: &str) -> Option<u32> {
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(key, KEY_READ | KEY_WOW64_64KEY)
        .ok()?
        .get_value(name)
        .ok()
}
mod launch;
pub use launch::LaunchState;
pub const APP_EVENT: u32 = WM_APP + 22;
// Toggling relative mode can create several input workers in one RDP epoch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InputId {
    pub epoch: u64,
    pub serial: u64,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LaunchId {
    pub epoch: u64,
    pub serial: u64,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DesktopSource {
    pub epoch: u64,
    pub session: u32,
    pub revision: u64,
}
#[derive(Debug, PartialEq, Eq)]
pub enum ListProgress {
    Queued,
    Starting,
    Cancelled,
    Duplicate,
    Failed(String),
    Waiting,
    Observing { state: LaunchState, reused: bool },
    Finished { state: LaunchState, reused: bool },
}
#[derive(Debug, Eq, PartialEq)]
pub struct ExitIntent {
    pub token: String,
    pub session: Option<u32>,
    pub logoff: bool,
}
impl ExitIntent {
    pub fn from_request(q: &Json, session: Option<u32>) -> Self {
        Self {
            token: fstr(q, "exittoken"),
            session,
            logoff: q["logoff"] == true,
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScanCoverage {
    Quick,
    Deep,
    Incomplete,
}
pub struct Diagnostic {
    pub serial: u64,
    pub coverage: ScanCoverage,
    pub issues: std::collections::BTreeSet<&'static str>,
    pub text: String,
    pub repair: Option<String>,
}
#[derive(Debug, PartialEq, Eq)]
pub enum LogoffError {
    Failed(String),
    // WTS accepted the request but has not confirmed that the session left.
    Unconfirmed(String),
}
pub enum Event {
    Timer(usize),
    Reply(
        Json,
        mpsc::SyncSender<std::result::Result<Json, String>>,
        Instant,
    ),
    Exit(ExitIntent),
    Launched(LaunchId, u32, u64, bool),
    LaunchUpdate(LaunchId, u32, LaunchState),
    ListProgress(LaunchId, usize, ListProgress),
    ListDispatched(LaunchId),
    Rate(u64, std::result::Result<(f64, f64), String>),
    LaunchFailed(LaunchId, String),
    LaunchHint(DesktopSource, Option<String>, bool),
    DesktopOpen(DesktopSource, String, String, String),
    NeedsApproval(LaunchId, String, String, u32),
    Rdp(u64, i32, i32, i32),
    InputFailed(InputId, String),
    Logoff(u64, std::result::Result<(), LogoffError>),
    Report(Diagnostic),
}
#[derive(Clone)]
pub struct Mail {
    pub hwnd: usize,
    pub send: mpsc::Sender<Event>,
}
impl Mail {
    pub fn post(&self, e: Event) {
        if self.send.send(e).is_ok() {
            unsafe {
                PostMessageW(self.hwnd as HWND, APP_EVENT, 0, 0);
            }
        }
    }
}
