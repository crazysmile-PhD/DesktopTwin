//! Capture policy is local to the UI thread. Suspending polling releases the
//! device, but does not revoke a user's explicit Ctrl+Alt release.
use super::*;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum Gate {
    #[default]
    Eligible,
    ManualRelease,
    Rearming(u8),
    Pressed(u8),
}
impl Gate {
    pub fn button(&mut self, button: i32, down: bool) {
        let bit = 1 << button;
        let mask = match *self {
            Self::Pressed(mask) | Self::Rearming(mask) => mask,
            _ if !down => return, // an unmatched up does not clear Ctrl+Alt
            _ => 0,
        };
        let next = if down { mask | bit } else { mask & !bit };
        *self = if next == 0 {
            Self::Eligible
        } else if matches!(self, Self::ManualRelease | Self::Rearming(_)) {
            Self::Rearming(next)
        } else {
            Self::Pressed(next)
        };
    }
    pub fn release_buttons(&mut self) {
        // Cancellation is not a matching button-up over the RDP surface.
        *self = match *self {
            Self::Pressed(_) => Self::Eligible,
            Self::Rearming(_) => Self::ManualRelease,
            other => other,
        };
    }
}

#[derive(Default)]
pub(super) enum Capture<R> {
    #[default]
    Off,
    Polling,
    Captured(R),
}
impl<R> Capture<R> {
    pub fn captured(&self) -> bool {
        matches!(self, Self::Captured(_))
    }
    pub fn polling(&self) -> bool {
        !matches!(self, Self::Off)
    }
    // Return true only when an active capture loses its input lease.
    pub fn sample(
        &mut self,
        gate: Gate,
        hidden: bool,
        over: bool,
        alt: bool,
        register: impl FnOnce() -> Option<R>,
    ) -> bool {
        let wants_capture = hidden
            && over
            && !alt
            && match gate {
                Gate::Eligible => true,
                Gate::ManualRelease | Gate::Rearming(_) => false,
                Gate::Pressed(_) => self.captured(),
            };
        let had = self.captured();
        if !wants_capture {
            *self = Self::Polling;
        } else if !had {
            *self = register().map_or(Self::Polling, Self::Captured);
        }
        had && !self.captured()
    }
    pub fn release(&mut self) {
        if self.captured() {
            *self = Self::Polling;
        }
    }
}

#[derive(Default)]
enum Axis {
    #[default]
    Relative,
    Absolute(i32, i32),
}
impl Axis {
    fn delta(&mut self, next: Self, relative: (i32, i32)) -> (i32, i32) {
        let result = match (&*self, &next) {
            (_, Self::Relative) => relative,
            (Self::Absolute(x, y), Self::Absolute(a, b)) => (a - x, b - y),
            (Self::Relative, Self::Absolute(..)) => (0, 0),
        };
        *self = next;
        result
    }
}

// Only the Captured variant owns a RawDevice. Leaving that state restores
// the previous registration and releases our clip if nobody replaced it.
pub(super) struct RawDevice {
    prior: Option<RAWINPUTDEVICE>,
    clip: Option<RECT>,
    axis: Axis,
}
impl RawDevice {
    pub fn acquire(main: HWND) -> Option<Self> {
        unsafe {
            let mut n = 0;
            let len = size_of::<RAWINPUTDEVICE>() as u32;
            if GetRegisteredRawInputDevices(null_mut(), &mut n, len) == u32::MAX {
                return None;
            }
            let mut all = vec![RAWINPUTDEVICE::default(); n as usize];
            if n > 0 && GetRegisteredRawInputDevices(all.as_mut_ptr(), &mut n, len) == u32::MAX {
                return None;
            }
            let prior = all
                .into_iter()
                .find(|v| v.usUsagePage == 1 && v.usUsage == 2);
            let raw = RAWINPUTDEVICE {
                usUsagePage: 1,
                usUsage: 2,
                dwFlags: 0,
                hwndTarget: main,
            };
            if RegisterRawInputDevices(&raw, 1, len) == 0 {
                return None;
            }
            Some(Self {
                prior,
                clip: None,
                axis: Axis::Relative,
            })
        }
    }
    pub fn clip(&mut self, r: RECT) {
        if unsafe { ClipCursor(&r) } != 0 {
            self.clip = Some(r);
        }
    }
    pub fn movement(&mut self, raw: RAWMOUSE) -> (i32, i32) {
        let delta = (raw.lLastX, raw.lLastY);
        let next = if raw.usFlags & 1 == 0 {
            Axis::Relative
        } else {
            let vs = raw.usFlags & 2 != 0;
            unsafe {
                Axis::Absolute(
                    (delta.0 as i64 * GetSystemMetrics(if vs { 78 } else { 0 }) as i64 / 65535)
                        as i32,
                    (delta.1 as i64 * GetSystemMetrics(if vs { 79 } else { 1 }) as i64 / 65535)
                        as i32,
                )
            }
        };
        self.axis.delta(next, delta)
    }
}
impl Drop for RawDevice {
    fn drop(&mut self) {
        unsafe {
            if let Some(r) = self.clip {
                let mut now = RECT::default();
                if GetClipCursor(&mut now) != 0
                    && (r.left, r.top, r.right, r.bottom)
                        == (now.left, now.top, now.right, now.bottom)
                {
                    ClipCursor(null());
                }
            }
            let dev = self.prior.unwrap_or(RAWINPUTDEVICE {
                usUsagePage: 1,
                usUsage: 2,
                dwFlags: RIDEV_REMOVE,
                hwndTarget: null_mut(),
            });
            RegisterRawInputDevices(&dev, 1, size_of::<RAWINPUTDEVICE>() as _);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn manual_release_outlives_off_and_needs_completed_surface_click() {
        let mut gate = Gate::ManualRelease;
        gate.release_buttons();
        gate.button(1, false);
        assert_eq!(gate, Gate::ManualRelease);
        let mut mode = Capture::Off;
        for button in [1, 2] {
            gate.button(button, true);
        }
        gate.button(1, false);
        assert!(!mode.sample(gate, true, true, false, || Some(())));
        assert!(!mode.captured());
        gate.button(2, false);
        assert_eq!(gate, Gate::Eligible);
        mode.sample(gate, true, true, false, || Some(()));
        assert!(mode.captured());
    }
    #[test]
    fn interrupted_surface_click_keeps_manual_release_until_a_new_complete_click() {
        let mut gate = Gate::ManualRelease;
        gate.button(1, true);
        gate.button(3, true);
        gate.button(1, false);
        gate.release_buttons(); // Focus loss, Watch or a modal dialog.
        gate.button(3, false);
        assert_eq!(gate, Gate::ManualRelease);
        let mut capture = Capture::<()>::Off;
        capture.sample(gate, true, true, false, || panic!("unintended recapture"));
        gate.button(1, true);
        gate.button(1, false);
        assert_eq!(gate, Gate::Eligible);
        gate.button(1, true);
        gate.release_buttons();
        assert_eq!(gate, Gate::Eligible);
    }
    #[test]
    fn failed_registration_does_not_capture_and_lost_lease_drops_once() {
        use std::cell::Cell;
        struct Device<'a>(&'a Cell<usize>);
        impl Drop for Device<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        let n = Cell::new(0);
        let mut m = Capture::Off;
        assert!(!m.polling());
        m.sample(Gate::Eligible, true, true, false, || None);
        assert!(m.polling() && !m.captured());
        m.sample(Gate::Eligible, true, true, false, || Some(Device(&n)));
        m.sample(Gate::Pressed(2), true, true, false, || {
            panic!("already captured")
        });
        assert!(m.captured());
        assert!(m.sample(Gate::ManualRelease, true, true, false, || panic!()));
        m.release();
        assert_eq!(n.get(), 1);
    }
    #[test]
    fn only_a_hidden_cursor_over_the_surface_without_alt_can_capture() {
        for bits in 0..8 {
            let mut m = Capture::Off;
            m.sample(
                Gate::Eligible,
                bits & 1 != 0,
                bits & 2 != 0,
                bits & 4 != 0,
                || Some(()),
            );
            assert_eq!(m.captured(), bits == 3);
        }
    }
    #[test]
    fn relative_samples_and_new_devices_reset_absolute_origin() {
        let mut axis = Axis::Relative;
        assert_eq!(axis.delta(Axis::Absolute(80, 9), (0, 0)), (0, 0));
        assert_eq!(axis.delta(Axis::Absolute(70, 12), (0, 0)), (-10, 3));
        assert_eq!(axis.delta(Axis::Relative, (-4, 1)), (-4, 1));
        assert_eq!(axis.delta(Axis::Absolute(1000, 99), (0, 0)), (0, 0));
    }
}
