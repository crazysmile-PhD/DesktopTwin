use crate::common::*;
use std::process::ChildStdin;
const KEY: &str = r"SYSTEM\CurrentControlSet\Control\Terminal Server\WinStations";
const LOG: &str = r"SOFTWARE\DesktopTwin";
const SAVED: &str = "PendingDwmFrameInterval";
const NAME: &str = "DWMFRAMEINTERVAL";
mod journal;
use journal::{Interval, Journal, Store};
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
fn flush(k: &RegKey) -> Result<()> {
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegFlushKey(h: usize) -> u32;
    }
    let e = unsafe { RegFlushKey(k.raw_handle() as _) };
    ensure!(e == 0, "RegFlushKey {e}");
    Ok(())
}
struct Registry {
    key: RegKey,
    log: RegKey,
}
impl Store for Registry {
    fn read(&self) -> Result<Interval> {
        match self.key.get_value::<u32, _>(NAME) {
            Ok(v) => Ok(Interval::Value(v)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Interval::Absent),
            Err(e) => Err(e.into()),
        }
    }
    fn pending(&self) -> Result<Journal> {
        match self.log.get_value::<u64, _>(SAVED) {
            Ok(v) => Ok(Journal::Pending(Interval::decode(v)?)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Journal::Clean),
            Err(e) => Err(e.into()),
        }
    }
    fn back_up(&mut self, original: Interval) -> Result<()> {
        self.log.set_value(SAVED, &original.encode())?;
        flush(&self.log)
    }
    fn write(&mut self, value: Interval) -> Result<()> {
        match value {
            Interval::Value(v) => self.key.set_value(NAME, &v)?,
            Interval::Absent => self.key.delete_value(NAME)?,
        }
        Ok(())
    }
    fn sync(&mut self) -> Result<()> {
        flush(&self.key)
    }
    fn clear(&mut self) -> Result<()> {
        self.log.delete_value(SAVED)?;
        Ok(())
    }
    fn flush_clear(&mut self) -> Result<()> {
        flush(&self.log)
    }
}
pub fn recover() -> Result<()> {
    if !elevated() {
        return Ok(());
    }
    let _lock = take()?;
    let root = RegKey::predef(HKEY_LOCAL_MACHINE);
    let log = match root.open_subkey_with_flags(LOG, KEY_READ | KEY_WRITE) {
        Ok(log) => log,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    journal::restore(&mut Registry {
        key: root.open_subkey_with_flags(KEY, KEY_READ | KEY_WRITE)?,
        log,
    })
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
    let mut registry = Registry {
        key: root.open_subkey_with_flags(KEY, KEY_READ | KEY_WRITE)?,
        log: root.create_subkey(LOG)?.0,
    };
    journal::with_interval(
        &mut registry,
        || Ok(owner.alive() && child()?.is_none()),
        || {
            let (tx, rx) = std::sync::mpsc::channel();
            thread::spawn(move || {
                let _ = io::stdin().read(&mut [0]);
                let _ = tx.send(());
            });
            io::stdout().write_all(&[2])?;
            io::stdout().flush()?;
            let start = Instant::now();
            while let Lease::Poll(wait) = Lease::check(start.elapsed(), owner.alive()) {
                match rx.recv_timeout(wait) {
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                    _ => break,
                }
            }
            Ok(())
        },
        || pause(150),
    )
}

#[derive(Debug, PartialEq, Eq)]
enum Lease {
    Poll(Duration),
    OwnerExited,
    Expired,
}
impl Lease {
    fn check(elapsed: Duration, owner_alive: bool) -> Self {
        if !owner_alive {
            return Self::OwnerExited;
        }
        let left = ms(30000).saturating_sub(elapsed);
        if left.is_zero() {
            Self::Expired
        } else {
            Self::Poll(left.min(ms(200)))
        }
    }
}

enum Channel<T> {
    Awaiting(T),
    Holding(T),
    Released,
}
impl<T> Channel<T> {
    fn confirm(&mut self, reply: Option<[u8; 1]>) -> bool {
        if !matches!(self, Self::Awaiting(_)) {
            return false;
        }
        if let Self::Awaiting(input) = std::mem::replace(self, Self::Released)
            && reply == Some([2])
        {
            *self = Self::Holding(input);
            true
        } else {
            false
        }
    }
    fn release(&mut self) {
        *self = Self::Released
    }
}
pub struct Guard {
    input: Channel<ChildStdin>,
    process: std::process::Child,
}
impl Drop for Guard {
    fn drop(&mut self) {
        // Closing stdin lets the child restore the journal before we wait.
        self.input.release();
        let _ = self.process.wait();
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
    let mut input = Channel::Awaiting(input);
    if input.confirm(rx.recv_timeout(ms(5000)).ok()) {
        Some(Guard { input, process: c })
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lease_ends_on_owner_exit_or_deadline_and_closes_the_parent_pipe_once() {
        assert_eq!(Lease::check(ms(0), true), Lease::Poll(ms(200)));
        assert_eq!(Lease::check(ms(29999), true), Lease::Poll(ms(1)));
        assert_eq!(Lease::check(ms(30000), true), Lease::Expired);
        assert_eq!(Lease::check(ms(200), false), Lease::OwnerExited);
        for reply in [None, Some([1]), Some([2])] {
            let handle = Arc::new(());
            let mut input = Channel::Awaiting(handle.clone());
            let confirmed = input.confirm(reply);
            assert_eq!(confirmed, reply == Some([2]));
            assert_eq!(Arc::strong_count(&handle), 1 + usize::from(confirmed));
            assert!(!input.confirm(Some([2])));
            input.release();
            input.release();
            assert_eq!(Arc::strong_count(&handle), 1);
        }
    }
}
