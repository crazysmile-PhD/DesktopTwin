/// The host and workers share these wire names. Only the window observation
/// subset is accepted on the notification pipe.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LaunchState {
    #[default]
    Idle,
    Starting,
    ApprovalRequired,
    Preparing,
    Focused,
    Skipped,
    Failed,
    HypWaiting,
    HypAdmin,
    HypWindow,
    HypUnknown,
    Waiting,
    Slow,
    Timeout,
    Visible,
    Background,
    Handoff,
    Minimized,
    Offscreen,
    Hung,
    Unresponsive,
    Exited,
    Unknown,
}

impl LaunchState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "",
            Self::Starting => "starting",
            Self::ApprovalRequired => "approvalRequired",
            Self::Preparing => "preparing",
            Self::Focused => "focused",
            Self::Skipped => "skipped",
            Self::Failed => "failed",
            Self::HypWaiting => "hypWaiting",
            Self::HypAdmin => "hypAdmin",
            Self::HypWindow => "hypWindow",
            Self::HypUnknown => "hypUnknown",
            Self::Waiting => "waiting",
            Self::Slow => "slow",
            Self::Timeout => "timeout",
            Self::Visible => "visible",
            Self::Background => "background",
            Self::Handoff => "handoff",
            Self::Minimized => "minimized",
            Self::Offscreen => "offscreen",
            Self::Hung => "hung",
            Self::Unresponsive => "unresponsive",
            Self::Exited => "exited",
            Self::Unknown => "unknown",
        }
    }
    pub fn worker(wire: &str) -> Option<Self> {
        use LaunchState::*;
        [
            HypWaiting,
            HypAdmin,
            HypWindow,
            HypUnknown,
            Waiting,
            Slow,
            Timeout,
            Visible,
            Background,
            Handoff,
            Minimized,
            Offscreen,
            Hung,
            Unresponsive,
            Exited,
            Unknown,
        ]
        .into_iter()
        .find(|state| state.as_str() == wire)
    }
    pub fn valid_report(self, done: bool) -> bool {
        use LaunchState::*;
        match self {
            Visible | Background | Offscreen | Unknown => true,
            Waiting | Slow | Hung | HypWaiting => !done,
            Timeout | Unresponsive | Exited | Handoff | Minimized | HypWindow | HypAdmin
            | HypUnknown => done,
            _ => false,
        }
    }
    pub fn displayed(self) -> bool {
        matches!(
            self,
            Self::Visible | Self::Background | Self::Focused | Self::HypWindow | Self::Handoff
        )
    }
    pub fn pending(self) -> bool {
        matches!(
            self,
            Self::Waiting | Self::Slow | Self::Hung | Self::HypWaiting
        )
    }
    pub fn hides_pid(self) -> bool {
        matches!(
            self,
            Self::Handoff
                | Self::HypWaiting
                | Self::HypWindow
                | Self::HypAdmin
                | Self::HypUnknown
                | Self::ApprovalRequired
        )
    }
}
impl std::fmt::Display for LaunchState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}
