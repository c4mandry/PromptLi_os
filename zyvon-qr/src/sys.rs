//! The small part of Linux this program needs: time, the kernel command
//! line, who we are, the text console, child processes.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

/// Seconds since the kernel started (the journal's monotonic clock).
pub fn uptime() -> f64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as f64 + ts.tv_nsec as f64 / 1e9
}

/// Unix time.
pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn sleep_ms(ms: u64) {
    std::thread::sleep(std::time::Duration::from_millis(ms));
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

fn local(t: u64) -> libc::tm {
    let tt = t as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&tt, &mut tm) };
    tm
}

/// "31 Dec 2026 15:04" in the PC's time zone.
pub fn date(t: u64) -> String {
    let tm = local(t);
    format!(
        "{} {} {} {:02}:{:02}",
        tm.tm_mday,
        MONTHS[(tm.tm_mon.clamp(0, 11)) as usize],
        tm.tm_year + 1900,
        tm.tm_hour,
        tm.tm_min
    )
}

/// "2026-12-31_15-04", for a directory name.
pub fn date_file(t: u64) -> String {
    let tm = local(t);
    format!("{:04}-{:02}-{:02}_{:02}-{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min)
}

/// This boot's ID the way the journal writes it: 32 hex digits.
pub fn boot_id() -> String {
    fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default().trim().replace('-', "")
}

pub fn cmdline() -> String {
    fs::read_to_string("/proc/cmdline").unwrap_or_default().trim().to_string()
}

/// GRUB took the initramfs from before the last update, because the new one
/// had not come up twice in a row (/etc/grub.d/11_zyvon_before).
pub fn start_files_before() -> bool {
    cmdline().split_whitespace().any(|w| w == "zyvon.before")
}

pub fn kernel() -> String {
    fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default().trim().to_string()
}

pub fn is_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

/// KEY=value from a shell-style file, without its quotes.
pub fn conf_value(text: &str, key: &str) -> Option<String> {
    text.lines()
        .rev()
        .filter_map(|l| l.trim().strip_prefix(key)?.strip_prefix('='))
        .map(|v| v.trim().trim_matches(|c| c == '"' || c == '\'').to_string())
        .next()
}

/// "1.46.0 Fun" from os-release.
pub fn os_version() -> String {
    let text = fs::read_to_string("/etc/os-release").unwrap_or_default();
    let v = conf_value(&text, "VERSION_ID").unwrap_or_default();
    let e = conf_value(&text, "VARIANT").unwrap_or_default();
    format!("{v} {e}").trim().to_string()
}

/// `KEY=0` (or no/off/false) in /etc/zyvon/boot.conf.
pub fn boot_conf_off(key: &str) -> bool {
    let text = fs::read_to_string("/etc/zyvon/boot.conf").unwrap_or_default();
    matches!(conf_value(&text, key).as_deref(), Some("0" | "no" | "off" | "false"))
}

// ── The text console ──────────────────────────────────────────────

/// Chooses the letters for the size of the screen.
pub const FONT: &str = "/usr/local/bin/zyvon-console-font";

const KDSETMODE: libc::c_ulong = 0x4B3A;
const KDGETMODE: libc::c_ulong = 0x4B3B;
const GIO_CMAP: libc::c_ulong = 0x4B70;
const PIO_CMAP: libc::c_ulong = 0x4B71;
const VT_GETSTATE: libc::c_ulong = 0x5603;
const VT_ACTIVATE: libc::c_ulong = 0x5606;
const VT_WAITACTIVE: libc::c_ulong = 0x5607;

pub fn open_tty(path: &str) -> std::io::Result<File> {
    OpenOptions::new().read(true).write(true).custom_flags(libc::O_NOCTTY | libc::O_CLOEXEC).open(path)
}

/// Is the console in graphics mode (nothing the kernel writes shows)?
pub fn is_graphics(tty: &File) -> bool {
    let mut mode: libc::c_int = 0;
    unsafe { libc::ioctl(tty.as_raw_fd(), KDGETMODE as _, &mut mode) == 0 && mode == 1 }
}

pub fn set_graphics(tty: &File, on: bool) -> bool {
    unsafe { libc::ioctl(tty.as_raw_fd(), KDSETMODE as _, on as libc::c_int) == 0 }
}

/// zyvon's red in place of magenta, as the colour every text console starts
/// with: also those that open later, and those whose colours a program (a
/// login screen, systemd) puts back to normal.
pub fn set_colours(tty: &File) {
    let mut map = [0u8; 16 * 3];
    unsafe {
        if libc::ioctl(tty.as_raw_fd(), GIO_CMAP as _, map.as_mut_ptr()) != 0 {
            return;
        }
        for magenta in [5, 13] {
            map[magenta * 3..][..3].copy_from_slice(&[0xd7, 0x0a, 0x53]);
        }
        libc::ioctl(tty.as_raw_fd(), PIO_CMAP as _, map.as_ptr());
    }
}

/// The number of the VT on the screen.
pub fn active_vt() -> Option<u16> {
    #[repr(C)]
    #[derive(Default)]
    struct VtStat {
        active: u16,
        signal: u16,
        state: u16,
    }
    let tty = open_tty("/dev/tty0").ok()?;
    let mut st = VtStat::default();
    (unsafe { libc::ioctl(tty.as_raw_fd(), VT_GETSTATE as _, &mut st) } == 0).then_some(st.active)
}

/// Bring VT `n` to the screen (used before the recovery screen).
pub fn show_vt(n: u16) {
    if active_vt() == Some(n) {
        return;
    }
    if let Ok(tty) = open_tty("/dev/tty0") {
        unsafe {
            libc::ioctl(tty.as_raw_fd(), VT_ACTIVATE as _, n as libc::c_int);
            libc::ioctl(tty.as_raw_fd(), VT_WAITACTIVE as _, n as libc::c_int);
        }
    }
}

/// Does a program run on text console `n`, as its own terminal? (A login of
/// any kind, or somebody's shell.)
pub fn on_console(n: u32) -> bool {
    let dev = |stat: &str| terminal_of(stat).is_some_and(|d| (libc::major(d), libc::minor(d)) == (4, n));
    fs::read_dir("/proc").is_ok_and(|d| {
        d.flatten()
            .filter(|e| e.file_name().as_encoded_bytes().iter().all(u8::is_ascii_digit))
            .any(|e| fs::read_to_string(e.path().join("stat")).is_ok_and(|s| dev(&s)))
    })
}

/// The terminal in /proc/PID/stat: "12 (a name) S ppid pgrp session tty …".
pub fn terminal_of(stat: &str) -> Option<libc::dev_t> {
    stat.rsplit_once(')')?.1.split_whitespace().nth(4)?.parse().ok()
}

/// The drivers that show the text consoles: "(M) frame buffer device",
/// "(S) VGA+", "(S) dummy device".
pub fn console_drivers() -> Vec<String> {
    let read = |p: std::path::PathBuf| fs::read_to_string(p).unwrap_or_default();
    fs::read_dir("/sys/class/vtconsole")
        .map(|d| d.flatten().map(|e| e.path()).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .filter(|p| read(p.join("bind")).trim() == "1")
        .map(|p| read(p.join("name")))
        .collect()
}

/// Is there a screen at all? A server may have only a serial line: then the
/// kernel's text consoles go nowhere ("dummy device").
pub fn has_screen() -> bool {
    console_drivers().iter().any(|n| !n.contains("dummy"))
}

/// An empty text screen with a cursor: what the login finds.
pub fn clear_text(mut tty: &File) {
    let _ = tty.write_all(b"\x1b[0m\x1b[H\x1b[2J\x1b[3J\x1b[?25h");
}

// ── Programs ──────────────────────────────────────────────────────

/// The daemon blocks some signals for its signalfd; the programs it starts
/// must not inherit that.
pub fn command(prog: &str) -> Command {
    let mut c = Command::new(prog);
    unsafe {
        c.pre_exec(|| {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigprocmask(libc::SIG_SETMASK, &set, std::ptr::null_mut());
            Ok(())
        });
    }
    c
}

/// Run a program without showing anything; its output when it succeeded.
pub fn output(prog: &str, args: &[&str]) -> Option<String> {
    let o = command(prog).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// The same, but the output counts whatever the exit code says (systemctl
/// answers "is it active" with one).
pub fn output_any(prog: &str, args: &[&str]) -> String {
    command(prog)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

pub fn run_quiet(prog: &str, args: &[&str]) -> bool {
    command(prog)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// systemd's own lines on the console ("[FAILED] ...", "A start job is
/// running ..."): off while somebody uses it, and back to what was set.
pub fn systemd_lines(on: bool) {
    if !std::path::Path::new("/run/systemd/system").exists() {
        return;
    }
    if on {
        let m = "org.freedesktop.systemd1";
        let path = "/org/freedesktop/systemd1";
        run_quiet("busctl", &["call", m, path, "org.freedesktop.systemd1.Manager", "SetShowStatus", "s", ""]);
    } else {
        unsafe { libc::kill(1, libc::SIGRTMIN() + 21) };
    }
}

/// Write a file so that a reader never sees half of it.
pub fn write_atomic(path: &std::path::Path, text: &str, mode: u32) -> std::io::Result<()> {
    let tmp = path.with_extension("new");
    let _ = fs::remove_file(&tmp);
    let write = || {
        let mut f = OpenOptions::new().write(true).create_new(true).mode(mode).open(&tmp)?;
        f.write_all(text.as_bytes())?;
        drop(f);
        fs::rename(&tmp, path)
    };
    // (a full disk takes the name, and then not the text)
    write().inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// What the file system of `path` still takes from programs that do not run
/// as root: MB, and new files.
pub fn free(path: &str) -> Option<(u64, u64)> {
    let c = std::ffi::CString::new(path).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return None;
    }
    // btrfs does not count files.
    let files = if s.f_files == 0 { u64::MAX } else { s.f_favail };
    Some((s.f_bavail.saturating_mul(s.f_frsize) >> 20, files))
}

/// The numeric ID of a group (static binary: no NSS, zyvon's groups are in
/// /etc/group).
pub fn group_id(name: &str) -> Option<u32> {
    fs::read_to_string("/etc/group").ok()?.lines().find_map(|l| {
        let mut f = l.split(':');
        (f.next()? == name).then(|| f.nth(1)?.parse().ok()).flatten()
    })
}

/// name, uid, gid, home of an account in /etc/passwd.
pub fn account(uid: u32) -> Option<(String, u32, String)> {
    fs::read_to_string("/etc/passwd").ok()?.lines().find_map(|l| {
        let f: Vec<&str> = l.split(':').collect();
        (f.len() >= 7 && f[2].parse() == Ok(uid)).then(|| (f[0].to_string(), f[3].parse().unwrap_or(0), f[5].to_string()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_from_shell_style_files() {
        let t = "# x\nA=1\nVERSION_ID=\"1.46.0\"\nA='2'\nAB=3\n";
        assert_eq!(conf_value(t, "VERSION_ID").as_deref(), Some("1.46.0"));
        assert_eq!(conf_value(t, "A").as_deref(), Some("2")); // the last one counts
        assert_eq!(conf_value(t, "B"), None);
    }

    #[test]
    fn the_terminal_of_a_program() {
        assert_eq!(terminal_of("812 (agetty) S 1 812 812 1025 812 4194560 1"), Some(libc::makedev(4, 1)));
        assert_eq!(terminal_of("9 (a) b) c) S 1 9 9 34816 9 0"), Some(libc::makedev(136, 0)));
        assert_eq!(terminal_of("1 (systemd) S 0 1 1 0 -1 4194560"), Some(0));
        assert_eq!(terminal_of(""), None);
        assert!(!on_console(63));
    }

    #[test]
    fn dates_are_plain() {
        // Whatever the time zone of the build machine: right shape.
        let d = date(1_767_000_000);
        assert!(d.contains("2025") && d.contains(':'), "{d}");
        assert_eq!(date_file(1_767_000_000).len(), 16);
    }

    #[test]
    fn boot_id_is_32_hex_digits() {
        let b = boot_id();
        assert_eq!(b.len(), 32);
        assert!(b.bytes().all(|c| c.is_ascii_hexdigit()));
    }
}
