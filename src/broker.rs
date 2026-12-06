//! Non-blocking D-Bus client for the ascii-orbit GNOME Shell extension
//! (pointer, fullscreen / lock / idle / overview, "is this bare desktop?")
//! and UPower (on battery?). Never blocks a frame: calls are sent, replies
//! are matched by serial when the bus fd becomes readable.
//!
//! Without the extension everything degrades: `live` stays false and the
//! caller falls back to X11 pointer queries.

use dbus::Message;
use dbus::arg::{PropMap, RefArg};
use dbus::channel::{BusType, Channel};
use dbus::message::MessageType;
use std::time::{Duration, Instant};

const NAME: &str = "local.AsciiOrbit";
const PATH: &str = "/local/AsciiOrbit";
/// A call with no reply after this long is dropped and retried.
const REPLY_TIMEOUT: Duration = Duration::from_millis(1500);

type Pending = Option<(u32, Instant)>;

fn expired(p: Pending, now: Instant) -> bool {
    p.is_some_and(|(_, t)| now.duration_since(t) > REPLY_TIMEOUT)
}

fn serial(p: Pending) -> Option<u32> {
    p.map(|(s, _)| s)
}

#[derive(Default, Clone, Debug, PartialEq)]
pub struct ShellState {
    pub fullscreen: Vec<bool>,
    pub locked: bool,
    pub overview: bool,
    pub idle: bool,
}

pub struct Broker {
    bus: Option<Channel>,
    sys: Option<Channel>,
    pub live: bool,
    pub ptr: Option<(i32, i32)>,
    pub state: ShellState,
    pub desk: bool,
    pub on_battery: bool,
    // (serial, sent at): a reply that never comes must not block retries forever
    pending_ptr: Pending,
    pending_state: Pending,
    pending_desk: Pending,
    pending_bat: Pending,
    retry_at: Instant,
    reask_at: Instant,
    bat_at: Instant,
    pub changed: bool,
}

fn call(dest: &str, path: &str, iface: &str, method: &str) -> Message {
    let mut m = Message::new_method_call(dest, path, iface, method).expect("valid dbus names");
    m.set_auto_start(false);
    m
}

fn parse_state(m: &PropMap) -> ShellState {
    let b = |k: &str| m.get(k).and_then(|v| v.0.as_u64()).unwrap_or(0) != 0;
    ShellState {
        fullscreen: m
            .get("fullscreen")
            .and_then(|v| v.0.as_iter())
            .map(|i| i.map(|x| x.as_u64().unwrap_or(0) != 0).collect())
            .unwrap_or_default(),
        locked: b("locked"),
        overview: b("overview"),
        idle: b("idle"),
    }
}

impl Broker {
    pub fn new() -> Broker {
        let bus = Channel::get_private(BusType::Session).ok().map(|mut c| {
            c.set_watch_enabled(true);
            for rule in [
                format!("type='signal',interface='{NAME}',member='StateChanged'"),
                format!("type='signal',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='{NAME}'"),
            ] {
                let m = call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "AddMatch").append1(rule);
                let _ = c.send_with_reply_and_block(m, Duration::from_millis(500));
            }
            c
        });
        let sys = Channel::get_private(BusType::System).ok().map(|mut c| {
            c.set_watch_enabled(true);
            c
        });
        let now = Instant::now();
        let mut b = Broker {
            bus,
            sys,
            live: false,
            ptr: None,
            state: ShellState::default(),
            desk: true,
            on_battery: false,
            pending_ptr: None,
            pending_state: None,
            pending_desk: None,
            pending_bat: None,
            retry_at: now,
            reask_at: now,
            bat_at: now,
            changed: false,
        };
        b.ask_state();
        b
    }

    pub fn fds(&self) -> Vec<i32> {
        [&self.bus, &self.sys]
            .iter()
            .filter_map(|c| c.as_ref().map(|c| c.watch().fd))
            .collect()
    }

    fn ask_state(&mut self) {
        if let Some(c) = &self.bus {
            self.pending_state = c
                .send(call(NAME, PATH, NAME, "State"))
                .ok()
                .map(|s| (s, Instant::now()));
            c.flush();
        }
    }

    /// Ask for the pointer (once per frame; skipped while a call is in flight).
    pub fn poll_pointer(&mut self) {
        if !self.live || self.pending_ptr.is_some() {
            return;
        }
        if let Some(c) = &self.bus {
            self.pending_ptr = c
                .send(call(NAME, PATH, NAME, "Pointer"))
                .ok()
                .map(|s| (s, Instant::now()));
            c.flush();
        }
    }

    /// Ask whether root-coordinate (x, y) is bare desktop (no window, panel or dock on top).
    pub fn ask_desktop(&mut self, x: i32, y: i32) {
        if !self.live || self.pending_desk.is_some() {
            return;
        }
        if let Some(c) = &self.bus {
            self.pending_desk = c
                .send(call(NAME, PATH, NAME, "OverDesktop").append2(x, y))
                .ok()
                .map(|s| (s, Instant::now()));
            c.flush();
        }
    }

    /// Housekeeping + read replies. Call every loop iteration.
    pub fn pump(&mut self) {
        let now = Instant::now();
        for p in [
            &mut self.pending_ptr,
            &mut self.pending_state,
            &mut self.pending_desk,
            &mut self.pending_bat,
        ] {
            if expired(*p, now) {
                *p = None;
            }
        }
        // a lost StateChanged must never leave us paused for good: re-ask while paused
        if self.live && self.paused() && now >= self.reask_at && self.pending_state.is_none() {
            self.reask_at = now + Duration::from_secs(10);
            self.ask_state();
        }
        if !self.live && now >= self.retry_at && self.pending_state.is_none() {
            self.retry_at = now + Duration::from_secs(5);
            self.ask_state();
        }
        if now >= self.bat_at && self.pending_bat.is_none() {
            self.bat_at = now + Duration::from_secs(30);
            if let Some(c) = &self.sys {
                let m = call(
                    "org.freedesktop.UPower",
                    "/org/freedesktop/UPower",
                    "org.freedesktop.DBus.Properties",
                    "Get",
                )
                .append2("org.freedesktop.UPower", "OnBattery");
                self.pending_bat = c.send(m).ok().map(|s| (s, Instant::now()));
                c.flush();
            }
        }
        let mut msgs = Vec::new();
        if let Some(c) = &self.bus {
            let _ = c.read_write(Some(Duration::ZERO));
            while let Some(m) = c.pop_message() {
                msgs.push(m);
            }
        }
        for m in msgs {
            self.session_msg(m);
        }
        if let Some(c) = &self.sys {
            let _ = c.read_write(Some(Duration::ZERO));
            while let Some(m) = c.pop_message() {
                if m.get_reply_serial().is_some()
                    && m.get_reply_serial() == serial(self.pending_bat)
                {
                    self.pending_bat = None;
                    if m.msg_type() == MessageType::MethodReturn {
                        let v: Option<dbus::arg::Variant<Box<dyn RefArg>>> = m.get1();
                        let bat = v.and_then(|v| v.0.as_u64()).unwrap_or(0) != 0;
                        if bat != self.on_battery {
                            self.on_battery = bat;
                            self.changed = true;
                        }
                    }
                }
            }
        }
    }

    fn session_msg(&mut self, mut m: Message) {
        let rs = m.get_reply_serial();
        let ok = m.msg_type() == MessageType::MethodReturn;
        if m.msg_type() == MessageType::Signal {
            match m.member().as_deref() {
                Some("StateChanged") => {
                    if let Some(p) = m.get1::<PropMap>() {
                        self.live = true;
                        self.set_state(parse_state(&p));
                    }
                }
                Some("NameOwnerChanged") => {
                    let (_, _, new): (Option<String>, Option<String>, Option<String>) = m.get3();
                    if new.as_deref().unwrap_or("").is_empty() {
                        self.live = false;
                        self.ptr = None;
                        self.set_state(ShellState::default());
                    } else {
                        self.ask_state();
                    }
                }
                _ => {}
            }
            return;
        }
        if rs.is_none() {
            return;
        }
        if rs == serial(self.pending_ptr) {
            self.pending_ptr = None;
            self.ptr = if ok {
                m.read3::<i32, i32, u32>().ok().map(|(x, y, _)| (x, y))
            } else {
                None
            };
            if !ok {
                self.live = false;
            }
        } else if rs == serial(self.pending_state) {
            self.pending_state = None;
            if ok {
                self.live = true;
                if let Some(p) = m.get1::<PropMap>() {
                    self.set_state(parse_state(&p));
                }
            } else {
                // older extension without State() still answers Pointer
                let unknown = m
                    .as_result()
                    .err()
                    .map(|e| e.name() == Some("org.freedesktop.DBus.Error.UnknownMethod"));
                self.live = unknown == Some(true);
            }
        } else if rs == serial(self.pending_desk) {
            self.pending_desk = None;
            self.desk = if ok {
                m.get1::<bool>().unwrap_or(true)
            } else {
                true
            };
        }
    }

    fn set_state(&mut self, s: ShellState) {
        if s != self.state {
            self.state = s;
            self.changed = true;
        }
    }

    pub fn paused(&self) -> bool {
        let s = &self.state;
        s.locked
            || s.idle
            || s.overview
            || (!s.fullscreen.is_empty() && s.fullscreen.iter().all(|f| *f))
    }

    pub fn any_fullscreen(&self) -> bool {
        self.state.fullscreen.iter().any(|f| *f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_call_expires_after_timeout() {
        let t = Instant::now();
        assert!(!expired(None, t + Duration::from_secs(9)));
        assert!(!expired(Some((1, t)), t + Duration::from_millis(500)));
        assert!(expired(Some((1, t)), t + Duration::from_secs(2)));
    }
}
