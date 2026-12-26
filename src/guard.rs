use crate::common::*;
use std::process::ChildStdin;
const KEY: &str = r"SYSTEM\CurrentControlSet\Control\Terminal Server\WinStations";
const LOG: &str = r"SOFTWARE\DesktopTwin";
const SAVED: &str = "PendingDwmFrameInterval";
const NAME: &str = "DWMFRAMEINTERVAL";
const NONE: u64 = u64::MAX;
fn take() -> Result<Handle> {
    unsafe {
        let m = Handle::wrap(CreateMutexW(
            null(),
            0,
            w(r"Global\DesktopTwin.SessionFrameInterval").as_ptr(),
        ))?;
        ensure!(GetLastError() != ERROR_ALREADY_EXISTS, "Frame lease busy");
        Ok(m)
    }
}
fn read(k: &RegKey) -> Result<u64> {
    match k.get_value::<u32, _>(NAME) {
        Ok(v) => Ok(v as _),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(NONE),
        Err(e) => Err(e.into()),
    }
}
fn flush(k: &RegKey) -> Result<()> {
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegFlushKey(h: usize) -> u32;
    }
    let e = unsafe { RegFlushKey(k.raw_handle() as _) };
    ensure!(e == 0, "RegFlushKey {e}");
    Ok(())
}
fn restore(k: &RegKey, j: &RegKey) -> Result<()> {
    let orig = match j.get_value::<u64, _>(SAVED) {
        Ok(v) => v,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    ensure!(
        orig == NONE || orig <= u32::MAX as u64,
        "Bad restoration record"
    );
    if read(k)? == 15 {
        if orig == NONE {
            k.delete_value(NAME)?
        } else {
            k.set_value(NAME, &(orig as u32))?
        }
        flush(k)?;
        ensure!(read(k)? == orig, "frame interval verification failed");
    }
    j.delete_value(SAVED)?;
    flush(j)
}
pub fn recover() -> Result<()> {
    if !elevated() {
        return Ok(());
    }
    let _lock = take()?;
    let root = RegKey::predef(HKEY_LOCAL_MACHINE);
    if let Ok(j) = root.open_subkey_with_flags(LOG, KEY_READ | KEY_WRITE) {
        restore(&root.open_subkey_with_flags(KEY, KEY_READ | KEY_WRITE)?, &j)?
    }
    Ok(())
}
pub fn serve(args: &[String]) -> Result<()> {
    ensure!(args.len() == 3 && elevated());
    let owner = verify_peer(args[1].parse()?, session(pid())?)?;
    ensure!(owner.creation()? == args[2].parse::<u64>()?);
    let mut begin = [0];
    io::stdin().read_exact(&mut begin)?;
    ensure!(begin == [1] && owner.alive() && child()?.is_none() && enabled()?);
    let _gate = take()?;
    let root = RegKey::predef(HKEY_LOCAL_MACHINE);
    let k = root.open_subkey_with_flags(KEY, KEY_READ | KEY_WRITE)?;
    let j = root.create_subkey(LOG)?.0;
    restore(&k, &j)?;
    let orig = read(&k)?;
    if orig == 15 {
        return Ok(());
    }
    j.set_value(SAVED, &orig)?;
    flush(&j)?;
    ensure!(
        j.get_value::<u64, _>(SAVED)? == orig,
        "Frame interval backup failed"
    );
    let result = (|| -> Result<()> {
        ensure!(read(&k)? == orig && owner.alive() && child()?.is_none());
        k.set_value(NAME, &15u32)?;
        ensure!(read(&k)? == 15, "Frame interval verification failed");
        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let _ = io::stdin().read(&mut [0]);
            let _ = tx.send(());
        });
        io::stdout().write_all(&[2])?;
        io::stdout().flush()?;
        let start = Instant::now();
        while start.elapsed() < ms(30000) && owner.alive() {
            if rx.recv_timeout(ms(200)).is_ok() {
                break;
            }
        }
        Ok(())
    })();
    for _ in 0..3 {
        if restore(&k, &j).is_ok() {
            return result;
        }
        pause(150)
    }
    restore(&k, &j)?;
    result
}
pub struct Guard(Option<ChildStdin>, std::process::Child);
impl Drop for Guard {
    fn drop(&mut self) {
        drop(self.0.take());
        let _ = self.1.wait();
    }
}
pub fn start() -> Option<Guard> {
    if !elevated() || child().ok() != Some(None) {
        return None;
    }
    let mut c = run_hidden(exe())
        .args([
            "--session-frame-guard",
            &pid().to_string(),
            &Handle::process(pid()).ok()?.creation().ok()?.to_string(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let mut input = c.stdin.take()?;
    let mut out = c.stdout.take()?;
    input.write_all(&[1]).ok()?;
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let mut v = [0];
        if out.read_exact(&mut v).is_ok() {
            let _ = tx.send(v);
        }
    });
    if rx.recv_timeout(ms(5000)).ok() == Some([2]) {
        Some(Guard(Some(input), c))
    } else {
        None
    }
}
