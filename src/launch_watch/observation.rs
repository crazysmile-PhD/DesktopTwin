use super::*;
use LaunchState::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Report {
    Observing(LaunchState),
    Done(LaunchState),
}
use Report::*;
impl Report {
    pub fn parts(self) -> (LaunchState, bool) {
        match self {
            Observing(state) => (state, false),
            Done(state) => (state, true),
        }
    }
}

#[derive(Default)]
pub(super) enum Visibility {
    #[default]
    Searching,
    Settling {
        since: Duration,
        last: LaunchState,
    },
    Finished(LaunchState),
}
impl Visibility {
    pub fn searching(&self) -> bool {
        matches!(self, Self::Searching)
    }
    pub fn switched_away(&self, state: LaunchState) -> bool {
        state == Background && matches!(self, Self::Settling { last: Visible, .. })
    }
    pub fn sample(&mut self, state: LaunchState, elapsed: Duration, button: bool) -> Report {
        if let Self::Finished(result) = *self {
            return Done(result);
        }
        let expired = elapsed >= WINDOW_TIMEOUT;
        let report = match state {
            Background if self.switched_away(state) => Done(Visible),
            Visible | Background => {
                let since = match *self {
                    Self::Settling { since, .. } => since,
                    _ => elapsed,
                };
                let interval = ms(if button { 12000 } else { 7500 });
                if expired || elapsed.saturating_sub(since) >= interval {
                    Done(state)
                } else {
                    *self = Self::Settling { since, last: state };
                    Observing(state)
                }
            }
            Waiting if expired => Done(Timeout),
            Waiting if elapsed >= ms(3000) => Observing(Slow),
            Hung if expired => Done(Unresponsive),
            Minimized | Exited | Handoff => Done(state),
            _ if expired => Done(state),
            _ => Observing(state),
        };
        match report {
            Done(result) => *self = Self::Finished(result),
            Observing(Visible | Background) => {}
            Observing(_) => *self = Self::Searching,
        }
        report
    }
}

#[derive(Default)]
pub(super) enum Core {
    #[default]
    Missing,
    Candidate {
        process: (u32, u64),
        since: Duration,
    },
    Finished(LaunchState),
}
impl Core {
    pub fn sample(
        &mut self,
        visible: Option<(u32, u64)>,
        exited: bool,
        admin: bool,
        elapsed: Duration,
    ) -> Report {
        if let Self::Finished(result) = *self {
            return Done(result);
        }
        match visible {
            Some(id) if matches!(*self, Self::Candidate{process,..} if process==id) => {}
            Some(process) => {
                *self = Self::Candidate {
                    process,
                    since: elapsed,
                }
            }
            None => *self = Self::Missing,
        }
        let result = match *self {
            Self::Candidate { since, .. }
                if elapsed.min(WINDOW_TIMEOUT).saturating_sub(since) >= ms(500) =>
            {
                HypWindow
            }
            Self::Missing if exited && !admin && elapsed >= ms(1500) => HypAdmin,
            _ if elapsed >= WINDOW_TIMEOUT => HypUnknown,
            _ => return Observing(HypWaiting),
        };
        *self = Self::Finished(result);
        Done(result)
    }
}

/// No button may be rebuilt after the user dismisses it. A failed create
/// never presented a button, so a later eligible sample can try again.
pub(super) enum Offer<T> {
    Available,
    Showing(T),
    Spent,
}
impl<T> Offer<T> {
    pub fn update(&mut self, eligible: bool, create: impl FnOnce() -> Option<T>) {
        match (&*self, eligible) {
            (Self::Available, true) => {
                if let Some(button) = create() {
                    *self = Self::Showing(button)
                }
            }
            (Self::Showing(_), false) => *self = Self::Spent,
            _ => {}
        }
    }
    pub fn showing(&self) -> bool {
        matches!(self, Self::Showing(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_transient_stall_resets_stability_but_not_the_total_deadline() {
        let mut v = Visibility::default();
        assert_eq!(v.sample(Visible, ms(300), false), Observing(Visible));
        assert_eq!(v.sample(Hung, ms(6000), false), Observing(Hung));
        assert!(v.searching());
        assert_eq!(v.sample(Visible, ms(7000), false), Observing(Visible));
        assert_eq!(v.sample(Visible, ms(14499), false), Observing(Visible));
        assert_eq!(v.sample(Visible, ms(14500), false), Done(Visible));
        assert_eq!(v.sample(Hung, ms(15000), false), Done(Visible));
        let mut late = Visibility::default();
        assert_eq!(
            late.sample(Background, ms(29999), true),
            Observing(Background)
        );
        assert_eq!(late.sample(Background, ms(30000), true), Done(Background));
    }
    #[test]
    fn focus_deadline_user_switch_and_one_shot_button_are_independent() {
        let ticket = Ticket {
            serial: 2,
            previous: Some(41),
        };
        assert_eq!(ticket.focus(2, true, ms(2999)), Some(41));
        assert_eq!(ticket.focus(2, true, ms(3000)), None);
        assert_eq!(ticket.focus(3, true, ms(10)), None);
        assert_eq!(ticket.focus(2, false, ms(10)), None);
        let mut v = Visibility::default();
        assert_eq!(v.sample(Visible, ms(15), false), Observing(Visible));
        assert_eq!(v.sample(Background, ms(50), false), Done(Visible));
        let mut button = Offer::Available;
        button.update(true, || None);
        assert!(!button.showing());
        button.update(true, || Some(1));
        button.update(true, || panic!());
        let mut background = Visibility::default();
        for t in [0, 7500, 11999] {
            assert_eq!(
                background.sample(Background, ms(t), button.showing()),
                Observing(Background)
            );
        }
        assert_eq!(
            background.sample(Background, ms(12000), button.showing()),
            Done(Background)
        );
        button.update(false, || panic!());
        button.update(true, || panic!());
        assert!(!button.showing());
    }
    #[test]
    fn the_same_pid_with_a_different_creation_time_resets_core_stability() {
        let mut core = Core::default();
        for (created, elapsed) in [(11, 0), (12, 490), (12, 500), (12, 989)] {
            assert_eq!(
                core.sample(Some((5, created)), false, true, ms(elapsed)),
                Observing(HypWaiting)
            );
        }
        assert_eq!(
            core.sample(Some((5, 12)), false, true, ms(990)),
            Done(HypWindow)
        );
        assert_eq!(core.sample(None, true, false, ms(4000)), Done(HypWindow));
        let mut missing = Core::default();
        assert_eq!(missing.sample(None, true, false, ms(1500)), Done(HypAdmin));
        assert_eq!(
            missing.sample(Some((5, 12)), false, true, ms(2000)),
            Done(HypAdmin)
        );
    }
    #[test]
    fn the_core_must_stabilize_before_the_original_deadline() {
        let mut core = Core::default();
        assert_eq!(
            core.sample(None, true, false, ms(1499)),
            Observing(HypWaiting)
        );
        assert_eq!(core.sample(None, true, false, ms(1500)), Done(HypAdmin));
        let mut core = Core::default();
        assert_eq!(
            core.sample(Some((5, 12)), true, false, ms(29500)),
            Observing(HypWaiting)
        );
        assert_eq!(
            core.sample(Some((5, 12)), true, false, ms(30001)),
            Done(HypWindow)
        );
        assert_eq!(
            Core::default().sample(Some((6, 13)), true, false, ms(30002)),
            Done(HypUnknown)
        );
    }
}
