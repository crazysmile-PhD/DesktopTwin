//! The temporary registration remains our responsibility until deletion.
//! Only a verified worker may be acknowledged after successful cleanup.
use super::*;

enum Registration {
    Registered(String),
    Verified(String),
    Removed,
}
impl Registration {
    fn verify(&mut self, hello: &Json, who: u32, id: u32, mode: &str, admin: bool) -> Result<()> {
        let Self::Registered(name) = self else {
            bail!("Unexpected worker handshake")
        };
        ensure!(
            hello["pid"] == who && hello["session"] == id && hello["mode"] == mode,
            "Worker mismatch"
        );
        ensure!(
            admin || hello["admin"] == false,
            "Windows 未能以普通权限启动，已取消"
        );
        ensure!(
            !admin || mode != "launch" || hello["admin"] == true,
            "Windows 未授予本次启动所需的管理员权限"
        );
        *self = Self::Verified(std::mem::take(name));
        Ok(())
    }
    fn remove(&mut self, delete: impl FnOnce(&str) -> Result<()>) -> Result<()> {
        if let Self::Registered(name) | Self::Verified(name) = self {
            delete(name)?;
            *self = Self::Removed;
        }
        Ok(())
    }
    fn finish(
        &mut self,
        delete: impl FnOnce(&str) -> Result<()>,
        absent: impl FnOnce(&str) -> bool,
    ) -> Result<()> {
        let Self::Verified(_) = self else {
            bail!("Worker not verified")
        };
        self.remove(|name| {
            delete(name)?;
            ensure!(absent(name), "Temporary task remains registered");
            Ok(())
        })
    }
}

pub(super) struct Task {
    folder: Obj,
    registration: Registration,
}
fn delete(folder: &Obj, name: &str) -> Result<()> {
    folder.call("DeleteTask", &mut [name.into(), 0.into()])?;
    Ok(())
}
impl Task {
    pub fn registered(folder: Obj, name: String) -> Self {
        Self {
            folder,
            registration: Registration::Registered(name),
        }
    }
    pub fn finish(
        &mut self,
        hello: &Json,
        who: u32,
        id: u32,
        mode: &str,
        admin: bool,
    ) -> Result<()> {
        self.registration.verify(hello, who, id, mode, admin)?;
        self.registration.finish(
            |name| delete(&self.folder, name),
            |name| self.folder.call("GetTask", &mut [name.into()]).is_err(),
        )
    }
}
impl Drop for Task {
    fn drop(&mut self) {
        for _ in 0..3 {
            if self
                .registration
                .remove(|name| delete(&self.folder, name))
                .is_ok()
            {
                break;
            }
            pause(100)
        }
    }
}

#[derive(Default)]
pub(super) struct Tasks {
    count: AtomicU64,
}
pub(super) static TASKS: Tasks = Tasks {
    count: AtomicU64::new(0),
};
pub(super) struct InFlight<'a>(&'a Tasks);
#[derive(Debug, Eq, PartialEq)]
enum Cleanup {
    Drained,
    Waiting,
    TimedOut(u64),
}
impl Tasks {
    pub fn start(&self) -> InFlight<'_> {
        self.count.fetch_add(1, Ordering::SeqCst);
        InFlight(self)
    }
    fn cleanup(&self, elapsed: Duration) -> Cleanup {
        match self.count.load(Ordering::SeqCst) {
            0 => Cleanup::Drained,
            count if elapsed >= ms(18000) => Cleanup::TimedOut(count),
            _ => Cleanup::Waiting,
        }
    }
}
impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.count.fetch_sub(1, Ordering::SeqCst);
    }
}
pub fn await_task_cleanup() {
    let start = Instant::now();
    while TASKS.cleanup(start.elapsed()) == Cleanup::Waiting {
        pause(25)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn registration_requires_a_matching_worker_and_confirmed_removal() -> Result<()> {
        let hello = json!({"pid":3,"session":7,"mode":"launch","admin":false});
        let mut state = Registration::Registered("test".into());
        assert!(state.finish(|_| panic!(), |_| panic!()).is_err());
        for (who, id, mode, admin) in [
            (4, 7, "launch", false),
            (3, 6, "launch", false),
            (3, 7, "ready", false),
            (3, 7, "launch", true),
        ] {
            assert!(state.verify(&hello, who, id, mode, admin).is_err());
            assert!(matches!(state, Registration::Registered(_)));
        }
        state.verify(&hello, 3, 7, "launch", false)?;
        assert!(state.finish(|_| bail!("busy"), |_| panic!()).is_err());
        assert!(state.finish(|_| Ok(()), |_| false).is_err());
        state.finish(
            |name| {
                assert_eq!(name, "test");
                Ok(())
            },
            |_| true,
        )?;
        state.remove(|_| panic!("duplicate delete"))?;
        assert!(matches!(state, Registration::Removed));
        let mut unverified = Registration::Registered("early exit".into());
        unverified.remove(|_| Ok(()))?;
        assert!(matches!(unverified, Registration::Removed));
        Ok(())
    }
    #[test]
    fn cleanup_waits_for_the_last_registration_or_the_deadline() {
        let tasks = Tasks::default();
        let outer = tasks.start();
        {
            let _inner = tasks.start();
            assert_eq!(tasks.cleanup(ms(17999)), Cleanup::Waiting);
            assert_eq!(tasks.cleanup(ms(18000)), Cleanup::TimedOut(2));
        }
        assert_eq!(tasks.cleanup(ms(18000)), Cleanup::TimedOut(1));
        drop(outer);
        assert_eq!(tasks.cleanup(ms(18000)), Cleanup::Drained);
    }
}
