//! The OS owns focus and visibility. Observe them again after every window
//! request, independently of the RDP connection and control lease.
use crate::{
    common::*,
    lifecycle::Role,
    settings::{Position, Window},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visibility {
    Hidden,
    Minimized,
    Background,
    Foreground,
}
impl Visibility {
    fn observe(visible: bool, iconic: bool, foreground: bool) -> Self {
        if !visible {
            Self::Hidden
        } else if iconic {
            Self::Minimized
        } else if foreground {
            Self::Foreground
        } else {
            Self::Background
        }
    }
    pub fn read(h: HWND) -> Self {
        unsafe {
            Self::observe(
                IsWindowVisible(h) != 0,
                IsIconic(h) != 0,
                GetForegroundWindow() == h,
            )
        }
    }
    pub fn save_position(self, role: Role, maximized: bool) -> bool {
        role == Role::Gui && !maximized && matches!(self, Self::Foreground | Self::Background)
    }
}
pub enum Request {
    Activate,
    Hide,
    Minimize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Windowed {
    Normal,
    Small,
}
impl Windowed {
    pub fn slot(self, window: &mut Window) -> &mut Option<Position> {
        match self {
            Self::Normal => &mut window.normal_position,
            Self::Small => &mut window.small_position,
        }
    }
}

pub enum Frame {
    Windowed(Windowed),
    Full {
        previous: RECT,
        restore: Windowed,
        toolbar: Toolbar,
    },
}
impl Frame {
    pub fn new(small: bool) -> Self {
        Self::Windowed(if small {
            Windowed::Small
        } else {
            Windowed::Normal
        })
    }
    pub fn full(&self) -> bool {
        matches!(self, Self::Full { .. })
    }
    pub fn toggle_size(&mut self) -> bool {
        let Self::Windowed(mode) = self else {
            return false;
        };
        *mode = match mode {
            Windowed::Normal => Windowed::Small,
            Windowed::Small => Windowed::Normal,
        };
        *mode == Windowed::Small
    }
    pub fn enter(&mut self, previous: RECT, now: Instant) {
        if let Self::Windowed(restore) = *self {
            *self = Self::Full {
                previous,
                restore,
                toolbar: Toolbar::Shown(now + ms(6000)),
            };
        }
    }
    pub fn leave(&mut self) -> Option<RECT> {
        if let Self::Full {
            previous, restore, ..
        } = *self
        {
            *self = Self::Windowed(restore);
            Some(previous)
        } else {
            None
        }
    }
    pub fn shown(&self) -> bool {
        !matches!(
            self,
            Self::Full {
                toolbar: Toolbar::Hidden(_),
                ..
            }
        )
    }
    pub fn reveal(&mut self, now: Instant) {
        if let Self::Full { toolbar, .. } = self {
            // Let the next sample decide whether to show and relayout the bar.
            *toolbar = match toolbar {
                Toolbar::Shown(_) => Toolbar::Shown(now + ms(6000)),
                Toolbar::Hidden(_) => Toolbar::Hidden(now + ms(6000)),
            };
        }
    }
}

/// The deadline also survives a brief focus loss. Losing focus hides a
/// pinned bar, and no pointer polling is needed until focus returns.
pub enum Toolbar {
    Shown(Instant),
    Hidden(Instant),
}
#[derive(Debug, PartialEq, Eq)]
pub struct BarUpdate {
    pub changed: bool,
    pub delay: u32,
}
impl Toolbar {
    pub fn sample(
        &mut self,
        now: Instant,
        foreground: bool,
        pinned: bool,
        near_edge: impl FnOnce(i32) -> bool,
    ) -> BarUpdate {
        let was = matches!(self, Self::Shown(_));
        let mut until = match *self {
            Self::Shown(t) | Self::Hidden(t) => t,
        };
        let poll = foreground && !pinned;
        if poll && near_edge(if was { 50 } else { 6 }) {
            until = now + ms(6000)
        }
        let show = foreground && (pinned || now < until);
        *self = if show {
            Self::Shown(until)
        } else {
            Self::Hidden(until)
        };
        BarUpdate {
            changed: was != show,
            delay: if poll { 150 } else { 0 },
        }
    }
}

/// Modal commands must finish (including cancel/error) before a fresh
/// foreground check can re-arm relative input.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interaction {
    #[default]
    Available,
    Modal,
}
impl Interaction {
    pub fn available(self, enabled: bool) -> bool {
        self == Self::Available && enabled
    }
    pub fn poll(self, enabled: bool, focused: bool, watch: bool) -> bool {
        self.available(enabled) && focused && !watch
    }
    pub fn enter(&mut self) {
        *self = Self::Modal
    }
    pub fn resume(&mut self) {
        *self = Self::Available
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn leaving_a_modal_prompt_rechecks_control_focus_and_enabled_state() {
        let mut s = Interaction::default();
        assert!(s.poll(true, true, false));
        s.enter();
        assert!(!s.available(true) && !s.poll(true, true, false));
        s.resume();
        assert!(!s.poll(false, true, false));
        assert!(!s.poll(true, false, false));
        assert!(!s.poll(true, true, true));
        assert!(s.poll(true, true, false));
    }
    #[test]
    fn focus_cannot_override_hidden_minimized_or_agent_position_rules() {
        for (visible, iconic, active, expected) in [
            (false, false, true, Visibility::Hidden),
            (true, true, true, Visibility::Minimized),
            (true, false, false, Visibility::Background),
            (true, false, true, Visibility::Foreground),
        ] {
            let v = Visibility::observe(visible, iconic, active);
            assert_eq!(v, expected);
            assert_eq!(v.save_position(Role::Gui, false), visible && !iconic);
            assert!(!v.save_position(Role::Agent, false));
            assert!(!v.save_position(Role::Gui, true));
        }
    }
    #[test]
    fn fullscreen_restores_the_original_bounds_and_separate_size_slots() {
        let t = Instant::now();
        let mut f = Frame::new(false);
        let mut w = Window::default();
        let Frame::Windowed(mode) = f else { panic!() };
        *mode.slot(&mut w) = Some(Position { left: 80, top: 10 });
        assert!(f.toggle_size());
        f.enter(
            RECT {
                left: 100,
                top: 20,
                right: 500,
                bottom: 200,
            },
            t,
        );
        f.enter(RECT::default(), t);
        assert!(f.full() && f.shown());
        assert_eq!(f.leave().unwrap().left, 100);
        let Frame::Windowed(mode) = f else { panic!() };
        assert_eq!(mode, Windowed::Small);
        assert!(mode.slot(&mut w).is_none());
        assert!(!f.toggle_size());
        assert_eq!(w.normal_position.unwrap().left, 80);
        assert!(f.leave().is_none());
    }
    #[test]
    fn toolbar_uses_two_edge_bands_and_stops_polling_on_focus_loss() {
        let t = Instant::now();
        let mut bar = Toolbar::Shown(t + ms(6000));
        assert_eq!(
            bar.sample(t + ms(5999), true, false, |_| false),
            BarUpdate {
                changed: false,
                delay: 150
            }
        );
        assert!(
            bar.sample(t + ms(6000), true, false, |n| {
                assert_eq!(n, 50);
                false
            })
            .changed
        );
        assert!(
            !bar.sample(t + ms(6001), true, false, |n| {
                assert_eq!(n, 6);
                false
            })
            .changed
        );
        assert!(bar.sample(t + ms(6100), true, false, |_| true).changed);
        assert_eq!(
            bar.sample(t + ms(6200), false, true, |_| panic!()),
            BarUpdate {
                changed: true,
                delay: 0
            }
        );
        assert!(bar.sample(t + ms(6210), true, false, |_| false).changed);
        assert_eq!(
            bar.sample(t + ms(13000), true, true, |_| panic!()),
            BarUpdate {
                changed: false,
                delay: 0
            }
        );
    }
}
