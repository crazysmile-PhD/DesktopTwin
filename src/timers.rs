//! One-shot timers for the host window. Win32 does not remove a WM_TIMER
//! already queued by KillTimer. Allocate a fresh native key for every arm,
//! and check the same key again when the main loop consumes the event.
use crate::common::*;
use std::{cell::RefCell, collections::HashMap};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Timer {
    Connection,
    Save,
    Input,
    Toolbar,
    Logoff,
    Position,
    Launch,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum State {
    Armed(usize),
    Queued(usize),
}

// A missing entry is idle. At most one registration per logical timer,
// including when a nested message loop delivers WM_TIMER during a dialog.
#[derive(Default)]
struct Schedule {
    slots: HashMap<Timer, State>,
    next: usize,
}
impl Schedule {
    fn cancel(&mut self, timer: Timer) -> Option<usize> {
        match self.slots.remove(&timer) {
            Some(State::Armed(key)) => Some(key),
            Some(State::Queued(_)) | None => None,
        }
    }
    fn arm(&mut self, timer: Timer) -> usize {
        debug_assert!(!self.slots.contains_key(&timer));
        loop {
            // Reserve small IDs for controls and never reuse a live ticket.
            self.next = self.next.wrapping_add(1).max(0x10000);
            if !self
                .slots
                .values()
                .any(|s| matches!(*s, State::Armed(k) | State::Queued(k) if k == self.next))
            {
                break;
            }
        }
        self.slots.insert(timer, State::Armed(self.next));
        self.next
    }
    fn queue(&mut self, key: usize) -> bool {
        let Some(slot) = self.slots.values_mut().find(|s| **s == State::Armed(key)) else {
            return false;
        };
        *slot = State::Queued(key);
        true
    }
    fn consume(&mut self, key: usize) -> Option<Timer> {
        let timer = self
            .slots
            .iter()
            .find(|(_, s)| **s == State::Queued(key))
            .map(|(&t, _)| t)?;
        self.slots.remove(&timer);
        Some(timer)
    }
}

// The window procedure also arms the position timer, sometimes reentrantly.
// Keep only the schedule and mailbox here, never a pointer into a borrowed App.
struct Host {
    h: HWND,
    mail: Mail,
    schedule: Schedule,
}
thread_local! {
    static HOST: RefCell<Option<Host>> = const { RefCell::new(None) };
}

pub struct Binding(HWND);
pub fn bind(h: HWND, mail: Mail) -> Binding {
    HOST.with_borrow_mut(|host| {
        assert!(host.is_none());
        *host = Some(Host {
            h,
            mail,
            schedule: Schedule::default(),
        });
    });
    Binding(h)
}
impl Drop for Binding {
    fn drop(&mut self) {
        if let Some(host) = HOST.with_borrow_mut(Option::take) {
            for state in host.schedule.slots.values() {
                if let State::Armed(key) = *state {
                    unsafe {
                        KillTimer(self.0, key);
                    }
                }
            }
        }
    }
}
pub fn set(h: HWND, timer: Timer, delay: u32) {
    HOST.with_borrow_mut(|slot| {
        let Some(host) = slot.as_mut().filter(|host| host.h == h) else {
            return;
        };
        let s = &mut host.schedule;
        if let Some(key) = s.cancel(timer) {
            unsafe {
                KillTimer(h, key);
            }
        }
        if delay != 0 {
            let key = s.arm(timer);
            if unsafe { SetTimer(h, key, delay, None) } == 0 {
                s.cancel(timer);
                log(format!("无法安排计时器 {timer:?}"));
            }
        }
    });
}

pub fn fired(h: HWND, key: usize) -> bool {
    HOST.with_borrow_mut(|slot| {
        let Some(host) = slot.as_mut().filter(|host| host.h == h) else {
            return false;
        };
        if !host.schedule.queue(key) {
            return false;
        }
        unsafe {
            KillTimer(h, key);
        }
        // Use the same FIFO as worker events. A nested modal loop can consume
        // the wake-up message, but cannot lose or execute application work.
        host.mail.post(Event::Timer(key));
        true
    })
}
pub fn consume(h: HWND, key: usize) -> Option<Timer> {
    HOST.with_borrow_mut(|slot| {
        slot.as_mut()
            .filter(|host| host.h == h)?
            .schedule
            .consume(key)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const ALL: [Timer; 7] = [
        Timer::Connection,
        Timer::Save,
        Timer::Input,
        Timer::Toolbar,
        Timer::Logoff,
        Timer::Position,
        Timer::Launch,
    ];
    #[test]
    fn old_native_and_posted_messages_cannot_fire_a_replacement() {
        for timer in ALL {
            let mut s = Schedule::default();
            let first = s.arm(timer);
            assert_eq!(s.cancel(timer), Some(first));
            let second = s.arm(timer);
            assert!(!s.queue(first));
            assert_eq!(s.consume(second), None);
            assert!(s.queue(second));
            assert!(!s.queue(second));
            assert_eq!(s.cancel(timer), None);
            let third = s.arm(timer);
            assert_eq!(s.consume(second), None);
            assert!(s.queue(third));
            assert_eq!(s.consume(second), None);
            assert_eq!(s.consume(third), Some(timer));
            assert_eq!(s.consume(third), None);
        }
    }
    #[test]
    fn cancel_after_post_and_wrap_preserve_unrelated_slots() {
        let mut s = Schedule::default();
        let input = s.arm(Timer::Input);
        let launch = s.arm(Timer::Launch);
        assert!(s.queue(launch));
        s.next = usize::MAX;
        let logoff = s.arm(Timer::Logoff);
        assert!(logoff != input && logoff != launch);
        assert!(s.queue(logoff));
        s.cancel(Timer::Launch);
        assert_eq!(s.consume(launch), None);
        assert_eq!(s.consume(logoff), Some(Timer::Logoff));
        assert!(s.queue(input));
        assert_eq!(s.consume(input), Some(Timer::Input));
        assert!(s.slots.is_empty());
    }
    #[test]
    fn window_timer_delivers_once_and_rearm_revokes_queued_mail() {
        use std::sync::mpsc;
        unsafe {
            // A message-only window, never shown or focused.
            let h = CreateWindowExW(
                0,
                w("STATIC").as_ptr(),
                null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            assert!(!h.is_null());
            let (send, rx) = mpsc::channel();
            let binding = bind(
                h,
                Mail {
                    hwnd: h as usize,
                    send,
                },
            );
            set(h, Timer::Launch, 10);
            let until = Instant::now() + ms(3000);
            let mut m = MSG::default();
            while PeekMessageW(&mut m, h, WM_TIMER, WM_TIMER, PM_REMOVE) == 0 {
                assert!(Instant::now() < until);
                pause(5);
            }
            assert!(fired(h, m.wParam));
            let Event::Timer(key) = rx.try_recv().unwrap() else {
                panic!()
            };
            set(h, Timer::Launch, 5000);
            assert_eq!(consume(h, key), None);
            assert!(!fired(h, m.wParam));
            assert!(rx.try_recv().is_err());
            drop(binding);
            DestroyWindow(h);
        }
    }
}
