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
        absent: impl FnOnce(&str) -> Result<()>,
    ) -> Result<()> {
        let Self::Verified(_) = self else {
            bail!("Worker not verified")
        };
        self.remove(|name| {
            delete(name)?;
            absent(name)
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
fn confirm_absent(lookup: Result<Var>) -> Result<()> {
    // A failed RPC or access check cannot confirm that a task disappeared.
    const NOT_FOUND: i32 = 0x80070002u32 as i32;
    match lookup {
        Ok(_) => bail!("Temporary task remains registered"),
        Err(e)
            if e.downcast_ref::<InvocationError>()
                .is_some_and(|err| err.code == NOT_FOUND) =>
        {
            Ok(())
        }
        Err(e) => Err(e.context("Cannot verify temporary task removal")),
    }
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
            |name| confirm_absent(self.folder.call("GetTask", &mut [name.into()])),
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
        assert!(
            state
                .finish(|_| Ok(()), |_| confirm_absent(Ok(Var::default())))
                .is_err()
        );
        state.finish(
            |name| {
                assert_eq!(name, "test");
                Ok(())
            },
            |_| Ok(()),
        )?;
        state.remove(|_| panic!("duplicate delete"))?;
        assert!(matches!(state, Registration::Removed));
        let mut unverified = Registration::Registered("early exit".into());
        unverified.remove(|_| Ok(()))?;
        assert!(matches!(unverified, Registration::Removed));
        Ok(())
    }
    #[test]
    fn only_an_explicit_not_found_confirms_task_removal() -> Result<()> {
        use windows_sys::Win32::System::Com::EXCEPINFO;
        let _apt = Apartment::new()?;
        let missing = 0x80070002u32 as i32;
        for (hr, scode, absent) in [
            (missing, 0, true),
            (DISP_E_EXCEPTION, missing, true),
            (E_ACCESSDENIED, 0, false),
            (E_FAIL, missing, false),
            (DISP_E_EXCEPTION, E_ACCESSDENIED, false),
        ] {
            let lookup = detailed(
                hr,
                EXCEPINFO {
                    scode,
                    ..Default::default()
                },
            )
            .map(|()| Var::default())
            .context("COM GetTask");
            assert_eq!(confirm_absent(lookup).is_ok(), absent);
        }
        assert!(confirm_absent(Err(anyhow!("COM 0x80070002"))).is_err());
        Ok(())
    }
    #[test]
    #[ignore = "Read-only lookup in the local Windows Task Scheduler"]
    fn scheduler_missing_task_preserves_the_native_error_code() -> Result<()> {
        let _apt = Apartment::new()?;
        let service = Obj::create("Schedule.Service")?;
        service.call("Connect", &mut [])?;
        let folder = service.call("GetFolder", &mut ["\\".into()])?.obj()?;
        let name = format!("DesktopTwin-Test-Missing-{}", nonce());
        confirm_absent(folder.call("GetTask", &mut [name.as_str().into()]))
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
