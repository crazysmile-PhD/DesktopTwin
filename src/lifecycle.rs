//! Process admission, connection attempts and shutdown policy. No Win32 work
//! happens here. The UI performs the effects selected by these transitions.
use crate::common::{Arc, AtomicBool, Instant, Ordering, ms};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    Gui,
    Agent,
}
#[derive(Debug, Eq, PartialEq)]
pub enum Entry {
    Run,
    Elevate,
    ActivateExisting,
}
impl Role {
    pub fn agent(self) -> bool {
        self == Self::Agent
    }
    pub fn entry(self, elevated: bool, existing: bool) -> Entry {
        match self {
            Self::Agent => Entry::Run,
            Self::Gui if !elevated => Entry::Elevate,
            Self::Gui if existing => Entry::ActivateExisting,
            Self::Gui => Entry::Run,
        }
    }
    pub fn consent(self, saved: bool, once: bool) -> Consent {
        match (saved, once, self) {
            (true, _, _) => Consent::Remembered,
            (_, true, _) => Consent::ThisRequest,
            (_, _, Role::Gui) => Consent::Confirm,
            (_, _, Role::Agent) => Consent::NeedsOptIn,
        }
    }
}
#[derive(Debug, Eq, PartialEq)]
pub enum Consent {
    Remembered,
    ThisRequest,
    Confirm,
    NeedsOptIn,
}
#[derive(Debug, Eq, PartialEq)]
pub enum Feature {
    Enabled,
    Enable,
    NeedsAdmin,
}
impl Feature {
    pub fn check(enabled: bool, elevated: impl FnOnce() -> bool) -> Self {
        if enabled {
            Self::Enabled
        } else if elevated() {
            Self::Enable
        } else {
            Self::NeedsAdmin
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Process {
    Running,
    ExitRequested,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AutoStart {
    Off,
    Pending,
}
impl AutoStart {
    pub fn new(role: Role, reconfigure: bool, child: Option<u32>) -> Self {
        if (role, reconfigure, child) == (Role::Gui, false, None) {
            Self::Pending
        } else {
            Self::Off
        }
    }
    pub fn observe(&mut self, child: Option<u32>) {
        if child.is_some() {
            *self = Self::Off;
        }
    }
    pub fn consume(&mut self) -> bool {
        std::mem::replace(self, Self::Off) == Self::Pending
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CloseKind {
    Exit,
    Disable,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Close {
    pub kind: CloseKind,
    pub session: Option<u32>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    Idle,
    Drain(Instant),
    Wait(Instant),
    Connecting(Instant),
    Live,
    Closing(Close),
    // A timeout is ambiguous: do not reconnect to the ID still logging off.
    Failure { waiting_for: Option<u32> },
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Due {
    Ignore,
    Advance,
    Retry,
    Timeout,
    Rearm(u32),
}
#[derive(Debug, Eq, PartialEq)]
pub enum Logoff {
    Stale,
    Disabled,
    Exit,
    Failed(String),
}
impl Phase {
    pub fn logoff(&mut self, reply: Result<(), String>) -> Logoff {
        let Self::Closing(close) = *self else {
            return Logoff::Stale;
        };
        match reply {
            Ok(()) if close.kind == CloseKind::Exit => Logoff::Exit,
            Ok(()) => {
                *self = Self::Idle;
                Logoff::Disabled
            }
            Err(message) => {
                // A definite negative reply is different from a timeout.
                *self = Self::Failure { waiting_for: None };
                Logoff::Failed(message)
            }
        }
    }
    pub fn closing(self) -> bool {
        matches!(self, Self::Closing(_))
    }
    pub fn connecting(self) -> bool {
        matches!(self, Self::Connecting(_))
    }
    pub fn failed(self) -> bool {
        matches!(self, Self::Failure { .. })
    }
    pub fn can_start(self) -> bool {
        self == Self::Idle || self.failed()
    }
    pub fn fail(self) -> Self {
        let waiting_for = match self {
            Self::Closing(close) => close.session,
            Self::Failure { waiting_for } => waiting_for,
            _ => None,
        };
        Self::Failure { waiting_for }
    }
    pub fn check_previous(&mut self, current: Option<u32>) -> bool {
        if let Self::Failure { waiting_for } = self {
            if waiting_for.is_some() && *waiting_for == current {
                return false;
            }
            *waiting_for = None;
        }
        true
    }
    pub fn due(self, now: Instant) -> Due {
        match self {
            Self::Drain(_) => Due::Advance,
            Self::Wait(at) | Self::Connecting(at) if now < at => {
                Due::Rearm((at - now).as_millis() as u32 + 1)
            }
            Self::Wait(_) => Due::Retry,
            Self::Connecting(_) => Due::Timeout,
            _ => Due::Ignore,
        }
    }
    pub fn public(self, logged_in: bool) -> &'static str {
        match self {
            Self::Closing(_) => "closing",
            Self::Failure { .. } => "error",
            Self::Idle => "idle",
            Self::Live if logged_in => "ready",
            Self::Live => "error",
            Self::Connecting(_) | Self::Wait(_) | Self::Drain(_) => "connecting",
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum RdpSlot {
    Fresh,
    Used,
}
#[derive(Debug, Eq, PartialEq)]
pub enum Advance {
    Wait,
    Expired,
    UseInitial,
    Replace,
}
impl RdpSlot {
    pub fn advance(&self, connected: i32, deadline: Instant, now: Instant) -> Advance {
        match (connected, self) {
            (0, Self::Fresh) => Advance::UseInitial,
            (0, Self::Used) => Advance::Replace,
            _ if now >= deadline => Advance::Expired,
            _ => Advance::Wait,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Retry {
    Ignore,
    Backoff(u32),
    Exhausted,
}
pub struct Attempts {
    delays: &'static [u32],
    used: usize,
}
impl Attempts {
    pub fn new(reconfigure: bool) -> Self {
        Self {
            delays: if reconfigure {
                &[2000, 4000, 8000]
            } else {
                &[4000]
            },
            used: 0,
        }
    }
    pub fn number(&self) -> usize {
        self.used + 1
    }
    pub fn retry(&mut self, phase: &mut Phase, now: Instant) -> Retry {
        if !phase.connecting() {
            return Retry::Ignore;
        }
        let Some(&delay) = self.delays.get(self.used) else {
            return Retry::Exhausted;
        };
        self.used += 1;
        *phase = Phase::Wait(now + ms(delay as u64));
        Retry::Backoff(delay)
    }
}

/// Each active generation owns one cancellation flag. Retired flags are
/// never switched on again, even when Windows recycles a session ID.
#[derive(Default)]
pub struct Generation {
    epoch: u64,
    activity: Activity,
}
#[derive(Default)]
enum Activity {
    #[default]
    Inactive,
    Active(Arc<AtomicBool>),
}
impl Generation {
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
    pub fn start(&mut self) {
        if matches!(self.activity, Activity::Inactive) {
            self.activity = Activity::Active(Arc::new(AtomicBool::new(true)));
        }
    }
    pub fn active(&self) -> Option<Arc<AtomicBool>> {
        match &self.activity {
            Activity::Inactive => None,
            Activity::Active(token) => Some(token.clone()),
        }
    }
    pub fn cancel(&mut self) {
        if let Activity::Active(token) = std::mem::take(&mut self.activity) {
            token.store(false, Ordering::Release);
        }
    }
    pub fn invalidate(&mut self) {
        self.cancel();
        self.epoch = self.epoch.wrapping_add(1);
    }
}
impl Drop for Generation {
    fn drop(&mut self) {
        self.cancel()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalidation_and_drop_revoke_only_the_original_work() {
        let mut generation = Generation::default();
        assert!(generation.active().is_none());
        generation.invalidate();
        generation.start();
        let old = generation.active().unwrap();
        let epoch = generation.epoch();
        generation.invalidate();
        assert_ne!(generation.epoch(), epoch);
        generation.start();
        let current = generation.active().unwrap();
        assert!(!old.load(Ordering::Acquire));
        assert!(current.load(Ordering::Acquire));
        generation.cancel();
        assert!(!current.load(Ordering::Acquire));
        generation.start();
        let last = generation.active().unwrap();
        drop(generation);
        assert!(!last.load(Ordering::Acquire));
    }
    #[test]
    fn singleton_and_consent_are_separate_for_agents() {
        assert_eq!(Role::Gui.entry(false, true), Entry::Elevate);
        assert_eq!(Role::Gui.entry(true, true), Entry::ActivateExisting);
        assert_eq!(Role::Agent.entry(false, true), Entry::Run);
        assert_eq!(Role::Agent.consent(false, false), Consent::NeedsOptIn);
        assert_eq!(Role::Gui.consent(false, false), Consent::Confirm);
        for role in [Role::Gui, Role::Agent] {
            assert_eq!(role.consent(false, true), Consent::ThisRequest);
            assert_eq!(role.consent(true, false), Consent::Remembered);
        }
        assert_eq!(Feature::check(true, || panic!()), Feature::Enabled);
        assert_eq!(Feature::check(false, || false), Feature::NeedsAdmin);
        assert_eq!(Feature::check(false, || true), Feature::Enable);
    }
    #[test]
    fn auto_launch_is_consumed_once_and_cannot_survive_an_existing_session() {
        for (role, reconfigure, id) in [
            (Role::Agent, false, None),
            (Role::Gui, true, None),
            (Role::Gui, false, Some(2)),
        ] {
            assert!(!AutoStart::new(role, reconfigure, id).consume());
        }
        let mut intent = AutoStart::new(Role::Gui, false, None);
        let mut second = intent;
        assert!(intent.consume());
        assert!(!intent.consume());
        second.observe(Some(3));
        second.observe(None);
        assert!(!second.consume());
    }
    #[test]
    fn draining_waits_for_a_confirmed_zero_even_after_a_read_error() {
        let t = Instant::now();
        assert_eq!(RdpSlot::Fresh.advance(0, t, t), Advance::UseInitial);
        assert_eq!(RdpSlot::Used.advance(0, t, t), Advance::Replace);
        assert_eq!(RdpSlot::Used.advance(-1, t + ms(1), t), Advance::Wait);
        assert_eq!(RdpSlot::Used.advance(1, t, t), Advance::Expired);
    }
    #[test]
    fn retry_budget_ignores_duplicates_and_early_deliveries() {
        let t = Instant::now();
        for (reconfigure, expected) in [(false, vec![4000]), (true, vec![2000, 4000, 8000])] {
            let mut attempts = Attempts::new(reconfigure);
            let mut phase = Phase::Connecting(t + ms(60000));
            for delay in expected {
                assert_eq!(attempts.retry(&mut phase, t), Retry::Backoff(delay));
                assert_eq!(attempts.retry(&mut phase, t), Retry::Ignore);
                assert!(matches!(phase.due(t), Due::Rearm(_)));
                assert_eq!(phase.due(t + ms(delay as u64)), Due::Retry);
                phase = Phase::Connecting(t + ms(60000));
            }
            assert_eq!(attempts.retry(&mut phase, t), Retry::Exhausted);
            assert_eq!(phase.due(t + ms(60000)), Due::Timeout);
            assert_eq!(Phase::Live.due(t), Due::Ignore);
        }
    }
    #[test]
    fn logoff_replies_do_not_override_a_timeout_or_a_later_connection() {
        let closing = |kind| {
            Phase::Closing(Close {
                kind,
                session: Some(7),
            })
        };
        let mut phase = closing(CloseKind::Disable);
        assert_eq!(phase.logoff(Ok(())), Logoff::Disabled);
        assert_eq!(phase, Phase::Idle);
        assert_eq!(phase.logoff(Ok(())), Logoff::Stale);
        assert_eq!(closing(CloseKind::Exit).logoff(Ok(())), Logoff::Exit);
        let mut failed = closing(CloseKind::Exit);
        assert_eq!(failed.logoff(Err("no".into())), Logoff::Failed("no".into()));
        assert!(failed.failed() && failed.check_previous(Some(7)));
        let mut timeout = closing(CloseKind::Disable).fail();
        assert_eq!(timeout.logoff(Ok(())), Logoff::Stale);
        assert!(!timeout.check_previous(Some(7)));
        assert_eq!(Phase::Live.logoff(Err("no".into())), Logoff::Stale);
    }
    #[test]
    fn timed_out_logoff_blocks_only_the_same_session() {
        let mut stale = Phase::Closing(Close {
            kind: CloseKind::Exit,
            session: Some(4),
        })
        .fail();
        assert!(!stale.check_previous(Some(4)));
        stale = stale.fail();
        assert!(!stale.check_previous(Some(4)));
        assert!(stale.check_previous(None));
        assert!(stale.check_previous(Some(4)));
        assert!(Phase::Live.fail().check_previous(Some(4)));
        assert_eq!(Phase::Live.public(false), "error");
        assert_eq!(Phase::Live.public(true), "ready");
    }
}
