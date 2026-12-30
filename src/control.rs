//! Runtime authority is separate from the saved watch-mode preference.
//! Only a controlling owner publishes a permit. Attached agents recheck
//! that permit on every write. A single launch belongs to the connection,
//! while unsolicited desktop notifications belong to one control interval.
use crate::{bridge, common::*};

#[derive(Default)]
pub struct Control {
    revision: u64,
    state: Access,
}

#[derive(Default)]
enum Access {
    #[default]
    Offline,
    Watch,
    Owner {
        source: DesktopSource,
        _permit: Option<bridge::InputPermit>,
        ready: bridge::Ready,
    },
    Attached(u32),
}

impl Control {
    pub fn attach(&mut self, id: u32) {
        self.state = Access::Attached(id);
    }
    pub fn attached(&self) -> bool {
        matches!(self.state, Access::Attached(_))
    }
    pub fn disconnect(&mut self) {
        self.state = Access::Offline;
    }
    pub fn watch_mode(&self, preference: bool) -> bool {
        self.read_only(preference, bridge::InputPermit::allowed)
    }
    fn read_only(&self, preference: bool, permitted: impl FnOnce(u32) -> bool) -> bool {
        match self.state {
            Access::Offline => preference,
            Access::Attached(id) => !permitted(id),
            Access::Watch => true,
            Access::Owner { .. } => false,
        }
    }
    pub fn owner(
        &mut self,
        session: u32,
        epoch: u64,
        watch: bool,
        active: Arc<AtomicBool>,
        mail: Mail,
    ) {
        self.transition(session, epoch, watch, |source| {
            let permit = bridge::InputPermit::publish(session)
                .map_err(|e| log(format!("附加控制端仅可查看 {e:#}")))
                .ok();
            let ready = bridge::prepare(source, active, mail);
            (permit, ready)
        })
    }
    fn transition(
        &mut self,
        session: u32,
        epoch: u64,
        watch: bool,
        prepare: impl FnOnce(DesktopSource) -> (Option<bridge::InputPermit>, bridge::Ready),
    ) {
        // Drop the old permit before publishing another event with the same name.
        self.state = Access::Watch;
        if !watch {
            self.revision = self.revision.wrapping_add(1);
            let source = DesktopSource {
                epoch,
                session,
                revision: self.revision,
            };
            let (permit, ready) = prepare(source);
            self.state = Access::Owner {
                source,
                _permit: permit,
                ready,
            };
        }
    }
    pub fn ready(&self) -> Option<bridge::Ready> {
        match &self.state {
            Access::Owner { ready, .. } => Some(ready.clone()),
            _ => None,
        }
    }
    pub fn accepts(&self, event: DesktopSource) -> bool {
        matches!(self.state, Access::Owner {source,..} if event == source)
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

    #[test]
    fn watch_rejects_new_work_without_revoking_an_accepted_single() {
        let mut c = Control::default();
        let mut source = None;
        c.transition(17, 5, false, |key| {
            source = Some(key);
            (None, bridge::Ready::starting())
        });
        let source = source.unwrap();
        let in_flight = c.ready().unwrap();
        let id = LaunchId {
            epoch: 5,
            serial: 13,
        };
        let mut pending = Dispatch::Single(id);
        assert!(c.accepts(source) && !c.watch_mode(true));
        c.transition(17, 5, true, |_| panic!("watch cannot start a worker"));
        pending.watch();
        assert!(c.watch_mode(false) && c.ready().is_none() && !c.accepts(source));
        assert!(!pending.finish(Dispatch::Single(LaunchId { serial: 12, ..id })));
        assert!(!pending.finish(Dispatch::Batch(id)));
        assert!(pending.finish(Dispatch::Single(id)));
        assert!(!pending.finish(Dispatch::Single(id)));
        drop(in_flight);
        c.transition(17, 5, false, |_| (None, bridge::Ready::starting()));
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
        c.attach(15);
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
