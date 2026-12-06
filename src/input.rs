//! Raw mouse/touchpad devices for instant wake on motion and click pulses.
//!
//! Optional: needs read access to /dev/input (the `input` group). Most users
//! do not have it; then motion is detected by polling the pointer instead.
//! Devices with keyboard keys are never opened.

use std::fs;
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

const EV_KEY: u32 = 1;
const EV_REL: u32 = 2;
const EV_ABS: u32 = 3;
const BTN_LEFT: u32 = 0x110;
const REL_WHEEL: u32 = 0x08;
const KEY_A: u32 = 30;

pub struct Mice {
    devs: Vec<(String, fs::File)>,
    scan_at: Instant,
    last_press: Instant,
    pub quiet_until: Instant,
    pub denied: bool,
}

fn bits(path: &str) -> Vec<u64> {
    // words are printed most significant first
    let s = fs::read_to_string(path).unwrap_or_default();
    s.split_whitespace()
        .rev()
        .map(|w| u64::from_str_radix(w, 16).unwrap_or(0))
        .collect()
}

fn has(b: &[u64], bit: u32) -> bool {
    b.get((bit / 64) as usize)
        .is_some_and(|w| w >> (bit % 64) & 1 == 1)
}

/// A pointer with a left button and no letter keys.
pub fn is_mouse(ev: &[u64], key: &[u64]) -> bool {
    has(ev, EV_KEY)
        && (has(ev, EV_REL) || has(ev, EV_ABS))
        && has(key, BTN_LEFT)
        && !has(key, KEY_A)
}

impl Mice {
    pub fn new() -> Mice {
        let now = Instant::now();
        let mut m = Mice {
            devs: Vec::new(),
            scan_at: now,
            last_press: now,
            quiet_until: now,
            denied: false,
        };
        m.scan();
        m
    }

    pub fn scan(&mut self) {
        self.scan_at = Instant::now() + Duration::from_secs(10);
        let Ok(dir) = fs::read_dir("/sys/class/input") else {
            return;
        };
        let mut denied = false;
        for e in dir.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.starts_with("event") || self.devs.iter().any(|d| d.0 == name) {
                continue;
            }
            let caps = format!("/sys/class/input/{name}/device/capabilities");
            if !is_mouse(&bits(&format!("{caps}/ev")), &bits(&format!("{caps}/key"))) {
                continue;
            }
            use std::os::unix::fs::OpenOptionsExt;
            match fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(format!("/dev/input/{name}"))
            {
                Ok(f) => self.devs.push((name, f)),
                Err(_) => denied = true,
            }
        }
        self.denied = denied && self.devs.is_empty();
    }

    /// Any mouse or touchpad open? Then motion events tell us when the pointer moves.
    pub fn live(&self) -> bool {
        !self.devs.is_empty()
    }

    /// fds to poll (empty while throttled after recent motion).
    pub fn fds(&self) -> Vec<i32> {
        if Instant::now() < self.quiet_until {
            Vec::new()
        } else {
            self.devs.iter().map(|d| d.1.as_raw_fd()).collect()
        }
    }

    /// Read pending events: (moved, pressed, wheel notches; + = away from user).
    pub fn read(&mut self) -> (bool, bool, i32) {
        if Instant::now() >= self.scan_at {
            self.scan();
        }
        let (mut moved, mut pressed, mut wheel) = (false, false, 0);
        let mut buf = [0u8; 24 * 64];
        self.devs.retain_mut(|(_, f)| {
            loop {
                use std::io::Read;
                match f.read(&mut buf) {
                    Ok(0) => break false,
                    Ok(n) => {
                        for ev in buf[..n].chunks_exact(24) {
                            let typ = u16::from_ne_bytes([ev[16], ev[17]]) as u32;
                            let code = u16::from_ne_bytes([ev[18], ev[19]]) as u32;
                            let val = i32::from_ne_bytes([ev[20], ev[21], ev[22], ev[23]]);
                            if typ == EV_KEY && code == BTN_LEFT && val == 1 {
                                pressed = true;
                            } else if typ == EV_REL && code == REL_WHEEL {
                                wheel += val;
                            } else if typ == EV_REL || typ == EV_ABS {
                                moved = true;
                            }
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break true,
                    Err(_) => break false, // unplugged
                }
            }
        });
        let now = Instant::now();
        if pressed && now.duration_since(self.last_press) < Duration::from_millis(35) {
            pressed = false; // remapped mice report twice
        } else if pressed {
            self.last_press = now;
        }
        if moved {
            self.quiet_until = now + Duration::from_millis(30); // a 1000 Hz mouse costs ~nothing
        }
        (moved, pressed, wheel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mouse_filter() {
        let ev = vec![(1 << EV_KEY) | (1 << EV_REL)];
        let mut key = vec![0u64; 6];
        key[(BTN_LEFT / 64) as usize] |= 1 << (BTN_LEFT % 64);
        assert!(is_mouse(&ev, &key));
        key[0] |= 1 << KEY_A; // has letter keys: keyboard, never opened
        assert!(!is_mouse(&ev, &key));
        assert!(!is_mouse(&[1 << EV_KEY], &[0, 0, 0, 0, 1 << 16]));
    }
}
