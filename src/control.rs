//! Runtime authority is separate from the saved watch-mode preference.
//! Only a controlling owner publishes a permit. Attached agents recheck
//! that permit on every write. A single launch belongs to the connection,
//! while unsolicited desktop notifications belong to one control interval.
use crate::{bridge, common::*};
mod agent;
pub use agent::{Receiver, Snapshot};

/// Keep the mutex and the ID to which it applies in the same state.
/// A failed owner may still report the last ID but has no logoff authority.
#[derive(Default)]
pub struct Control {
    revision: u64,
    link: Link,
}

enum Link {
    Unbound(Option<u32>),
    Owned {
        _lock: Handle,
        session: Option<u32>,
        access: Access,
    },
    Attached(u32),
    Lost(u32),
}
impl Default for Link {
    fn default() -> Self {
        Self::Unbound(None)
    }
}

enum Access {
    Offline,
    Watch,
    Owner {
        source: DesktopSource,
        _permit: Option<bridge::InputPermit>,
        ready: bridge::Ready,
    },
}

// A background exchange can observe the loss before the UI next polls.
// A temporary lack of write permission is intentionally not a loss of session.
pub fn attached_live(
    active: &AtomicBool,
    id: u32,
    current: Option<u32>,
    live: impl FnOnce(u32) -> bool,
) -> bool {
    if current != Some(id) || !live(id) {
        active.store(false, Ordering::Release);
    }
    active.load(Ordering::Acquire)
}

// A single attached launch consumes permission at admission. Its ticket has
// no event handle, is not Clone and cannot authorize another input command.
pub struct AttachedLaunch(u32);
impl AttachedLaunch {
    pub fn valid(&self, id: u32, live: impl FnOnce(u32) -> bool) -> bool {
        self.0 == id && live(id)
    }
}

impl Control {
    pub fn authorize_launch(&self, id: u32) -> Result<Option<AttachedLaunch>> {
        match self.link {
            Link::Owned {
                session: Some(current),
                access: Access::Owner { .. },
                ..
            } if current == id => Ok(None),
            Link::Attached(current) if current == id && bridge::InputPermit::allowed(id) => {
                Ok(Some(AttachedLaunch(id)))
            }
            _ => bail!("分身已断开或切换至观看模式"),
        }
    }
    pub fn session(&self) -> Option<u32> {
        match self.link {
            Link::Unbound(id) | Link::Owned { session: id, .. } => id,
            Link::Attached(id) | Link::Lost(id) => Some(id),
        }
    }
    pub fn reserve(
        &mut self,
        existing: Option<u32>,
        acquire: impl FnOnce() -> Result<(Handle, Option<u32>)>,
    ) -> Result<()> {
        match &mut self.link {
            Link::Owned { session, .. } => {
                ensure!(
                    session.is_none() || *session == existing,
                    "分身已改变，请重新确认"
                );
                *session = existing;
            }
            Link::Unbound(_) => {
                let (lock, current) = acquire()?;
                ensure!(current == existing, "分身已改变，请重新确认");
                self.link = Link::Owned {
                    _lock: lock,
                    session: current,
                    access: Access::Offline,
                };
            }
            _ => bail!("Attached agents do not own the RDP connection"),
        }
        Ok(())
    }
    pub fn login(&mut self, id: u32) -> Result<()> {
        let Link::Owned { session, .. } = &mut self.link else {
            bail!("No connection owner")
        };
        ensure!(session.is_none_or(|was| was == id), "分身已被替换");
        *session = Some(id);
        Ok(())
    }
    pub fn can_logoff(&self, current: Option<u32>) -> bool {
        matches!(self.link, Link::Owned {session: Some(id), ..} if current == Some(id))
    }
    pub fn release(&mut self) {
        if let Link::Owned { session, .. } = self.link {
            self.link = Link::Unbound(session);
        }
    }
    pub fn clear(&mut self) {
        self.link = Link::default();
    }
    pub fn attach(&mut self, id: u32) -> Result<()> {
        ensure!(matches!(self.link, Link::Unbound(_)), "Already connected");
        self.link = Link::Attached(id);
        Ok(())
    }
    pub fn attached(&self) -> bool {
        matches!(self.link, Link::Attached(_) | Link::Lost(_))
    }
    pub fn observe_attachment(
        &mut self,
        current: Option<u32>,
        live: impl FnOnce(u32) -> bool,
    ) -> bool {
        let Link::Attached(id) = self.link else {
            return false;
        };
        if Some(id) == current && live(id) {
            return true;
        }
        self.link = Link::Lost(id);
        false
    }
    pub fn disconnect(&mut self) {
        if let Link::Owned { access, .. } = &mut self.link {
            *access = Access::Offline;
        }
    }
    pub fn watch_mode(&self, preference: bool) -> bool {
        self.read_only(preference, bridge::InputPermit::allowed)
    }
    fn read_only(&self, preference: bool, permitted: impl FnOnce(u32) -> bool) -> bool {
        match self.link {
            Link::Attached(id) => !permitted(id),
            Link::Lost(_)
            | Link::Owned {
                access: Access::Watch,
                ..
            } => true,
            Link::Owned {
                access: Access::Owner { .. },
                ..
            } => false,
            _ => preference,
        }
    }
    pub fn owner(&mut self, epoch: u64, watch: bool, active: Arc<AtomicBool>, mail: Mail) {
        self.transition(epoch, watch, |source| {
            let permit = bridge::InputPermit::publish(source.session)
                .map_err(|e| log(format!("附加控制端仅可查看 {e:#}")))
                .ok();
            let ready = bridge::prepare(source, active, mail);
            (permit, ready)
        })
    }
    #[cfg(test)]
    pub fn simulated_owner(&mut self, epoch: u64, id: u32) -> Result<DesktopSource> {
        self.reserve(Some(id), || {
            let lock = Handle::wrap(unsafe { CreateEventW(null(), 0, 0, null()) })?;
            Ok((lock, Some(id)))
        })?;
        let mut source = None;
        self.transition(epoch, false, |key| {
            source = Some(key);
            (None, bridge::Ready::starting())
        });
        source.context("owner was not activated")
    }
    fn transition(
        &mut self,
        epoch: u64,
        watch: bool,
        prepare: impl FnOnce(DesktopSource) -> (Option<bridge::InputPermit>, bridge::Ready),
    ) {
        // Drop the old permit before publishing another event with the same name.
        let Link::Owned {
            session: Some(session),
            access,
            ..
        } = &mut self.link
        else {
            return;
        };
        *access = Access::Watch;
        if !watch {
            self.revision = self.revision.wrapping_add(1);
            let source = DesktopSource {
                epoch,
                session: *session,
                revision: self.revision,
            };
            let (permit, ready) = prepare(source);
            *access = Access::Owner {
                source,
                _permit: permit,
                ready,
            };
        }
    }
    pub fn ready(&self) -> Option<bridge::Ready> {
        match &self.link {
            Link::Owned {
                access: Access::Owner { ready, .. },
                ..
            } => Some(ready.clone()),
            _ => None,
        }
    }
    pub fn accepts(&self, event: DesktopSource) -> bool {
        matches!(self.link, Link::Owned { access: Access::Owner {source,..}, .. } if event == source)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Dispatch {
    #[default]
    Idle,
    Single(LaunchId),
    Batch(LaunchId),
}
impl Dispatch {
    pub fn busy(self) -> bool {
        self != Self::Idle
    }
    pub fn finish(&mut self, expected: Self) -> bool {
        if *self != expected || !expected.busy() {
            return false;
        }
        *self = Self::Idle;
        true
    }
    pub fn watch(&mut self) {
        // An accepted single launch keeps its ticket and its worker clone.
        // WATCH revokes a batch, never the connection or that single ticket.
        if matches!(self, Self::Batch(_)) {
            *self = Self::Idle;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_lock() -> Handle {
        Handle::wrap(unsafe { CreateEventW(null(), 0, 0, null()) }).unwrap()
    }
    #[test]
    fn owner_checks_the_session_before_and_after_acquiring_the_mutex() {
        let mut c = Control::default();
        assert!(c.reserve(None, || Ok((test_lock(), Some(2)))).is_err());
        assert!(!c.can_logoff(Some(2)));
        c.reserve(None, || Ok((test_lock(), None))).unwrap();
        assert!(!c.can_logoff(None));
        c.login(3).unwrap();
        assert!(c.can_logoff(Some(3)));
        assert!(c.login(4).is_err());
        assert!(!c.can_logoff(Some(4)));
        assert!(c.attach(3).is_err());
        c.disconnect();
        c.reserve(Some(3), || panic!("retry must retain the lock"))
            .unwrap();
        assert!(c.can_logoff(Some(3)));
        c.release();
        assert_eq!(c.session(), Some(3));
        assert!(!c.can_logoff(Some(3)));
        c.clear();
        assert_eq!(c.session(), None);
    }
    #[test]
    fn reconfigure_never_transfers_an_owned_session_to_a_replacement() -> Result<()> {
        for current in [None, Some(18)] {
            let mut c = Control::default();
            c.reserve(Some(17), || Ok((test_lock(), Some(17))))?;
            assert!(c.reserve(current, || panic!("already owns lock")).is_err());
            assert_eq!(c.session(), Some(17));
            assert!(!c.can_logoff(current));
        }
        Ok(())
    }
    #[test]
    fn a_worker_observing_attachment_loss_cancels_queued_requests_even_if_the_id_returns() {
        for (current, live) in [(None, true), (Some(88), true), (Some(17), false)] {
            let active = Arc::new(AtomicBool::new(true));
            let worker = active.clone();
            assert!(attached_live(&active, 17, Some(17), |_| true));
            thread::spawn(move || {
                assert!(!attached_live(&worker, 17, current, |_| live));
            })
            .join()
            .unwrap();
            assert!(!active.load(Ordering::Acquire));
            assert!(!attached_live(&active, 17, Some(17), |_| true));
        }
    }
    #[test]
    fn attachment_loss_never_promotes_an_agent_or_silently_rebinds() {
        for current in [None, Some(2), Some(3)] {
            let mut c = Control::default();
            c.attach(2).unwrap();
            assert!(c.observe_attachment(Some(2), |_| true));
            assert!(!c.observe_attachment(current, |_| false));
            assert!(c.attached() && c.read_only(false, |_| true));
            assert!(!c.observe_attachment(Some(2), |_| true));
            assert!(!c.can_logoff(Some(2)));
            assert!(c.reserve(Some(2), || panic!()).is_err());
            assert!(c.attach(3).is_err());
        }
    }
    #[test]
    fn watch_rejects_new_work_without_revoking_an_accepted_single() {
        let mut c = Control::default();
        c.reserve(Some(17), || Ok((test_lock(), Some(17)))).unwrap();
        let mut source = None;
        c.transition(5, false, |key| {
            source = Some(key);
            (None, bridge::Ready::starting())
        });
        let source = source.unwrap();
        let in_flight = c.ready().unwrap();
        assert!(c.authorize_launch(17).unwrap().is_none());
        assert!(c.authorize_launch(18).is_err());
        let id = LaunchId {
            epoch: 5,
            serial: 13,
        };
        let mut pending = Dispatch::Single(id);
        assert!(c.accepts(source) && !c.watch_mode(true));
        c.transition(5, true, |_| panic!("watch cannot start a worker"));
        pending.watch();
        assert!(c.authorize_launch(17).is_err());
        assert!(c.watch_mode(false) && c.ready().is_none() && !c.accepts(source));
        assert!(!pending.finish(Dispatch::Single(LaunchId { serial: 12, ..id })));
        assert!(!pending.finish(Dispatch::Batch(id)));
        assert!(pending.finish(Dispatch::Single(id)));
        assert!(!pending.finish(Dispatch::Single(id)));
        drop(in_flight);
        c.transition(5, false, |_| (None, bridge::Ready::starting()));
        assert!(!c.accepts(source));
        let new = DesktopSource {
            revision: source.revision + 1,
            ..source
        };
        assert!(c.accepts(new));
        assert!(!c.accepts(DesktopSource { epoch: 4, ..new }));
        assert!(!c.accepts(DesktopSource { session: 18, ..new }));
        c.disconnect();
        assert!(!c.accepts(new));
    }
    #[test]
    fn accepted_attached_launch_survives_watch_but_not_a_session_change() -> Result<()> {
        let id = 0xC000_0000 | pid();
        let mut c = Control::default();
        c.attach(id)?;
        assert!(c.authorize_launch(id).is_err());
        let permit = bridge::InputPermit::publish(id)?;
        assert!(c.authorize_launch(id + 1).is_err());
        let admitted = c.authorize_launch(id)?.unwrap();
        drop(permit);
        assert!(c.watch_mode(false));
        assert!(c.authorize_launch(id).is_err());
        assert!(admitted.valid(id, |i| i == id));
        assert!(!admitted.valid(id, |_| false));
        assert!(!admitted.valid(id + 1, |_| panic!("wrong session")));
        assert!(!c.observe_attachment(None, |_| true));
        let _permit = bridge::InputPermit::publish(id)?;
        assert!(c.authorize_launch(id).is_err());
        Ok(())
    }
    #[test]
    fn watching_retires_batch_and_late_receipt_cannot_unlock_new_work() {
        let id = LaunchId {
            epoch: 7,
            serial: 2,
        };
        let mut d = Dispatch::Batch(id);
        d.watch();
        assert!(!d.busy());
        d = Dispatch::Single(LaunchId { serial: 3, ..id });
        assert!(!d.finish(Dispatch::Batch(id)));
        assert!(d.busy());
    }
    #[test]
    fn attached_control_is_checked_each_time_and_never_publishes() {
        let mut c = Control::default();
        c.attach(15).unwrap();
        assert!(c.attached() && c.ready().is_none());
        for enabled in [false, true, false] {
            assert_eq!(
                c.read_only(false, |id| {
                    assert_eq!(id, 15);
                    enabled
                }),
                !enabled
            );
        }
        assert!(!c.accepts(DesktopSource {
            epoch: 0,
            session: 15,
            revision: 0
        }));
    }
}
