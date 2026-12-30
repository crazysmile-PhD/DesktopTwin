mod transport;
use transport::{Enqueue, Lease, pump};
mod capture;
use crate::{
    agent::{button, cursor, key, mouse, send},
    bridge::{self, Pipe},
    common::*,
};
use capture::{Capture, Gate, RawDevice};
use std::{collections::VecDeque, sync::Condvar};
use windows_sys::Win32::UI::Input::*;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Packet(pub u8, pub i32, pub i32);
impl Packet {
    fn valid(self) -> bool {
        let Self(op, x, y) = self;
        match op {
            0 => (0..=1).contains(&x),
            1 => x.unsigned_abs() <= 1000000 && y.unsigned_abs() <= 1000000,
            2 => (1..=5).contains(&x) && (0..=1).contains(&y),
            3 => (1..=127).contains(&(x & !256)) && (0..=1).contains(&y),
            4 => (0..=1).contains(&x) && y.unsigned_abs() <= 120000,
            5..=7 => true,
            _ => false,
        }
    }
    fn bytes(self) -> [u8; 9] {
        let mut a = [0; 9];
        a[0] = self.0;
        a[1..5].copy_from_slice(&self.1.to_le_bytes());
        a[5..].copy_from_slice(&self.2.to_le_bytes());
        a
    }
    fn parse(a: [u8; 9]) -> Self {
        Self(a[0], get(&a, 1), get(&a, 5))
    }
    fn into_input(self) -> Result<INPUT> {
        let Self(op, x, y) = self;
        Ok(match op {
            1 => mouse(x, y, MOUSEEVENTF_MOVE, 0),
            2 => button(x, y == 1),
            3 => key(
                0,
                (x & 127) as _,
                8 | if y == 0 { 2 } else { 0 } | ((x as u32) >> 8),
            ),
            4 => mouse(0, 0, 2048 << x, y as _),
            _ => bail!("bad transition"),
        })
    }
    fn inject(self) -> Result<()> {
        send(&[self.into_input()?])
    }
}
fn get(a: &[u8], i: usize) -> i32 {
    i32::from_le_bytes(a[i..i + 4].try_into().unwrap())
}
#[derive(Default)]
struct Held(Vec<Packet>);
enum KeyChange {
    Press,
    Release(usize),
    Ignore,
    Forward,
}
impl Held {
    fn change(&self, p: Packet) -> KeyChange {
        if !matches!(p.0, 2 | 3) {
            return KeyChange::Forward;
        }
        let index = self.0.iter().position(|q| q.0 == p.0 && q.1 == p.1);
        match (index, p.2 == 1) {
            (Some(i), false) => KeyChange::Release(i),
            (None, true) => KeyChange::Press,
            _ => KeyChange::Ignore,
        }
    }
    // Commit each transition only after successful injection. Ignore duplicate
    // button-down or orphan up packets, including those arriving after reset.
    fn apply(&mut self, p: Packet, inject: impl FnOnce(Packet) -> Result<()>) -> Result<()> {
        let change = self.change(p);
        if !matches!(change, KeyChange::Ignore) {
            inject(p)?;
        }
        match change {
            KeyChange::Release(i) => {
                self.0.swap_remove(i);
            }
            KeyChange::Press => self.0.push(p),
            KeyChange::Ignore | KeyChange::Forward => {}
        }
        Ok(())
    }
    fn release_with(
        &mut self,
        pointer: bool,
        mut inject: impl FnMut(Packet) -> Result<()>,
    ) -> Result<()> {
        let mut first = None;
        self.0.retain(|p| {
            if pointer && p.0 != 2 {
                return true;
            }
            if let Err(e) = inject(Packet(p.0, p.1, 0)) {
                if first.is_none() {
                    first = Some(e)
                }
                return true;
            }
            false
        });
        first.map_or(Ok(()), Err)
    }
    fn release(&mut self, pointer: bool) -> Result<()> {
        self.release_with(pointer, Packet::inject)
    }
}
impl Drop for Held {
    fn drop(&mut self) {
        let _ = self.release(false);
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Receiver {
    AwaitingFirst(Instant),
    Disarmed,
    Armed(Instant),
    Closing,
}
impl Receiver {
    fn deadline(self) -> Option<Instant> {
        match self {
            Self::AwaitingFirst(t) | Self::Armed(t) => Some(t),
            Self::Disarmed | Self::Closing => None,
        }
    }
    fn receive(
        &mut self,
        p: Packet,
        held: &mut Held,
        inject: impl FnMut(Packet) -> Result<()>,
    ) -> Result<bool> {
        ensure!(
            *self != Self::Closing && p.valid(),
            "invalid receiver transition"
        );
        // Even a synchronous read can complete after the deadline if the
        // worker was descheduled. A late heartbeat cannot renew that lease.
        if self.deadline().is_some_and(|end| Instant::now() >= end) {
            *self = Self::Closing;
            held.release_with(false, inject)?;
            bail!("input lease expired");
        }
        let armed = matches!(self, Self::Armed(_));
        let mut moved = false;
        *self = match p {
            Packet(0, 1, _) => Self::Armed(Instant::now() + ms(1500)),
            Packet(0 | 6 | 7, ..) => {
                held.release_with(false, inject)?;
                if p.0 == 7 {
                    Self::Closing
                } else {
                    Self::Disarmed
                }
            }
            _ => {
                if p.0 == 5 {
                    held.release_with(true, inject)?;
                } else if armed {
                    held.apply(p, inject)?;
                    moved = p.0 == 1;
                }
                if armed {
                    Self::Armed(Instant::now() + ms(1500))
                } else {
                    Self::Disarmed
                }
            }
        };
        Ok(moved)
    }
}
pub fn receiver(mut p: Pipe, id: u32) -> Result<()> {
    let mut held = Held(Vec::with_capacity(12));
    let mut state = Receiver::AwaitingFirst(Instant::now() + ms(20000));
    let mut moves = 0i64;
    loop {
        let mut buf = [0; 9];
        p.read(&mut buf, state.deadline())?;
        if state.receive(Packet::parse(buf), &mut held, Packet::inject)? {
            moves += 1;
        }
        let mut reply = [0u8; 36];
        let mut ci = CURSORINFO {
            cbSize: size_of::<CURSORINFO>() as _,
            ..Default::default()
        };
        let vis = unsafe {
            if GetCursorInfo(&mut ci) != 0 {
                (ci.flags & 1) as i32
            } else {
                -1
            }
        };
        let fg = unsafe { crate::agent::owner(GetForegroundWindow()) };
        for (i, v) in [
            id as i32,
            fg as i32,
            vis,
            ci.ptScreenPos.x,
            ci.ptScreenPos.y,
            moves as i32,
            (moves >> 32) as i32,
            0,
            held.0.len() as i32,
        ]
        .iter()
        .enumerate()
        {
            reply[4 * i..4 * i + 4].copy_from_slice(&v.to_le_bytes())
        }
        p.write(&reply, Instant::now() + ms(1000))?;
        if state == Receiver::Closing {
            return Ok(());
        }
    }
}
// Set under the queue mutex. A reply already in flight cannot resurrect a
// channel once stop or failure has won the race.
#[derive(Debug, PartialEq, Eq)]
enum Channel {
    Starting,
    Ready,
    Stopping,
    Stopped,
    Failed(String),
}
impl Channel {
    fn accepts_reply(&self) -> bool {
        matches!(self, Self::Starting | Self::Ready)
    }
    fn failure(&self) -> Option<&str> {
        match self {
            Self::Failed(reason) => Some(reason),
            _ => None,
        }
    }
}
struct Queue {
    events: VecDeque<Packet>,
    lease: Lease,
    query: bool,
    reply: [u8; 36],
    seq: u64,
    channel: Channel,
}
impl Default for Queue {
    fn default() -> Self {
        Self {
            events: VecDeque::with_capacity(128),
            lease: Lease::Inactive,
            query: false,
            reply: [0; 36],
            seq: 0,
            channel: Channel::Starting,
        }
    }
}
impl Queue {
    fn reply(&mut self, bytes: [u8; 36]) {
        if self.channel.accepts_reply() {
            self.channel = Channel::Ready;
            self.reply = bytes;
            self.seq += 1;
        }
    }
    fn stop(&mut self) {
        self.revoke();
        if self.channel.accepts_reply() {
            self.channel = Channel::Stopping;
        }
    }
    fn finish(&mut self, result: Result<()>) -> Option<String> {
        self.revoke();
        match &self.channel {
            Channel::Stopping | Channel::Stopped => self.channel = Channel::Stopped,
            // A clean op 7 acknowledgement must not erase an overflow.
            Channel::Failed(_) => {}
            Channel::Ready | Channel::Starting => {
                self.channel = Channel::Failed(match result {
                    Ok(()) => "相对鼠标助手意外停止".into(),
                    Err(e) => format!("相对鼠标 {e:#}"),
                });
            }
        }
        self.channel.failure().map(str::to_owned)
    }
    fn push(&mut self, p: Packet) -> bool {
        if !p.valid() {
            return false;
        }
        if p.0 == 1
            && let Some(t) = self.events.back_mut().filter(|t| t.0 == 1)
        {
            let q = Packet(1, t.1 + p.1, t.2 + p.2);
            if !q.valid() {
                return false;
            }
            *t = q;
            return true;
        }
        if self.events.len() >= 128 {
            return false;
        }
        self.events.push_back(p);
        true
    }
}
#[derive(Default)]
struct Signal {
    q: Mutex<Queue>,
    wake: Condvar,
}
// The UI owns this slot. Neither the worker nor a queued completion owns
// the right to retire a replacement, even within the same RDP connection.
#[derive(Default)]
pub enum RelativeInput {
    #[default]
    Disabled,
    Active(Box<Input>),
    Failed(String),
}
impl RelativeInput {
    #[cfg(test)]
    pub fn simulated_ready(id: InputId) -> Self {
        let input = Input::new(id);
        input.sig.q.lock().unwrap().reply([0; 36]);
        Self::Active(Box::new(input))
    }
    pub fn as_ref(&self) -> Option<&Input> {
        match self {
            Self::Active(input) => Some(input),
            _ => None,
        }
    }
    pub fn as_mut(&mut self) -> Option<&mut Input> {
        match self {
            Self::Active(input) => Some(input),
            _ => None,
        }
    }
    pub fn fail(&mut self, id: InputId, reason: &str) -> bool {
        if !self.as_ref().is_some_and(|input| input.id == id) {
            return false;
        }
        *self = Self::Failed(reason.into());
        true
    }
    pub fn status(&self) -> Json {
        let failure = match self {
            Self::Active(input) => return input.status(),
            Self::Disabled => None,
            Self::Failed(s) => Some(s),
        };
        json!({"ready":false, "captured":false, "capturePolling":false, "rawMoves":0,
            "nativeClicks":0, "nativeKeys":0, "failure":failure, "status":null})
    }
}
pub struct Input {
    id: InputId,
    sig: Arc<Signal>,
    alive: Arc<AtomicBool>,
    capture: Capture<RawDevice>,
    gate: Gate,
    pub raw: u64,
    clicks: u64,
    native_keys: u64,
    last: Option<Instant>,
    held: bool,
}
impl Input {
    pub fn start(session: u32, epoch: u64, mail: Mail) -> RelativeInput {
        Self::start_with(epoch, mail, move |s, flag| {
            let peer = bridge::launch(session, "input", elevated(), flag)?;
            pump(s, peer.pipe, session)
        })
    }
    fn start_with(
        epoch: u64,
        mail: Mail,
        worker: impl FnOnce(&Signal, &AtomicBool) -> Result<()> + Send + 'static,
    ) -> RelativeInput {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = InputId {
            epoch,
            serial: NEXT.fetch_add(1, Ordering::Relaxed),
        };
        let input = Self::new(id);
        let s = input.sig.clone();
        let flag = input.alive.clone();
        thread::spawn(move || {
            let r = worker(&s, &flag);
            let failure = s.q.lock().unwrap().finish(r);
            if let Some(reason) = failure {
                mail.post(Event::InputFailed(id, reason))
            }
        });
        RelativeInput::Active(Box::new(input))
    }
    fn new(id: InputId) -> Self {
        Self {
            id,
            sig: Arc::new(Signal::default()),
            alive: Arc::new(AtomicBool::new(true)),
            capture: Capture::Off,
            gate: Gate::Eligible,
            raw: 0,
            clicks: 0,
            native_keys: 0,
            last: None,
            held: false,
        }
    }
    pub fn status(&self) -> Json {
        let q = self.sig.q.lock().unwrap();
        let a = &q.reply;
        json!({"ready":q.channel == Channel::Ready,"captured":self.captured(),"rawMoves":self.raw,"nativeClicks":self.clicks,"nativeKeys":self.native_keys,"capturePolling":self.capture.polling(),"failure":q.channel.failure(),"status":{"sessionId":get(a,0),"foregroundPid":get(a,4),"cursorVisible":get(a,8)==1,"cursorX":get(a,12),"cursorY":get(a,16),"injectedMoves":i64::from_le_bytes(a[20..28].try_into().unwrap()),"heldCount":get(a,32),"sequence":q.seq}})
    }
    pub fn send(&mut self, p: Packet) -> bool {
        let result = self.sig.q.lock().unwrap().enqueue(p, Instant::now());
        match result {
            Enqueue::Unavailable => {
                self.off();
                false
            }
            Enqueue::Buffered => true,
            Enqueue::Wake => {
                self.sig.wake.notify_one();
                true
            }
            Enqueue::Failed => {
                self.sig.wake.notify_one();
                self.off();
                false
            }
        }
    }
    fn lease(&self, allow: bool) {
        if self.sig.q.lock().unwrap().set_lease(allow, Instant::now()) {
            self.sig.wake.notify_one()
        }
    }
    pub fn diagnostic(&mut self, p: Packet) -> bool {
        // Focus loss has already requested a reset. An orphaned key-up
        // must not rearm the receiver after that reset.
        if p.0 == 3 && p.2 == 0 && !self.held {
            return false;
        }
        self.lease(true);
        let sent = self.send(p);
        self.held = sent && p.0 == 3 && p.2 == 1;
        sent
    }
    pub fn captured(&self) -> bool {
        self.capture.captured()
    }
    fn release(&mut self) {
        self.capture.release();
        self.held = false;
        self.gate.release_buttons();
        self.lease(false);
    }
    pub fn off(&mut self) {
        self.release();
        self.capture = Capture::Off;
        self.last = None;
    }
    pub fn tick(&mut self, main: HWND, view: HWND) -> u32 {
        unsafe {
            if GetForegroundWindow() != main || IsIconic(main) != 0 || IsWindowVisible(main) == 0 {
                self.off();
                return 0;
            }
            let (now, pt) = (Instant::now(), cursor());
            let r = rect(view);
            let hidden = {
                let mut q = self.sig.q.lock().unwrap();
                match q.channel {
                    Channel::Starting => return 250,
                    Channel::Ready => {}
                    _ => {
                        drop(q);
                        self.off();
                        return 0;
                    }
                }

                if !self.captured() && self.last.is_none_or(|v| v.elapsed() >= ms(250)) {
                    q.query = true;
                    self.last = Some(now);
                    self.sig.wake.notify_one()
                }
                q.seq > 0 && get(&q.reply, 8) == 0
            };
            let alt = GetAsyncKeyState(18) < 0;
            if alt && GetAsyncKeyState(17) < 0 {
                self.gate = Gate::ManualRelease
            }
            let over = PtInRect(&r, pt) != 0;
            if self
                .capture
                .sample(self.gate, hidden, over, alt, || RawDevice::acquire(main))
            {
                self.release();
            }
            if let Capture::Captured(device) = &mut self.capture {
                device.clip(r);
                self.lease(true);
                32
            } else if self.held {
                self.lease(true);
                32
            } else {
                self.last.map_or(250, |t| {
                    let dt = t.elapsed().as_millis() as u32;
                    if dt < 32 {
                        32 - dt
                    } else {
                        250u32.saturating_sub(dt).max(1)
                    }
                })
            }
        }
    }
    pub fn filter(&mut self, m: &MSG, view: HWND) -> bool {
        unsafe {
            let code = m.message;
            if (WM_KEYDOWN..=WM_SYSKEYUP).contains(&code) {
                self.native_keys += 1
            }
            if matches!(code, WM_KEYDOWN | WM_SYSKEYDOWN) && (m.wParam == 18 || m.wParam == 17) {
                if (m.wParam == 18 && GetAsyncKeyState(17) < 0)
                    || (m.wParam == 17 && GetAsyncKeyState(18) < 0)
                {
                    self.gate = Gate::ManualRelease
                }
                if self.captured() {
                    self.release()
                }
                return false;
            }
            if code == WM_INPUT
                && let Capture::Captured(device) = &mut self.capture
            {
                let mut raw: RAWINPUT = zeroed();
                let mut n = size_of::<RAWINPUT>() as u32;
                if GetRawInputData(
                    m.lParam as _,
                    RID_INPUT,
                    (&mut raw as *mut RAWINPUT).cast(),
                    &mut n,
                    size_of::<RAWINPUTHEADER>() as _,
                ) != u32::MAX
                    && raw.header.dwType == RIM_TYPEMOUSE
                {
                    let (dx, dy) = device.movement(raw.data.mouse);
                    if dx != 0 || dy != 0 {
                        self.raw += 1;
                        self.send(Packet(1, dx, dy));
                    }
                }
                DefWindowProcW(m.hwnd, code, m.wParam, m.lParam);
                return true;
            }
            if !(0x200..=0x20e).contains(&code) || (m.hwnd != view && IsChild(view, m.hwnd) == 0) {
                return false;
            }
            let b = match code {
                0x201..=0x203 => 1,
                0x204..=0x206 => 2,
                0x207..=0x209 => 3,
                0x20b..=0x20d => {
                    if m.wParam >> 16 == 1 {
                        4
                    } else {
                        5
                    }
                }
                _ => 0,
            };
            if b != 0 {
                self.clicks += 1;
                let down = !matches!(code, 0x202 | 0x205 | 0x208 | 0x20c);
                if matches!(self.gate, Gate::ManualRelease | Gate::Rearming(_))
                    && PtInRect(&rect(view), m.pt) == 0
                {
                    self.gate.release_buttons();
                } else {
                    self.gate.button(b, down);
                }
                if self.captured() {
                    return self.send(Packet(2, b, down as _));
                }
            }
            if self.captured() && matches!(code, 0x20a | 0x20e) {
                return self.send(Packet(
                    4,
                    (code == 0x20e) as _,
                    (m.wParam >> 16) as i16 as i32,
                ));
            }
            self.captured() && code == WM_MOUSEMOVE
        }
    }
}
impl Drop for Input {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        self.off();
        self.sig.q.lock().unwrap().stop();
        self.sig.wake.notify_one()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn failed_or_suspended_diagnostic_press_does_not_leave_an_armed_lease() {
        let mut input = Input::new(InputId {
            epoch: 1,
            serial: 3,
        });
        let down = Packet(3, 17, 1);
        let up = Packet(3, 17, 0);
        assert!(!input.diagnostic(down));
        assert!(!input.held);
        input.sig.q.lock().unwrap().reply([0; 36]);
        assert!(input.diagnostic(down));
        assert!(input.held);
        input.off();
        assert!(!input.diagnostic(up));
        let q = input.sig.q.lock().unwrap();
        assert!(q.lease.pending() && q.lease.until().is_none() && q.events.is_empty());
    }
    #[test]
    fn wrong_pipe_reply_retires_only_the_original_worker() -> Result<()> {
        // Use the production worker, framing and failure mailbox. This end of
        // the pipe supplies replies only, never actual input injection.
        let name = format!("DesktopTwin.Test.{}", nonce());
        let mut server = Pipe::server(&name)?;
        let mut client = Pipe::open(&name, pid())?;
        assert_eq!(server.accept(Some(Instant::now() + ms(3000)))?, pid());
        let (send, rx) = mpsc::channel();
        let mail = Mail { hwnd: 0, send };
        let mut original = Input::start_with(7, mail.clone(), move |s, _| pump(s, server, 17));
        let mut hello = [0; 9];
        client.read(&mut hello, Some(Instant::now() + ms(3000)))?;
        assert_eq!(Packet::parse(hello), Packet(0, 0, 0));
        let mut reply = [0; 36];
        reply[..4].copy_from_slice(&18_u32.to_le_bytes());
        client.write(&reply, Instant::now() + ms(3000))?;
        let Event::InputFailed(id, reason) = rx.recv_timeout(ms(3000))? else {
            bail!("expected a failed input worker")
        };
        assert!(reason.contains("wrong input peer"));
        assert_eq!(original.status()["ready"], false);
        assert_eq!(original.status()["status"]["sequence"], 0);

        let (started, ready) = mpsc::channel();
        let (done, stop) = mpsc::channel();
        let (observed, running) = mpsc::channel();
        let mut next = Input::start_with(7, mail, move |s, active| {
            s.q.lock().unwrap().reply([0; 36]);
            started.send(())?;
            stop.recv_timeout(ms(3000))?;
            observed.send(active.load(Ordering::Acquire))?;
            bail!("closed intentionally")
        });
        ready.recv_timeout(ms(3000))?;
        assert!(!next.fail(id, &reason));
        assert_eq!(next.status()["ready"], true);
        assert!(original.fail(id, &reason));
        assert_eq!(original.status()["failure"], reason);
        drop(next);
        done.send(())?;
        assert!(!running.recv_timeout(ms(3000))?);
        assert!(matches!(
            rx.recv_timeout(ms(3000)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
        Ok(())
    }

    #[test]
    #[ignore = "Uses a private message window and process-local mouse registration"]
    fn overflow_restores_raw_mouse_registration_without_moving_cursor() -> Result<()> {
        fn registered() -> Result<Option<(u32, HWND)>> {
            let mut n = 0;
            let len = size_of::<RAWINPUTDEVICE>() as u32;
            unsafe {
                ensure!(GetRegisteredRawInputDevices(null_mut(), &mut n, len) != u32::MAX);
                let mut devices = vec![RAWINPUTDEVICE::default(); n as usize];
                if n > 0 {
                    ensure!(
                        GetRegisteredRawInputDevices(devices.as_mut_ptr(), &mut n, len) != u32::MAX
                    );
                }
                Ok(devices
                    .into_iter()
                    .find(|v| v.usUsagePage == 1 && v.usUsage == 2)
                    .map(|v| (v.dwFlags, v.hwndTarget)))
            }
        }
        let h = unsafe {
            CreateWindowExW(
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
            )
        };
        ensure!(!h.is_null());
        let before = registered()?;
        let mut input = Input::new(InputId {
            epoch: 5,
            serial: 1,
        });
        input.capture = Capture::Captured(RawDevice::acquire(h).context("register mouse")?);
        assert_eq!(registered()?, Some((0, h)));
        {
            let mut q = input.sig.q.lock().unwrap();
            q.reply([0; 36]);
            q.lease = Lease::Active(Instant::now() + ms(10000));
            q.events.resize(128, Packet(2, 1, 1));
        }
        assert!(!input.send(Packet(2, 1, 0)));
        assert!(!input.captured());
        assert_eq!(registered()?, before);
        unsafe {
            yes(DestroyWindow(h))?;
        }
        Ok(())
    }

    #[test]
    fn stale_failure_cannot_retire_a_replacement_in_the_same_connection() {
        let id = InputId {
            epoch: 7,
            serial: 2,
        };
        let input = Input::new(id);
        let alive = input.alive.clone();
        let mut slot = RelativeInput::Active(Box::new(input));
        for stale in [InputId { serial: 1, ..id }, InputId { epoch: 6, ..id }] {
            assert!(!slot.fail(stale, "old"));
            assert!(alive.load(Ordering::Acquire));
            assert!(slot.status()["failure"].is_null());
        }
        assert!(slot.fail(id, "disconnected"));
        assert!(!alive.load(Ordering::Acquire));
        assert!(!slot.fail(id, "duplicate"));
        assert_eq!(slot.status()["failure"], "disconnected");
        assert_eq!(slot.status()["ready"], false);
        assert!(!RelativeInput::Disabled.fail(id, "already disabled"));
    }
    #[test]
    fn first_reply_arms_channel_but_late_reply_cannot_revive_it() {
        let mut q = Queue::default();
        assert_eq!(q.channel, Channel::Starting);
        q.reply([1; 36]);
        assert_eq!(q.channel, Channel::Ready);
        q.stop();
        q.reply([2; 36]);
        assert_eq!(q.channel, Channel::Stopping);
        assert_eq!(q.seq, 1);
        assert!(q.finish(Err(anyhow!("closed on purpose"))).is_none());
        assert_eq!(q.channel, Channel::Stopped);
        q.stop();
        q.reply([3; 36]);
        assert_eq!(q.channel, Channel::Stopped);
        let mut failed = Queue::default();
        assert!(
            failed
                .finish(Err(anyhow!("start failed")))
                .unwrap()
                .contains("start failed")
        );
        failed.stop();
        assert!(matches!(failed.channel, Channel::Failed(_)));
        assert!(!failed.channel.accepts_reply());
    }
    #[test]
    fn overflow_drops_capture_and_stays_failed_after_stop_ack() {
        let mut input = Input::new(InputId {
            epoch: 1,
            serial: 1,
        });
        {
            let mut q = input.sig.q.lock().unwrap();
            q.reply([0; 36]);
            q.lease = Lease::Active(Instant::now() + ms(10000));
            for _ in 0..128 {
                assert!(q.push(Packet(2, 1, 1)));
            }
        }
        input.capture = Capture::Polling;
        assert!(!input.send(Packet(2, 1, 0)));
        assert!(!input.captured() && !input.capture.polling() && !input.diagnostic_ready());
        let mut q = input.sig.q.lock().unwrap();
        q.reply([1; 36]);
        assert!(q.events.is_empty() && q.lease.until().is_none());
        assert!(q.finish(Ok(())).is_some());
        assert!(matches!(q.channel, Channel::Failed(_)));
    }
    #[test]
    fn camera_deltas_stay_relative_after_coalescing_and_transport() {
        let mut q = Queue::default();
        assert!(q.push(Packet(1, -24, 7)));
        assert!(q.push(Packet(1, 5, -3)));
        assert_eq!(q.events.len(), 1);
        let packet = Packet::parse(q.events[0].bytes());
        let input = packet.into_input().unwrap();
        assert_eq!(input.r#type, INPUT_MOUSE);
        let movement = unsafe { input.Anonymous.mi };
        assert_eq!((movement.dx, movement.dy), (-19, 4));
        assert_eq!(movement.dwFlags, MOUSEEVENTF_MOVE);
    }
    #[test]
    fn queue() {
        let mut q = Queue::default();
        assert!(q.push(Packet(1, 1, 2)));
        q.push(Packet(1, 2, 3));
        q.push(Packet(2, 1, 1));
        q.push(Packet(1, -1, 3));
        assert_eq!(q.events.len(), 3);
        assert_eq!(q.events[0], Packet(1, 3, 5));
        q.lease = Lease::Active(Instant::now());
        q.revoke();
        assert!(q.lease.pending() && q.events.is_empty());
        for _ in 0..128 {
            assert!(q.push(Packet(5, 0, 0)))
        }
        assert!(!q.push(Packet(5, 0, 0)))
    }
    #[test]
    fn protocol() {
        for p in [Packet(1, -10, 100), Packet(2, 5, 0), Packet(3, 0x11c, 1)] {
            assert!(p.valid());
            assert_eq!(Packet::parse(p.bytes()), p)
        }
        assert!(!Packet(1, i32::MIN, 0).valid());
        assert!(!Packet(2, 0, 1).valid());
    }
}
impl Input {
    pub fn visible_cursor(&self) -> bool {
        let q = self.sig.q.lock().unwrap();
        q.channel == Channel::Ready && q.seq > 0 && get(&q.reply, 8) == 1
    }
    pub fn diagnostic_ready(&self) -> bool {
        self.sig.q.lock().unwrap().channel == Channel::Ready
    }
}

#[cfg(test)]
mod live_protocol_tests {
    use super::*;
    #[test]
    fn local_receiver_does_not_inject_when_unarmed() {
        let name = nonce();
        let mut server = Pipe::server(&name).unwrap();
        let id = session(pid()).unwrap();
        let client = thread::spawn(move || receiver(Pipe::open(&name, pid()).unwrap(), id));
        let t = Instant::now() + ms(3000);
        assert_eq!(server.accept(Some(t)).unwrap(), pid());
        for action in [
            Packet(0, 0, 0),
            Packet(0, 1, 0),
            Packet(5, 0, 0),
            Packet(0, 0, 0),
            Packet(7, 0, 0),
        ] {
            let b = action.bytes();
            server.write(&b[..4], t).unwrap();
            server.write(&b[4..], t).unwrap();
            let mut reply = [0; 36];
            server.read(&mut reply, Some(t)).unwrap();
            assert_eq!(get(&reply, 0) as u32, id);
            assert_eq!(&reply[20..], &[0; 16]);
        }
        client.join().unwrap().unwrap();
    }
    #[test]
    fn reject_unsupported_operations() {
        for e in [
            Packet(1, 1000001, 0),
            Packet(2, 1, 2),
            Packet(3, 0x80, 1),
            Packet(4, 2, 0),
            Packet(4, 0, 120001),
            Packet(8, 0, 0),
        ] {
            assert!(!e.valid())
        }
    }
    #[test]
    fn stale_lease_resets_queue() {
        let mut q = Queue {
            lease: Lease::Active(Instant::now() - ms(1)),
            ..Queue::default()
        };
        q.push(Packet(1, 1, 0));
        assert!(q.lease.expired(Instant::now()));
        q.revoke();
        q.reply([0; 36]);
        q.set_lease(true, Instant::now());
        assert!(q.lease.pending() && q.events.is_empty());
    }
}

#[cfg(test)]
mod lease_tests {
    use super::*;
    #[test]
    fn receiver_rechecks_expiry_after_read_before_renewing_or_delivering() {
        let expired = Instant::now() - ms(1);
        for initial in [Receiver::AwaitingFirst(expired), Receiver::Armed(expired)] {
            for p in [Packet(1, 1, 0), Packet(0, 1, 0)] {
                let mut state = initial;
                let mut held = Held::default();
                let mut sent = Vec::new();
                assert!(
                    state
                        .receive(p, &mut held, |p| {
                            sent.push(p);
                            Ok(())
                        })
                        .is_err()
                );
                assert!(sent.is_empty());
                assert_eq!(state, Receiver::Closing);
            }
        }
        let mut state = Receiver::Armed(expired);
        let mut held = Held(vec![Packet(3, 17, 1)]);
        let mut sent = Vec::new();
        let result = state.receive(Packet(1, 4, 0), &mut held, |p| {
            sent.push(p);
            Ok(())
        });
        // Never let a synthetic key reach the real Drop implementation.
        let leftover = std::mem::take(&mut held.0);
        assert!(result.is_err() && leftover.is_empty());
        assert_eq!(sent, [Packet(3, 17, 0)]);
    }
    #[test]
    fn receiver_disarm_and_close_gate_packets_and_deadlines() {
        let mut held = Held::default();
        let t = Instant::now() + ms(20000);
        let mut state = Receiver::AwaitingFirst(t);
        assert_eq!(state.deadline(), Some(t));
        let mut seen = Vec::new();
        for (packet, count, has_deadline) in [
            (Packet(1, 1, 0), 0, false),
            (Packet(0, 1, 0), 0, true),
            (Packet(1, 1, 0), 1, true),
            (Packet(2, 1, 1), 2, true),
            (Packet(3, 17, 1), 3, true),
            (Packet(5, 0, 0), 4, true),
            (Packet(6, 0, 0), 5, false),
            (Packet(1, 1, 0), 5, false),
            (Packet(7, 0, 0), 5, false),
        ] {
            let moved = state
                .receive(packet, &mut held, |p| {
                    seen.push(p);
                    Ok(())
                })
                .unwrap();
            assert_eq!(seen.len(), count);
            assert_eq!(moved, count == 1);
            assert_eq!(state.deadline().is_some(), has_deadline);
        }
        assert_eq!(seen[3..], [Packet(2, 1, 0), Packet(3, 17, 0)]);
        assert!(
            state
                .receive(Packet(0, 1, 0), &mut held, |_| panic!())
                .is_err()
        );
        assert_eq!(state, Receiver::Closing);
    }
    #[test]
    fn failed_injection_does_not_commit_a_press_or_a_release() {
        let mut held = Held::default();
        let down = Packet(3, 17, 1);
        let up = Packet(3, 17, 0);
        assert!(held.apply(down, |_| bail!("failure")).is_err());
        assert!(matches!(held.change(down), KeyChange::Press));
        held.apply(down, |_| Ok(())).unwrap();
        assert!(held.apply(up, |_| bail!("failure")).is_err());
        assert!(matches!(held.change(up), KeyChange::Release(0)));
        held.apply(up, |_| Ok(())).unwrap();
        assert!(held.0.is_empty());
    }
    #[test]
    fn duplicate_down_and_unowned_up_are_ignored() {
        let mut held = Held::default();
        let mut sent = Vec::new();
        for op in [2, 3] {
            for d in [0, 1, 1, 0, 0] {
                held.apply(Packet(op, 1, d), |p| {
                    sent.push(p);
                    Ok(())
                })
                .unwrap();
            }
        }
        assert!(held.0.is_empty());
        assert_eq!(
            sent,
            [
                Packet(2, 1, 1),
                Packet(2, 1, 0),
                Packet(3, 1, 1),
                Packet(3, 1, 0)
            ]
        );
    }
    #[test]
    fn pointer_release_does_not_release_keys() {
        let mut held = Held(vec![Packet(2, 1, 1), Packet(3, 0x11, 1)]);
        let mut out = Vec::new();
        held.release_with(true, |p| {
            out.push(p);
            Ok(())
        })
        .unwrap();
        let keys = std::mem::take(&mut held.0);
        assert_eq!(keys, [Packet(3, 0x11, 1)]);
        assert_eq!(out, [Packet(2, 1, 0)]);
    }
    #[test]
    fn release_attempts_every_transition_and_retains_failed_ones() {
        let mut held = Held(vec![Packet(2, 2, 1), Packet(3, 0x11, 1)]);
        let mut attempts = 0;
        let result = held.release_with(false, |p| {
            attempts += 1;
            ensure!(p.0 != 2);
            Ok(())
        });
        let pending = std::mem::take(&mut held.0);
        assert!(result.is_err());
        assert_eq!(attempts, 2);
        assert_eq!(pending, [Packet(2, 2, 1)]);
    }
    #[test]
    fn full_queue_never_drops_a_release_silently() {
        let mut q = Queue {
            lease: Lease::Active(Instant::now() + ms(1500)),
            ..Queue::default()
        };
        for _ in 0..128 {
            assert!(q.push(Packet(2, 1, 1)))
        }
        assert!(!q.push(Packet(2, 1, 0)));
        q.revoke();
        assert!(q.lease.pending() && q.events.is_empty());
    }
}
