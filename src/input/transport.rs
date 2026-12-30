//! The UI requests a lease. The sender reconciles it against the receiver.
//! Renewal after expiry must not skip the disarm packet for the previous lease.
use super::*;

#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub(super) enum Lease {
    #[default]
    Inactive,
    Active(Instant),
    ResetPending(Option<Instant>),
}
impl Lease {
    pub fn until(self) -> Option<Instant> {
        match self {
            Self::Inactive => None,
            Self::Active(t) => Some(t),
            Self::ResetPending(next) => next,
        }
    }
    pub fn pending(self) -> bool {
        matches!(self, Self::ResetPending(_))
    }
    pub fn expired(self, now: Instant) -> bool {
        self.until().is_some_and(|end| now >= end)
    }
    fn reset_sent(&mut self) {
        if let Self::ResetPending(next) = *self {
            *self = next.map_or(Self::Inactive, Self::Active);
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum Enqueue {
    Unavailable,
    Buffered,
    Wake,
    Failed,
}
impl Queue {
    pub(super) fn revoke(&mut self) {
        if self.lease.until().is_some() {
            self.lease = Lease::ResetPending(None);
        }
        self.events.clear();
    }
    pub(super) fn set_lease(&mut self, allow: bool, now: Instant) -> bool {
        let allow = allow && self.channel == Channel::Ready;
        if !allow || self.lease.expired(now) {
            self.revoke();
        }
        let was = self.lease.until().is_some();
        if allow {
            let end = now + ms(250);
            self.lease = if self.lease.pending() {
                Lease::ResetPending(Some(end))
            } else {
                Lease::Active(end)
            };
        }
        was != allow || self.lease.pending()
    }
    pub(super) fn enqueue(&mut self, p: Packet, now: Instant) -> Enqueue {
        if self.channel != Channel::Ready || self.lease.until().is_none_or(|end| now >= end) {
            return Enqueue::Unavailable;
        }
        let empty = self.events.is_empty();
        if !self.push(p) {
            self.channel = Channel::Failed("相对鼠标输入队列已满或数据无效".into());
            self.revoke();
            Enqueue::Failed
        } else if empty {
            Enqueue::Wake
        } else {
            Enqueue::Buffered
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
enum Pump {
    Initial,
    Disarmed,
    Armed { beat: Instant },
}
#[derive(Debug, Eq, PartialEq)]
enum Step {
    Send(Packet),
    Wait(Option<Duration>),
}
impl Pump {
    fn next(&mut self, q: &mut Queue, now: Instant) -> Step {
        if !q.channel.accepts_reply() {
            return Step::Send(Packet(7, 0, 0));
        }
        if q.lease.expired(now) {
            q.revoke();
        }
        if *self == Self::Initial || q.lease.pending() {
            q.lease.reset_sent();
            *self = Self::Disarmed;
            return Step::Send(Packet(0, 0, 0));
        }
        let enabled = q.lease.until().is_some();
        if enabled != matches!(*self, Self::Armed { .. }) {
            *self = if enabled {
                Self::Armed { beat: now }
            } else {
                Self::Disarmed
            };
            return Step::Send(Packet(0, enabled as i32, 0));
        }
        let wait = if let Self::Armed { beat } = *self {
            if let Some(p) = q.events.pop_front() {
                q.query = false;
                return Step::Send(p);
            }
            Some(
                beat.min(q.lease.until().unwrap())
                    .saturating_duration_since(now),
            )
        } else {
            None
        };
        if q.query || wait == Some(Duration::ZERO) {
            q.query = false;
            Step::Send(Packet(0, enabled as i32, 0))
        } else {
            Step::Wait(wait)
        }
    }
    fn replied(&mut self, now: Instant) {
        if let Self::Armed { beat } = self {
            *beat = now + ms(50);
        }
    }
}

pub(super) fn pump(s: &Signal, mut pipe: Pipe, id: u32) -> Result<()> {
    let mut state = Pump::Initial;
    loop {
        let packet = {
            let mut q = s.q.lock().unwrap();
            loop {
                q = match state.next(&mut q, Instant::now()) {
                    Step::Send(p) => break p,
                    Step::Wait(Some(delay)) => s.wake.wait_timeout(q, delay).unwrap().0,
                    Step::Wait(None) => s.wake.wait(q).unwrap(),
                };
            }
        };
        let end = Instant::now() + ms(1000);
        pipe.write(&packet.bytes(), end)?;
        let mut bytes = [0; 36];
        pipe.read(&mut bytes, Some(end))?;
        ensure!(get(&bytes, 0) as u32 == id, "wrong input peer");
        if packet.0 == 7 {
            return Ok(());
        }
        state.replied(Instant::now());
        s.q.lock().unwrap().reply(bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn renewed_lease_has_a_reset_barrier_and_heartbeat_deadline() {
        let mut q = Queue::default();
        let mut p = Pump::Initial;
        let t = Instant::now();
        assert_eq!(p.next(&mut q, t), Step::Send(Packet(0, 0, 0)));
        q.reply([0; 36]);
        assert_eq!(p.next(&mut q, t), Step::Wait(None));
        assert!(q.set_lease(true, t));
        assert_eq!(p.next(&mut q, t), Step::Send(Packet(0, 1, 0)));
        p.replied(t);
        assert_eq!(p.next(&mut q, t + ms(49)), Step::Wait(Some(ms(1))));
        assert_eq!(p.next(&mut q, t + ms(50)), Step::Send(Packet(0, 1, 0)));
        assert_eq!(q.enqueue(Packet(2, 1, 1), t + ms(249)), Enqueue::Wake);
        let next = t + ms(250);
        assert_eq!(q.enqueue(Packet(2, 1, 0), next), Enqueue::Unavailable);
        assert!(q.set_lease(true, next));
        assert!(q.events.is_empty());
        assert_eq!(q.enqueue(Packet(1, 3, 4), next), Enqueue::Wake);
        assert_eq!(q.enqueue(Packet(1, -2, 1), next), Enqueue::Buffered);
        for expected in [Packet(0, 0, 0), Packet(0, 1, 0), Packet(1, 1, 5)] {
            assert_eq!(p.next(&mut q, next), Step::Send(expected));
        }
        p.replied(next + ms(240));
        assert_eq!(p.next(&mut q, next + ms(240)), Step::Wait(Some(ms(10))));
        assert_eq!(p.next(&mut q, next + ms(250)), Step::Send(Packet(0, 0, 0)));
    }
    #[test]
    fn shutdown_preempts_reset_queries_and_buffered_input() {
        let now = Instant::now();
        let mut q = Queue::default();
        assert_eq!(q.enqueue(Packet(2, 1, 1), now), Enqueue::Unavailable);
        q.reply([0; 36]);
        q.set_lease(true, now);
        q.enqueue(Packet(2, 1, 1), now);
        q.query = true;
        q.stop();
        assert!(q.events.is_empty());
        assert_eq!(Pump::Initial.next(&mut q, now), Step::Send(Packet(7, 0, 0)));
        assert_eq!(q.enqueue(Packet(1, 4, 4), now), Enqueue::Unavailable);
    }
}
