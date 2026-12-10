//! zyvon-bootkey — the edition 4 (Fast) boot window.
//!
//! Runs early in boot, in parallel with everything else (nothing waits for
//! it). For `--window` milliseconds it looks at every keyboard's *current*
//! key state (EVIOCGKEY), so a key held since power-on counts immediately —
//! no need to press it at the right moment. When any key is held it starts
//! the recovery menu (`--action`, default `systemctl --no-block start
//! zyvon-recovery.service`); otherwise it exits silently and boot simply
//! carries on.
//!
//!   zyvon-bootkey [--window MS] [--action CMD] [--no-hint] [--probe]
//!
//! `--probe` prints the keyboards found and the keys held right now (for
//! testing), then exits. `--held` exits 0 while any key is held, 1 otherwise
//! (the recovery menu waits for the key to be released).

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;
use std::process::{Command, exit};
use std::thread::sleep;
use std::time::{Duration, Instant};

unsafe extern "C" {
    fn ioctl(fd: i32, request: u64, ...) -> i32;
}

const EV_KEY: u64 = 0x01;
/// (KEY_MAX + 1) / 8 — KEY_MAX is 0x2ff.
const KEY_BYTES: usize = 96;
const KEY_A: usize = 30;
const KEY_Z: usize = 44;
const KEY_N: usize = 49;
/// Real keyboard keys (KEY_ESC .. KEY_MICMUTE); excludes BTN_* (mouse,
/// joystick) and the high media/brightness codes some firmware "holds".
const KEY_LAST_REAL: usize = 248;
const O_NONBLOCK: i32 = 0o4000;
const O_CLOEXEC: i32 = 0o2000000;

/// _IOC(_IOC_READ, 'E', nr, len)
const fn eviocg(nr: u64, len: u64) -> u64 {
    (2u64 << 30) | (len << 16) | ((b'E' as u64) << 8) | nr
}

fn bit(buf: &[u8; KEY_BYTES], n: usize) -> bool {
    buf[n / 8] & (1 << (n % 8)) != 0
}

/// Key capability bitmap, or None when the ioctl fails.
fn key_caps(f: &File) -> Option<[u8; KEY_BYTES]> {
    let mut caps = [0u8; KEY_BYTES];
    // EVIOCGBIT(EV_KEY, len) = _IOC(READ, 'E', 0x20 + EV_KEY, len)
    let r = unsafe { ioctl(f.as_raw_fd(), eviocg(0x20 + EV_KEY, KEY_BYTES as u64), caps.as_mut_ptr()) };
    (r >= 0).then_some(caps)
}

/// Keys held right now (EVIOCGKEY).
fn key_state(f: &File) -> Option<[u8; KEY_BYTES]> {
    let mut st = [0u8; KEY_BYTES];
    let r = unsafe { ioctl(f.as_raw_fd(), eviocg(0x18, KEY_BYTES as u64), st.as_mut_ptr()) };
    (r >= 0).then_some(st)
}

/// A keyboard has letter keys (power buttons, lids, mice do not).
fn is_keyboard(caps: &[u8; KEY_BYTES]) -> bool {
    bit(caps, KEY_A) && bit(caps, KEY_Z) && bit(caps, KEY_N)
}

fn held_keys(st: &[u8; KEY_BYTES], caps: &[u8; KEY_BYTES]) -> Vec<usize> {
    (1..=KEY_LAST_REAL).filter(|&k| bit(st, k) && bit(caps, k)).collect()
}

struct Keyboards {
    open: HashMap<String, Option<(File, [u8; KEY_BYTES])>>,
}

impl Keyboards {
    /// Open event devices that appeared since the last scan (USB keyboards
    /// show up a few hundred ms into boot).
    fn rescan(&mut self) {
        let Ok(rd) = fs::read_dir("/dev/input") else { return };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.starts_with("event") || self.open.contains_key(&name) {
                continue;
            }
            let dev = OpenOptions::new()
                .read(true)
                .custom_flags(O_NONBLOCK | O_CLOEXEC)
                .open(e.path())
                .ok()
                .and_then(|f| key_caps(&f).filter(is_keyboard).map(|c| (f, c)));
            self.open.insert(name, dev);
        }
    }

    fn held(&self) -> Vec<(String, Vec<usize>)> {
        let mut out = Vec::new();
        for (name, dev) in &self.open {
            if let Some((f, caps)) = dev {
                if let Some(st) = key_state(f) {
                    let h = held_keys(&st, caps);
                    if !h.is_empty() {
                        out.push((name.clone(), h));
                    }
                }
            }
        }
        out
    }
}

fn console(msg: &str) {
    if let Ok(mut c) = OpenOptions::new().write(true).custom_flags(O_NONBLOCK).open("/dev/console") {
        let _ = c.write_all(msg.as_bytes());
    }
}

fn main() {
    let mut window_ms: u64 = 1500;
    let mut action = String::from("systemctl --no-block start zyvon-recovery.service");
    let mut hint = true;
    let mut probe = false;
    let mut held_only = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--window" => window_ms = args.next().and_then(|v| v.parse().ok()).unwrap_or(window_ms),
            "--action" => action = args.next().unwrap_or(action),
            "--no-hint" => hint = false,
            "--probe" => probe = true,
            "--held" => held_only = true,
            "-V" | "--version" => {
                println!("zyvon-bootkey {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            _ => {
                eprintln!("usage: zyvon-bootkey [--window MS] [--action CMD] [--no-hint] [--probe] [--held]");
                exit(2);
            }
        }
    }

    let mut kb = Keyboards { open: HashMap::new() };
    if held_only {
        kb.rescan();
        exit(if kb.held().is_empty() { 1 } else { 0 });
    }
    if probe {
        kb.rescan();
        let n = kb.open.values().filter(|d| d.is_some()).count();
        println!("keyboards: {n}");
        for (name, keys) in kb.held() {
            println!("{name}: held {keys:?}");
        }
        return;
    }

    if hint {
        console("\r\x1b[2K  zyvon · hold any key for recovery");
    }
    let start = Instant::now();
    let window = Duration::from_millis(window_ms);
    loop {
        kb.rescan();
        let held = kb.held();
        if !held.is_empty() {
            if hint {
                console("\r\x1b[2K  zyvon · recovery menu on tty1\n");
            }
            let st = Command::new("/bin/sh").arg("-c").arg(&action).status();
            exit(if st.map(|s| s.success()).unwrap_or(false) { 0 } else { 1 });
        }
        if start.elapsed() >= window {
            break;
        }
        sleep(Duration::from_millis(25));
    }
    if hint {
        console("\r\x1b[2K");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ioctl_numbers_match_linux_headers() {
        // EVIOCGKEY(96) and EVIOCGBIT(EV_KEY, 96) from <linux/input.h>
        assert_eq!(eviocg(0x18, 96), 0x8060_4518);
        assert_eq!(eviocg(0x21, 96), 0x8060_4521);
    }

    #[test]
    fn keyboard_detection_and_held_keys() {
        let mut caps = [0u8; KEY_BYTES];
        for k in [KEY_A, KEY_Z, KEY_N, 116 /* KEY_POWER */, 272 /* BTN_LEFT */] {
            caps[k / 8] |= 1 << (k % 8);
        }
        assert!(is_keyboard(&caps));
        let mut st = [0u8; KEY_BYTES];
        st[KEY_N / 8] |= 1 << (KEY_N % 8);
        st[272 / 8] |= 1 << (272 % 8); // a mouse button never counts
        assert_eq!(held_keys(&st, &caps), vec![KEY_N]);
        let mut power_only = [0u8; KEY_BYTES];
        power_only[116 / 8] |= 1 << (116 % 8);
        assert!(!is_keyboard(&power_only));
    }
}
