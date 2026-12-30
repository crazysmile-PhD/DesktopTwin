//! Agent state that is independent of the GUI and of the launch worker.
use super::*;

/// Unread is distinct from an observed desktop with no child.
#[derive(Default)]
pub enum Snapshot {
    #[default]
    Unread,
    Reported {
        session: Option<u32>,
        token: String,
    },
}
impl Snapshot {
    pub fn observe(&mut self, current: Option<u32>) -> &str {
        if !matches!(self, Self::Reported { session, .. } if *session == current) {
            *self = Self::Reported {
                session: current,
                token: nonce(),
            };
        }
        match self {
            Self::Reported { token, .. } => token,
            Self::Unread => unreachable!(),
        }
    }
    pub fn saw(&self, id: u32) -> bool {
        matches!(self, Self::Reported {session:Some(seen),..} if *seen == id)
    }
    pub fn accepts(&self, intent: &ExitIntent, can_logoff: bool) -> bool {
        intent.logoff == can_logoff
            && matches!(self, Self::Reported {session,token} if *session == intent.session
            && !token.is_empty() && *token == intent.token)
    }
    // The pipe ACK may arrive after a desktop change. Consume only our
    // original ticket and never invalidate a newer snapshot on a late ACK.
    pub fn confirm(
        &mut self,
        intent: &ExitIntent,
        control: &Control,
        read: impl FnOnce() -> Result<Option<u32>>,
    ) -> bool {
        if !self.accepts(intent, control.can_logoff(intent.session)) {
            return false;
        }
        *self = Self::Unread;
        matches!(read(), Ok(current) if current == intent.session)
    }
}

/// Holding the mutex loans this receiver to exactly one request. Status
/// probes use try_lock so they never wait on a slow screenshot.
#[derive(Clone, Default)]
pub struct Receiver(Arc<Mutex<Slot<bridge::Peer>>>);
#[derive(Default)]
enum Slot<T> {
    #[default]
    Empty,
    Ready(T),
}
impl<T> Slot<T> {
    fn matches(&self, live: impl FnOnce(&T) -> bool) -> bool {
        matches!(self, Self::Ready(peer) if live(peer))
    }
    fn transact<R>(
        &mut self,
        live: impl FnOnce(&T) -> bool,
        start: impl FnOnce() -> Result<T>,
        check: impl FnOnce() -> Result<()>,
        exchange: impl FnOnce(&mut T) -> Result<R>,
    ) -> Result<R> {
        if !self.matches(live) {
            *self = Self::Empty;
            *self = Self::Ready(start()?);
        }
        check()?;
        let Self::Ready(peer) = self else {
            bail!("Receiver unavailable")
        };
        let result = exchange(peer);
        if result.is_err() {
            // A partially consumed frame cannot be used by the next caller.
            *self = Self::Empty;
        }
        result
    }
}
impl Receiver {
    pub fn ready(&self, id: Option<u32>) -> bool {
        self.0
            .try_lock()
            .is_ok_and(|slot| slot.matches(|p| Some(p.session) == id && p.process.alive()))
    }
    pub fn request(
        &self,
        id: u32,
        active: &AtomicBool,
        attached: bool,
        input: bool,
        until: Instant,
        q: &Json,
    ) -> Result<Json> {
        let mut slot = self.0.lock().map_err(|_| anyhow!("Receiver unavailable"))?;
        let connected = || -> Result<bool> {
            let current = child()?;
            Ok(if attached {
                attached_live(active, id, current, bridge::session_active)
            } else {
                current == Some(id) && active.load(Ordering::Acquire)
            })
        };
        let check = || -> Result<()> {
            ensure!(
                connected()?
                    && (!attached || !input || bridge::InputPermit::allowed(id))
                    && Instant::now() < until,
                "session or control mode changed"
            );
            Ok(())
        };
        let mut r = slot.transact(
            |p| p.session == id && p.process.alive(),
            || {
                check()?;
                bridge::launch(id, "agent", false, active)
            },
            check,
            |p| {
                p.pipe.send(q, until)?;
                p.pipe.recv(128 * 1024 * 1024, Some(until))
            },
        )?;
        ensure!(connected()?, "session changed");
        ensure!(r["ok"] == true, "{}", fstr(&r, "error"));
        Ok(r["result"].take())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn token_follows_the_reported_desktop_and_the_confirmed_operation() {
        let mut snapshot = Snapshot::Unread;
        let mut intent = ExitIntent {
            token: String::new(),
            session: None,
            logoff: false,
        };
        assert!(!snapshot.accepts(&intent, false));
        intent.token = snapshot.observe(None).to_owned();
        assert_eq!(snapshot.observe(None), intent.token);
        assert!(snapshot.accepts(&intent, false));
        assert!(!snapshot.accepts(&intent, true));
        let next = snapshot.observe(Some(5)).to_owned();
        assert!(snapshot.saw(5) && !snapshot.saw(4));
        assert!(!snapshot.accepts(&intent, false));
        intent.session = Some(5);
        assert!(!snapshot.accepts(&intent, false));
        intent.token = next;
        intent.logoff = true;
        assert!(snapshot.accepts(&intent, true));
        assert!(!snapshot.accepts(&intent, false));
        snapshot = Snapshot::Unread;
        assert!(!snapshot.accepts(&intent, true));
        assert_ne!(snapshot.observe(Some(5)), intent.token);
    }
    #[test]
    fn exit_ack_checks_the_current_desktop_once_without_consuming_a_later_token() -> Result<()> {
        let mut control = Control::default();
        control.attach(5)?;
        let mut snapshot = Snapshot::Unread;
        for seen in [None, Some(5)] {
            let ticket = |snapshot: &mut Snapshot| ExitIntent {
                token: snapshot.observe(seen).into(),
                session: seen,
                logoff: false,
            };
            let old = ticket(&mut snapshot);
            assert!(!snapshot.confirm(&old, &control, || Ok(Some(6))));
            assert!(!snapshot.confirm(&old, &control, || panic!("already consumed")));
            let unreadable = ticket(&mut snapshot);
            assert!(!snapshot.confirm(&unreadable, &control, || bail!("WTS unavailable")));
            let current = ticket(&mut snapshot);
            assert!(!snapshot.confirm(&old, &control, || panic!("stale")));
            assert!(snapshot.confirm(&current, &control, || Ok(seen)));
            assert!(!snapshot.confirm(&current, &control, || panic!("duplicate")));
        }
        let mut owner = Control::default();
        owner.simulated_owner(5, 17)?;
        let exit = ExitIntent {
            token: snapshot.observe(Some(17)).into(),
            session: Some(17),
            logoff: true,
        };
        assert!(!snapshot.confirm(&exit, &owner, || Ok(Some(18))));
        Ok(())
    }
    #[test]
    fn receiver_reuses_a_live_session_and_discards_desynchronized_pipes() {
        let mut slot = Slot::Empty;
        assert_eq!(
            slot.transact(|_| false, || Ok(5), || Ok(()), |p| Ok(*p))
                .unwrap(),
            5
        );
        assert_eq!(
            slot.transact(|p| *p == 5, || panic!(), || Ok(()), |p| Ok(*p))
                .unwrap(),
            5
        );
        let denied: Result<()> =
            slot.transact(|_| true, || panic!(), || bail!("revoked"), |_| panic!());
        assert!(denied.is_err() && slot.matches(|p| *p == 5));
        let broken: Result<()> = slot.transact(
            |p| *p == 6,
            || Ok(6),
            || Ok(()),
            |p| {
                assert_eq!(*p, 6);
                bail!("EOF")
            },
        );
        assert!(broken.is_err() && matches!(slot, Slot::Empty));
        let absent: Result<()> = slot.transact(
            |_| true,
            || bail!("failed to start"),
            || panic!(),
            |_| panic!(),
        );
        assert!(absent.is_err() && matches!(slot, Slot::Empty));
        let cell = Receiver::default();
        let _borrowed = cell.0.lock().unwrap();
        assert!(!cell.ready(Some(5)));
    }
}
