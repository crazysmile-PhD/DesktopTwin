use crate::{
    agent::{button, cursor, key, mouse, send},
    bridge::{self, Pipe},
    common::*,
};
use std::{collections::VecDeque, sync::Condvar};
use windows_sys::Win32::UI::Input::*;
#[derive(Clone, Copy, Debug, PartialEq)]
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
impl Held {
    // Commit each transition only after successful injection. Ignore duplicate
    // button-down or orphan up packets, including those arriving after reset.
    fn apply(&mut self, p: Packet, inject: impl FnOnce(Packet) -> Result<()>) -> Result<()> {
        if !matches!(p.0, 2 | 3) {
            return inject(p);
        }
        let index = self.0.iter().position(|q| q.0 == p.0 && q.1 == p.1);
        match (index, p.2 == 1) {
            (Some(i), false) => {
                inject(p)?;
                self.0.swap_remove(i);
            }
            (None, true) => {
                inject(p)?;
                self.0.push(p);
            }
            _ => {}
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
pub fn receiver(mut p: Pipe, id: u32) -> Result<()> {
    let mut held = Held(Vec::with_capacity(12));
    let mut armed = false;
    let mut moves = 0i64;
    let mut deadline = Some(Instant::now() + ms(20000));
    loop {
        let mut buf = [0; 9];
        p.read(&mut buf, deadline)?;
        let packet = Packet::parse(buf);
        ensure!(packet.valid());
        let Packet(op, x, _) = packet;
        match op {
            0 => {
                armed = x == 1;
                if !armed {
                    held.release(false)?
                }
            }
            6 | 7 => {
                armed = false;
                held.release(false)?
            }
            5 => held.release(true)?,
            _ if armed => {
                held.apply(packet, Packet::inject)?;
                if op == 1 {
                    moves += 1
                }
            }
            _ => {}
        }
        deadline = armed.then(|| Instant::now() + ms(1500));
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
        if op == 7 {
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
    until: Option<Instant>,
    revoke: bool,
    query: bool,
    reply: [u8; 36],
    seq: u64,
    channel: Channel,
}
impl Default for Queue {
    fn default() -> Self {
        Self {
            events: VecDeque::with_capacity(128),
            until: None,
            revoke: false,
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
        self.channel = Channel::Stopping;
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
        if p.0 == 1 {
            if let Some(t) = self.events.back_mut().filter(|t| t.0 == 1) {
                let q = Packet(1, t.1 + p.1, t.2 + p.2);
                if !q.valid() {
                    return false;
                }
                *t = q;
                return true;
            }
        }
        if self.events.len() >= 128 {
            return false;
        }
        self.events.push_back(p);
        true
    }
    fn revoke(&mut self) {
        if self.until.take().is_some() {
            self.revoke = true
        }
        self.events.clear()
    }
    fn expired(&self) -> bool {
        self.until.is_some_and(|e| Instant::now() >= e)
    }
}
#[derive(Default)]
struct Signal {
    q: Mutex<Queue>,
    wake: Condvar,
}
fn pump(s: &Signal, mut pipe: Pipe, id: u32) -> Result<()> {
    let mut first = true;
    let mut armed = false;
    let mut beat = Instant::now();
    loop {
        let packet = {
            let mut q = s.q.lock().unwrap();
            loop {
                if !q.channel.accepts_reply() {
                    break Packet(7, 0, 0);
                }
                if q.expired() {
                    q.revoke()
                }
                if first || q.revoke {
                    first = false;
                    q.revoke = false;
                    armed = false;
                    break Packet(0, 0, 0);
                }
                if armed != q.until.is_some() {
                    armed = q.until.is_some();
                    break Packet(0, armed as _, 0);
                }
                if armed {
                    if let Some(p) = q.events.pop_front() {
                        q.query = false;
                        break p;
                    }
                }
                if q.query || (armed && Instant::now() >= beat) {
                    q.query = false;
                    break Packet(0, armed as _, 0);
                }
                q = if armed {
                    s.wake
                        .wait_timeout(q, beat.saturating_duration_since(Instant::now()))
                        .unwrap()
                        .0
                } else {
                    s.wake.wait(q).unwrap()
                };
            }
        };
        let end = Instant::now() + ms(1000);
        pipe.write(&packet.bytes(), end)?;
        let mut bytes = [0; 36];
        pipe.read(&mut bytes, Some(end))?;
        ensure!(get(&bytes, 0) as u32 == id, "wrong input peer");
        if packet.0 == 7 {
            break;
        }
        beat = Instant::now() + ms(50);
        s.q.lock().unwrap().reply(bytes);
    }
    Ok(())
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
    pub captured: bool,
    pub raw: u64,
    clicks: u64,
    native_keys: u64,
    released: bool,
    registered: HWND,
    clip: Option<RECT>,
    last: Option<Instant>,
    pub polling: bool,
    held: bool,
    prior: Option<RAWINPUTDEVICE>,
    absolute: Option<(i32, i32)>,
    buttons: u8,
}
impl Input {
    pub fn start(session: u32, epoch: u64, mail: Mail) -> RelativeInput {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = InputId {
            epoch,
            serial: NEXT.fetch_add(1, Ordering::Relaxed),
        };
        let input = Self::new(id);
        let s = input.sig.clone();
        let flag = input.alive.clone();
        thread::spawn(move || {
            let r = bridge::launch(session, "input", elevated(), &flag)
                .and_then(|peer| pump(&s, peer.pipe, session));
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
            captured: false,
            raw: 0,
            clicks: 0,
            native_keys: 0,
            released: false,
            registered: null_mut(),
            clip: None,
            last: None,
            polling: false,
            held: false,
            prior: None,
            absolute: None,
            buttons: 0,
        }
    }
    pub fn status(&self) -> Json {
        let q = self.sig.q.lock().unwrap();
        let a = &q.reply;
        json!({"ready":q.channel == Channel::Ready,"captured":self.captured,"rawMoves":self.raw,"nativeClicks":self.clicks,"nativeKeys":self.native_keys,"capturePolling":self.polling,"failure":q.channel.failure(),"status":{"sessionId":get(a,0),"foregroundPid":get(a,4),"cursorVisible":get(a,8)==1,"cursorX":get(a,12),"cursorY":get(a,16),"injectedMoves":i64::from_le_bytes(a[20..28].try_into().unwrap()),"heldCount":get(a,32),"sequence":q.seq}})
    }
    pub fn send(&mut self, p: Packet) -> bool {
        let mut q = self.sig.q.lock().unwrap();
        if q.channel != Channel::Ready || q.until.is_none() || q.expired() {
            return false;
        }
        let empty = q.events.is_empty();
        if !q.push(p) {
            q.channel = Channel::Failed("相对鼠标输入队列已满或数据无效".into());
            q.revoke();
            drop(q);
            self.sig.wake.notify_one();
            self.off();
            return false;
        }
        if empty {
            self.sig.wake.notify_one()
        }
        true
    }
    fn lease(&self, allow: bool) {
        let mut q = self.sig.q.lock().unwrap();
        if !allow || q.expired() {
            q.revoke()
        }
        let was = q.until.is_some();
        if allow && q.channel == Channel::Ready {
            q.until = Some(Instant::now() + ms(250))
        }
        if was != allow || q.revoke {
            self.sig.wake.notify_one()
        }
    }
    pub fn diagnostic(&mut self, p: Packet) -> bool {
        self.held = p.0 == 3 && p.2 == 1;
        self.lease(true);
        self.send(p)
    }
    pub fn release(&mut self) {
        self.captured = false;
        self.held = false;
        self.buttons = 0;
        self.lease(false);
        self.absolute = None;
        unsafe {
            if let Some(r) = self.clip.take() {
                let mut now = zeroed();
                if GetClipCursor(&mut now) != 0
                    && (r.left, r.top, r.right, r.bottom)
                        == (now.left, now.top, now.right, now.bottom)
                {
                    ClipCursor(null());
                }
            }
            if !self.registered.is_null() {
                let mut dev = self.prior.take().unwrap_or_default();
                if dev.usUsage == 0 {
                    dev.usUsagePage = 1;
                    dev.usUsage = 2;
                    dev.dwFlags = RIDEV_REMOVE;
                }
                RegisterRawInputDevices(&dev, 1, size_of::<RAWINPUTDEVICE>() as _);
                self.registered = null_mut();
            }
        }
    }
    pub fn off(&mut self) {
        self.polling = false;
        self.last = None;
        self.release()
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
                self.polling = true;
                if !self.captured && self.last.is_none_or(|v| v.elapsed() >= ms(250)) {
                    q.query = true;
                    self.last = Some(now);
                    self.sig.wake.notify_one()
                }
                q.seq > 0 && get(&q.reply, 8) == 0
            };
            let alt = GetAsyncKeyState(18) < 0;
            if alt && GetAsyncKeyState(17) < 0 {
                self.released = true
            }
            let over = PtInRect(&r, pt) != 0;
            let should =
                hidden && over && !alt && !self.released && (self.captured || self.buttons == 0);
            if !should && self.captured {
                self.release()
            }
            if should && !self.captured {
                let mut n = 0;
                let len = size_of::<RAWINPUTDEVICE>() as u32;
                GetRegisteredRawInputDevices(null_mut(), &mut n, len);
                let mut all = vec![RAWINPUTDEVICE::default(); n as usize];
                if n > 0 {
                    GetRegisteredRawInputDevices(all.as_mut_ptr(), &mut n, len);
                    self.prior = all
                        .into_iter()
                        .find(|v| v.usUsagePage == 1 && v.usUsage == 2)
                }
                let raw = RAWINPUTDEVICE {
                    usUsagePage: 1,
                    usUsage: 2,
                    dwFlags: 0,
                    hwndTarget: main,
                };
                if RegisterRawInputDevices(&raw, 1, len) != 0 {
                    self.registered = main;
                    self.captured = true;
                }
            }
            if self.captured {
                if ClipCursor(&r) != 0 {
                    self.clip = Some(r)
                }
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
                    self.released = true
                }
                if self.captured {
                    self.release()
                }
                return false;
            }
            if code == WM_INPUT && self.captured {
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
                    let a = raw.data.mouse;
                    let (mut dx, mut dy) = (a.lLastX, a.lLastY);
                    if a.usFlags & 1 != 0 {
                        let vs = a.usFlags & 2 != 0;
                        let (x, y) = (
                            (dx as i64 * GetSystemMetrics(if vs { 78 } else { 0 }) as i64 / 65535)
                                as i32,
                            (dy as i64 * GetSystemMetrics(if vs { 79 } else { 1 }) as i64 / 65535)
                                as i32,
                        );
                        let old = self.absolute.replace((x, y)).unwrap_or((x, y));
                        dx = x - old.0;
                        dy = y - old.1
                    } else {
                        self.absolute = None
                    }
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
                if down {
                    self.buttons |= 1 << b;
                    self.released = false
                } else {
                    self.buttons &= !(1 << b)
                }
                if self.captured {
                    return self.send(Packet(2, b, down as _));
                }
            }
            if self.captured && matches!(code, 0x20a | 0x20e) {
                return self.send(Packet(
                    4,
                    (code == 0x20e) as _,
                    (m.wParam >> 16) as i16 as i32,
                ));
            }
            self.captured && code == WM_MOUSEMOVE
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
        q.reply([3; 36]);
        assert_eq!(q.channel, Channel::Stopped);
        let mut failed = Queue::default();
        assert!(
            failed
                .finish(Err(anyhow!("start failed")))
                .unwrap()
                .contains("start failed")
        );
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
            q.until = Some(Instant::now() + ms(10000));
            for _ in 0..128 {
                assert!(q.push(Packet(2, 1, 1)));
            }
        }
        input.captured = true;
        input.polling = true;
        assert!(!input.send(Packet(2, 1, 0)));
        assert!(!input.captured && !input.polling && !input.diagnostic_ready());
        let mut q = input.sig.q.lock().unwrap();
        q.reply([1; 36]);
        assert!(q.events.is_empty() && q.until.is_none());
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
        q.until = Some(Instant::now());
        q.revoke();
        assert!(q.revoke && q.events.is_empty());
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
            until: Some(Instant::now() - ms(1)),
            ..Queue::default()
        };
        q.push(Packet(1, 1, 0));
        assert!(q.expired());
        q.revoke();
        q.until = Some(Instant::now() + ms(100));
        assert!(q.revoke && q.events.is_empty());
    }
}

#[cfg(test)]
mod lease_tests {
    use super::*;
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
        let mut q = Queue::default();
        q.until = Some(Instant::now() + ms(1500));
        for _ in 0..128 {
            assert!(q.push(Packet(2, 1, 1)))
        }
        assert!(!q.push(Packet(2, 1, 0)));
        q.revoke();
        assert!(q.revoke && q.events.is_empty());
    }
}
