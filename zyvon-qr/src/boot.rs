//! The boot screen: black, the zyvon Z, and under it, in the middle of the
//! screen, a QR code with the errors and warnings of this boot as text.
//!
//! `early` paints it from the initramfs, half a second after the kernel
//! starts. `run` is the service that keeps it up to date, writes the record
//! that `zyvon-qr` shows later, and ends a minute after the login is there.
//! Nothing waits for either of them: a boot is as fast with them as without.

use crate::fb::Fb;
use crate::log::{ERROR, Head, Log, WARNING};
use crate::picture::{BLACK, LOGO_UNITS, Picture};
use crate::qr::{self, Code};
use crate::record::{Record, State};
use crate::recovery::LAST_CHANCE;
use crate::source::{Export, FIELDS, Kmsg};
use crate::health::{self, Login};
use crate::vga::{self, TextMode};
use crate::{sys, term};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::path::Path;
use std::process::{Child, ChildStdout, Stdio};

const VT: u32 = 1;
const TTY: &str = "/dev/tty1";
pub const RUN: &str = "/run/zyvon";
const PID: &str = "/run/zyvon/bootscreen.pid";
const DONE: &str = "/run/zyvon/bootscreen.done";
/// The driver and size that the first console has its letters for.
const LETTERS: &str = "/run/zyvon/bootscreen.font";
/// In that file: services have failed, look which.
const ASK: &str = "failures\n";
/// Errors that come right after the login still belong to the boot.
const AFTER_LOGIN: f64 = 45.0;
/// A new message does not need a new picture at once: the processor has
/// better things to do during a boot.
const REPAINT: f64 = 0.4;

/// Is the boot screen wanted here? `quiet` on the kernel line means "no log
/// on the screen"; without it the log is what the user wants to see. The
/// same for every way of starting that ends in a text console.
pub fn wanted() -> bool {
    let line = sys::cmdline();
    let has = |w: &str| line.split_whitespace().any(|x| x == w);
    let starts = |w: &str| line.split_whitespace().any(|x| x.starts_with(w));
    has("quiet")
        && !["zyvon.screen=0", "single", "s", "S", "1", "rescue", "emergency", "-b", "recovery"].iter().any(|w| has(w))
        && !["init=", "systemd.unit=", "break", "debug", "systemd.show_status=1"].iter().any(|w| starts(w))
        && !sys::boot_conf_off("BOOT_SCREEN")
}

// ── What is on the screen ─────────────────────────────────────────

struct Layout {
    qr_side: i32,
    qr_x: i32,
    qr_y: i32,
    version: u8,
    unit: i32,
}

/// The code in the middle, a good half of the screen's height; the Z in the
/// free part above it.
fn layout(w: i32, h: i32) -> Layout {
    let side = (h * 58 / 100).min(w * 58 / 100);
    // 4 pixels per module read well from a full-size screen, 3 from a small one
    let version = qr::version_for(side, if h >= 1000 { 4 } else { 3 });
    let (qr_x, qr_y) = ((w - side) / 2, (h - side) / 2);
    Layout { qr_side: side, qr_x, qr_y, version, unit: (qr_y * 58 / 100 / LOGO_UNITS).max(1) }
}

struct Screen {
    tty: File,
    /// Graphics mode: ours. Text mode: somebody asks for a password.
    shown: bool,
    /// The driver and size it was painted for.
    painted: Option<(String, u32, u32)>,
    text: String,
    status: String,
    /// No framebuffer so far: the code is made of characters.
    cells: bool,
    /// When it was last painted.
    at: f64,
}

impl Screen {
    fn open() -> Option<Screen> {
        let tty = sys::open_tty(TTY).ok()?;
        let (text, status) = (String::new(), String::new());
        Some(Screen { tty, shown: false, painted: None, text, status, cells: false, at: 0.0 })
    }

    /// Paint what changed. `text` makes the content for a number of bytes.
    fn update(&mut self, text: &dyn Fn(usize) -> String, status: &str) {
        let Some(fb) = Fb::open(VT) else {
            if sys::is_graphics(&self.tty) {
                self.update_text_mode(text);
            } else {
                self.update_letters(text);
            }
            return;
        };
        let identity = fb.identity();
        let lay = layout(fb.w(), fb.h());
        let first = !self.shown;
        if first && !self.hide_console() {
            return;
        }
        let new_screen = first || self.painted.as_ref() != Some(&identity);
        let now = sys::uptime();
        if !new_screen && now - self.at < REPAINT {
            return;
        }
        let content = text(qr::capacity(lay.version));
        if !new_screen && content == self.text && status == self.status {
            return;
        }
        let mut ok = true;
        if new_screen {
            if self.painted.is_some() || self.cells {
                // The graphics driver has just taken over, and the screen is
                // black: the moment for the login's letters. (A console in
                // graphics mode takes none.)
                self.letters(&identity);
                fb.show();
            }
            let logo = Picture::logo(lay.unit);
            ok &= fb.clear().is_ok();
            ok &= fb.draw(&logo, (fb.w() - logo.w) / 2, (lay.qr_y - logo.h) / 2).is_ok();
        }
        if new_screen || content != self.text {
            let code = Picture::qr(&Code::new(&content, lay.version), lay.qr_side);
            ok &= fb.draw(&code, lay.qr_x, lay.qr_y).is_ok();
        }
        if new_screen || status != self.status {
            let scale = (fb.h() / 700).max(1);
            let bottom = fb.h() - (fb.h() - lay.qr_y - lay.qr_side) / 2;
            let line = Picture::text(status, scale, 0x8a8a8a);
            let band = Picture::new(fb.w(), line.h.max(16 * scale), BLACK);
            ok &= fb.draw(&band, 0, bottom).is_ok();
            ok &= fb.draw(&line, (fb.w() - line.w) / 2, bottom).is_ok();
        }
        self.at = now;
        if ok {
            self.painted = Some(identity);
            self.text = content;
            self.status = status.to_string();
            self.cells = false;
        } else {
            self.painted = None; // the driver changed under our hands: again
        }
    }

    /// The right letters for the login, now that the size of the screen is
    /// known: then nothing has to wait for them later.
    fn letters(&mut self, identity: &(String, u32, u32)) {
        sys::clear_text(&self.tty);
        let _ = (&self.tty).write_all(b"\x1b[?25l");
        sys::set_graphics(&self.tty, false);
        if sys::run_quiet(sys::FONT, &["tty1"]) {
            let _ = sys::write_atomic(Path::new(LETTERS), &letters_for(identity), 0o644);
        }
        sys::set_graphics(&self.tty, true);
    }

    /// Nothing that is written to the console shows any more. The cursor
    /// goes too; the login gets it back.
    fn hide_console(&mut self) -> bool {
        let _ = (&self.tty).write_all(b"\x1b[?25l");
        self.shown = sys::set_graphics(&self.tty, true);
        self.shown
    }

    /// No framebuffer yet, the console hidden by `early`: the code as large
    /// as the 80 by 25 cells of the PC's text mode allow. (For a moment, when
    /// one graphics driver follows another, there is nothing to write to.)
    fn update_text_mode(&mut self, text: &dyn Fn(usize) -> String) {
        self.shown = true;
        let (Some(mode), Some((cols, rows))) = (TextMode::open(), term::size(&self.tty)) else { return };
        let version = qr::version_for((rows * 2).min(cols), 1);
        let content = text(qr::capacity(version));
        let now = sys::uptime();
        if self.cells && (content == self.text || now - self.at < REPAINT) {
            return;
        }
        self.at = now;
        if mode.draw(&vga::cells(&Code::new(&content, version), cols, rows)).is_ok() {
            self.cells = true;
            self.text = content;
        }
    }

    /// The same with the console's own letters, where it was not hidden from
    /// the start (an encrypted system asks for its password in text).
    fn update_letters(&mut self, text: &dyn Fn(usize) -> String) {
        let Some((cols, rows)) = term::size(&self.tty) else { return };
        let version = qr::version_for((rows * 2).min(cols), 1);
        let content = text(qr::capacity(version));
        // Again every second: something may have written over it.
        let now = sys::uptime();
        if self.cells && content == self.text && now - self.at < 1.0 {
            return;
        }
        if !self.cells {
            // The login's letters now. When a console gets others later,
            // what is on the screen turns into other characters.
            sys::run_quiet(sys::FONT, &["tty1"]);
        }
        self.at = now;
        let lines = term::half_blocks(&Code::new(&content, version));
        let width = qr::modules(version);
        let mut out = String::from("\x1b[?25l\x1b[0m\x1b[H\x1b[2J");
        let top = (rows - lines.len() as i32).max(0) / 2;
        for (i, l) in lines.iter().enumerate() {
            out += &format!("\x1b[{};{}H{l}", top + i as i32 + 1, (cols - width).max(0) / 2 + 1);
        }
        let _ = (&self.tty).write_all(out.as_bytes());
        self.cells = true;
        self.shown = true;
        self.text = content;
    }

    /// Back to text with everything on it, for a password question.
    fn pause(&mut self) {
        if self.shown {
            let _ = (&self.tty).write_all(b"\x1b[?25h");
            sys::set_graphics(&self.tty, false);
            self.shown = false;
            self.painted = None;
        }
    }

    /// The end: an empty black text console for the login.
    fn release(&mut self) {
        if self.shown {
            release_tty(&self.tty, false);
            self.shown = false;
        }
    }
}

fn letters_for(identity: &(String, u32, u32)) -> String {
    format!("{} {}x{}\n", identity.0, identity.1, identity.2)
}

/// The first console with letters of the right size, unless it has them.
pub fn letters() {
    let now = Fb::open(VT).map(|f| letters_for(&f.identity()));
    if now.is_none() || fs::read_to_string(LETTERS).ok() != now {
        sys::run_quiet(sys::FONT, &["tty1"]);
    }
}

/// Leave the screen black and in text mode, or with `keep` with everything
/// on it that was written while it did not show.
fn release_tty(tty: &File, keep: bool) {
    if keep {
        let _ = (&*tty).write_all(b"\x1b[0m\x1b[?25h");
    } else {
        if sys::is_graphics(tty)
            && let Some(fb) = Fb::open(VT)
        {
            let _ = fb.clear();
        }
        sys::clear_text(tty);
    }
    sys::set_graphics(tty, false);
}

// ── In the initramfs ──────────────────────────────────────────────

/// Paint once and go. The console stays in graphics mode, so nothing the
/// kernel or the initramfs prints can be seen until the service takes over.
pub fn early() -> i32 {
    if !wanted() {
        return 1;
    }
    let Some(mut screen) = Screen::open() else { return 1 };
    if Fb::open(VT).is_none() && (TextMode::open().is_none() || !screen.hide_console()) {
        return 1;
    }
    let mut log = Log::default();
    if let Some(mut k) = Kmsg::open() {
        for m in k.read_new() {
            log.add(m.at_us, m.prio, &m.source, &m.text);
        }
    }
    let head = Head { id: sys::boot_id(), kernel: sys::kernel(), open: true, ..Head::default() };
    screen.update(&|max| log.qr_text(&head, max), "");
    0
}

/// Back to text: the initramfs calls this when the system it found has no
/// boot screen, and before it asks for anything.
pub fn text(keep: bool) -> i32 {
    if Path::new("/scripts/init-top").exists() {
        // `early` runs next to the initramfs; it may still be painting.
        for _ in 0..200 {
            if !another_of_us() {
                break;
            }
            sys::sleep_ms(5);
        }
    }
    if let Ok(tty) = sys::open_tty(TTY)
        && sys::is_graphics(&tty)
    {
        release_tty(&tty, keep);
    }
    0
}

/// The service has ended (ExecStopPost). Only if it never handed the console
/// over: later a desktop may run there, in graphics mode as well.
pub fn stopped() -> i32 {
    if Path::new(DONE).exists() {
        // The PC is being turned off in good order: it came up.
        health::started();
        return 0;
    }
    text(false)
}

// ── The journal as it grows ───────────────────────────────────────

#[derive(Default)]
struct Journal {
    child: Option<Child>,
    out: Option<ChildStdout>,
    parser: Export,
    /// 1 in memory, 2 on the disk.
    phase: u8,
    started: f64,
}

impl Journal {
    /// Early in the boot the journal is in memory (/run); once /var is there
    /// it moves to the disk. Only those two files are opened, never the
    /// archive of older boots: that would cost a hard disk seconds.
    fn follow(&mut self) {
        let id = fs::read_to_string("/etc/machine-id").unwrap_or_default();
        let file = |dir: &str| format!("{dir}/log/journal/{}/system.journal", id.trim());
        let (memory, disk) = (file("/run"), file("/var"));
        let want = if Path::new("/run/systemd/journal/flushed").exists() && Path::new(&disk).exists() {
            2
        } else if Path::new(&memory).exists() {
            1
        } else {
            0
        };
        let dead = self.child.as_mut().is_some_and(|c| c.try_wait().ok().flatten().is_some());
        if want == 0 || (want <= self.phase && !(dead && sys::uptime() - self.started > 5.0)) {
            return;
        }
        self.stop();
        let child = sys::command("journalctl")
            .args(["--follow", "--no-tail", "--no-pager", "--quiet", "-p", "warning", "-o", "export", FIELDS])
            .arg(format!("--file={}", if want == 2 { &disk } else { &memory }))
            .arg(format!("_BOOT_ID={}", sys::boot_id()))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        self.started = sys::uptime();
        self.phase = want;
        self.parser = Export::default();
        if let Ok(mut c) = child {
            self.out = c.stdout.take();
            if let Some(o) = &self.out {
                nonblocking(o.as_raw_fd());
            }
            self.child = Some(c);
        }
    }

    fn read_new(&mut self) -> Vec<crate::source::Message> {
        let mut got = Vec::new();
        let Some(out) = &mut self.out else { return got };
        let mut buf = [0u8; 16384];
        loop {
            match out.read(&mut buf) {
                Ok(0) => {
                    self.out = None;
                    break;
                }
                Ok(n) => got.extend(self.parser.feed(&buf[..n])),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        got
    }

    fn stop(&mut self) {
        self.out = None;
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn nonblocking(fd: RawFd) {
    unsafe {
        let f = libc::fcntl(fd, libc::F_GETFL);
        libc::fcntl(fd, libc::F_SETFL, f | libc::O_NONBLOCK);
    }
}

// ── Is something holding the boot up? ─────────────────────────────

/// Jobs that take as long as they take: a disk check, a driver being built.
const PATIENT: [&str; 8] =
    ["systemd-fsck", "zyvon-driver", "zyvon-migrate", "zyvon-boot", "dkms", "apt", "systemd-growfs", "systemd-pcr"];

#[derive(Default)]
struct Waiting {
    /// Unit → when it was first seen running.
    since: HashMap<String, f64>,
    asked: f64,
    /// Nothing was running any more at …
    idle: Option<f64>,
}

impl Waiting {
    /// Look at what systemd is doing; every 3 s is often enough.
    fn look(&mut self, now: f64) {
        if now - self.asked < 3.0 {
            return;
        }
        self.asked = now;
        let text = sys::output_any("systemctl", &["list-jobs", "--no-legend", "--plain", "--no-pager"]);
        let running = running_jobs(&text);
        self.since.retain(|u, _| running.contains(u));
        for u in running {
            self.since.entry(u).or_insert(now);
        }
        let any = text.lines().any(|l| l.split_whitespace().count() >= 4);
        self.idle = if any { None } else { self.idle.or(Some(now)) };
    }

    /// The job that runs longest: (unit, seconds).
    fn longest(&self, now: f64) -> Option<(&str, f64)> {
        self.since.iter().map(|(u, t)| (u.as_str(), now - t)).max_by(|a, b| a.1.total_cmp(&b.1))
    }

    /// The line at the bottom when one thing takes long.
    fn status(&self, now: f64) -> String {
        match self.longest(now) {
            Some((u, s)) if s >= 12.0 => {
                // Whole tens of seconds: the line moves, but calmly.
                format!("still starting: {} ({} s)", describe(u), (s / 5.0) as u64 * 5)
            }
            _ => String::new(),
        }
    }

    /// Nothing has moved for minutes, and it is nothing that needs its time.
    fn stuck(&self, now: f64) -> Option<String> {
        if self.since.is_empty() || self.since.keys().any(|u| PATIENT.iter().any(|p| u.starts_with(p))) {
            return None;
        }
        let (unit, _) = self.longest(now)?;
        self.since.values().all(|t| now - t > 180.0).then(|| format!("The start hangs: {}", describe(unit)))
    }
}

/// The units of `systemctl list-jobs` whose job is running, without the
/// ones of the boot screen itself.
fn running_jobs(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            (f.len() >= 4 && f[3] == "running" && !f[1].starts_with("zyvon-bootscreen")).then(|| f[1].to_string())
        })
        .collect()
}

/// "dev-disk-by…device" as systemd describes it.
fn describe(unit: &str) -> String {
    let d = sys::output_any("systemctl", &["show", "-p", "Description", "--value", unit]);
    let d = d.trim();
    if d.is_empty() { unit.to_string() } else { d.chars().take(80).collect() }
}

/// Does something ask for a password on the console (an encrypted disk)?
fn password_asked() -> bool {
    fs::read_dir("/run/systemd/ask-password")
        .map(|d| d.flatten().any(|e| e.file_name().to_string_lossy().starts_with("ask.")))
        .unwrap_or(false)
}

// ── The service ───────────────────────────────────────────────────

fn signals() -> Option<File> {
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for s in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP, libc::SIGUSR1] {
            libc::sigaddset(&mut set, s);
        }
        libc::sigprocmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        let fd = libc::signalfd(-1, &set, libc::SFD_NONBLOCK | libc::SFD_CLOEXEC);
        (fd >= 0).then(|| File::from_raw_fd(fd))
    }
}

fn read_signals(f: &mut File) -> Vec<i32> {
    let mut out = Vec::new();
    let mut buf = [0u8; std::mem::size_of::<libc::signalfd_siginfo>()];
    while f.read(&mut buf).is_ok_and(|n| n == buf.len()) {
        out.push(i32::from_ne_bytes(buf[..4].try_into().unwrap()));
    }
    out
}

struct Boot {
    log: Log,
    record: Record,
    saved: String,
}

impl Boot {
    fn save(&mut self) {
        self.record.log = self.log.clone();
        // The clock can be set right during the boot (network time).
        self.record.started = sys::now().saturating_sub(sys::uptime() as u64);
        let text = self.record.to_text();
        if text != self.saved && self.record.save().is_ok() {
            self.saved = text;
        }
    }
}

pub fn run() -> i32 {
    let Some(mut sig) = signals() else { return 1 };
    let _ = fs::create_dir_all(RUN);
    let _ = fs::remove_file(DONE);
    let _ = fs::remove_file(LETTERS);
    let _ = sys::write_atomic(Path::new(PID), &std::process::id().to_string(), 0o644);

    let mut kmsg = Kmsg::open();
    let mut journal = Journal::default();
    let mut waiting = Waiting::default();
    let mut screen = if wanted() { Screen::open() } else { None };
    let mut boot = Boot {
        log: Log::default(),
        record: Record {
            id: sys::boot_id(),
            version: sys::os_version(),
            kernel: sys::kernel(),
            ..Record::default()
        },
        saved: String::new(),
    };
    let start = sys::uptime();
    // A full disk is the cause of whatever else goes wrong: first of all.
    if let Some(why) = health::full("/") {
        boot.log.add((start * 1e6) as u64, ERROR, "disk", &why);
    }
    if sys::start_files_before() {
        let (prio, why) = if health::unfinished_starts() >= LAST_CHANCE {
            (ERROR, "Linux did not come up twice with its new start files (initramfs): the ones from before the last update are back")
        } else {
            (WARNING, "The start files (initramfs) from before the last update are back")
        };
        boot.log.add((start * 1e6) as u64, prio, "zyvon", why);
    }
    let mut login: Option<f64> = None;
    let mut next_save = start + 2.0;
    let mut checked = false;
    // The login: when we last asked for it, is it there?
    let (mut asked, mut works, mut counted) = (0.0, false, false);
    let mut shown_by = None;

    loop {
        let now = sys::uptime();
        for s in read_signals(&mut sig) {
            if s == libc::SIGUSR1 && login.is_none() {
                // The login comes now (or the recovery screen).
                login = Some(now);
                boot.record.login = Some(now);
                boot.record.state = State::Ok;
                if let Some(why) = health::full("/home") {
                    boot.log.add((now * 1e6) as u64, ERROR, "disk", &why);
                }
                if let Some(why) = health::crash() {
                    boot.log.add((now * 1e6) as u64, ERROR, "zyvon", &why);
                }
                if let Some(mut s) = screen.take() {
                    s.release();
                }
                let _ = sys::write_atomic(Path::new(DONE), if health::suspicious(&boot.log) { ASK } else { "" }, 0o644);
                boot.save();
            } else if s != libc::SIGUSR1 {
                if let Some(mut s) = screen.take() {
                    s.release();
                }
                boot.save();
                journal.stop();
                sys::systemd_lines(true);
                return 0;
            }
        }

        if let Some(k) = &mut kmsg {
            for m in k.read_new() {
                boot.log.add(m.at_us, m.prio, &m.source, &m.text);
            }
        }
        journal.follow();
        for m in journal.read_new() {
            if !m.kernel && m.prio <= WARNING {
                boot.log.add(m.at_us, m.prio, &m.source, &m.text);
            }
        }

        if let Some(s) = &mut screen {
            if password_asked() {
                s.pause();
            } else {
                let head = Head { open: true, started: clock(), ..boot.record.head() };
                let status = waiting.status(now);
                s.update(&|max| boot.log.qr_text(&head, max), &status);
            }
        }

        if now >= next_save {
            // The recovery screen may have noted why it opened.
            health::noted(&mut boot.record);
            boot.save();
            next_save = now + 5.0;
        }

        match login {
            None => {
                if now - start > 10.0 {
                    waiting.look(now);
                }
                // Everything has started, but nobody ended the screen (the
                // unit that does is missing or broken): do it here.
                if waiting.idle.is_some_and(|t| now - t > 6.0) {
                    unsafe { libc::raise(libc::SIGUSR1) };
                    waiting.idle = None;
                }
                if now - start > 300.0
                    && !checked
                    && let Some(what) = waiting.stuck(now)
                {
                    checked = true;
                    health::open_recovery(&[what]);
                }
            }
            Some(t) => {
                // The graphics driver came after the login: letters of the
                // right size again.
                let now_by = Fb::open(VT).map(|f| f.identity());
                if shown_by.as_ref().is_some_and(|s| now_by.as_ref().is_some_and(|n| n != s)) {
                    sys::run_quiet(sys::FONT, &[]);
                }
                shown_by = now_by.or(shown_by);
                health::noted(&mut boot.record);
                if now - t > 3.0 && now - asked > 3.0 && !works {
                    asked = now;
                    works = watch_login(&boot, &mut waiting, now);
                }
                if works && !counted && now - t > 20.0 {
                    counted = true;
                    health::started();
                }
                if works && now - t > AFTER_LOGIN {
                    boot.save();
                    crate::record::prune();
                    journal.stop();
                    sys::systemd_lines(true);
                    let _ = fs::remove_file(PID);
                    return 0;
                }
            }
        }

        let mut fds = vec![libc::pollfd { fd: sig.as_raw_fd(), events: libc::POLLIN, revents: 0 }];
        for fd in [kmsg.as_ref().map(|k| k.file().as_raw_fd()), journal.out.as_ref().map(|o| o.as_raw_fd())] {
            fds.extend(fd.map(|fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 }));
        }
        // With the screen on, look ten times a second whether the graphics
        // driver has replaced the framebuffer.
        let wait = if screen.is_some() { 100 } else { 1000 };
        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, wait) };
        if screen.is_some() {
            // A burst of messages is one new picture, not a hundred.
            sys::sleep_ms(30);
        }
    }
}

/// After the login should have come: is it there and can it work? If not,
/// the recovery screen comes in its place. True when all is well.
fn watch_login(boot: &Boot, waiting: &mut Waiting, now: f64) -> bool {
    if health::live() {
        return true;
    }
    let login = health::login();
    if login == Login::Recovery {
        *waiting = Waiting::default();
        return false;
    }
    let mut bad = Vec::new();
    // What failed while the login was already coming. Only once: the user
    // can choose to go on all the same.
    if boot.record.problems.is_empty() {
        bad = health::before_login(health::suspicious(&boot.log));
    }
    if bad.is_empty() {
        match login {
            Login::Works => return true,
            Login::Broken(why) => bad.push(why),
            _ => {
                waiting.look(now);
                if waiting.idle.is_some_and(|t| now - t > 6.0) {
                    bad.push("There is no login on this screen".to_string());
                } else {
                    bad.extend(waiting.stuck(now));
                }
            }
        }
    }
    if !bad.is_empty() {
        *waiting = Waiting::default();
        health::open_recovery(&bad);
    }
    false
}

/// When this boot began, once the clock looks right (0 before).
fn clock() -> u64 {
    let now = sys::now();
    let sane = now > 1_750_000_000 && Path::new("/etc/localtime").exists();
    if sane { now - sys::uptime() as u64 } else { 0 }
}

/// Tell the service that the login (or the recovery screen) takes the
/// console, and wait until it has let go. It answers within a few
/// milliseconds; if it does not, it is stopped and the console is put right
/// from here: the login must never end up behind the boot screen.
/// True: its messages say that something important may have failed.
pub fn hand_over() -> bool {
    let pid = fs::read_to_string(PID).ok().and_then(|p| p.trim().parse::<i32>().ok()).filter(|&p| is_us(p));
    if let Some(pid) = pid
        && !Path::new(DONE).exists()
    {
        unsafe { libc::kill(pid, libc::SIGUSR1) };
        for _ in 0..2500 {
            if Path::new(DONE).exists() || !is_us(pid) {
                break;
            }
            sys::sleep_ms(2);
        }
        if !Path::new(DONE).exists() && is_us(pid) {
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    }
    if let Ok(tty) = sys::open_tty(TTY) {
        sys::set_colours(&tty);
    }
    text(false);
    // Without an answer: look closely.
    fs::read_to_string(DONE).map_or(true, |t| t == ASK)
}

/// Is the login (or the recovery screen) there?
pub fn handed_over() -> bool {
    Path::new(DONE).exists()
}

fn another_of_us() -> bool {
    let me = std::process::id().to_string();
    fs::read_dir("/proc").is_ok_and(|d| {
        d.flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .any(|n| n != me && n.parse().is_ok_and(is_us))
    })
}

/// The screen a desktop starts on comes from the graphics driver, and a boot
/// can be faster than that: wait for it, but no longer than udev needs to
/// find every device.
pub fn wait_for_graphics() {
    let start = sys::uptime();
    while sys::uptime() - start < 10.0 && Path::new("/run/udev/queue").exists() && !graphics_ready() {
        sys::sleep_ms(20);
    }
}

/// Has every graphics card its driver?
fn graphics_ready() -> bool {
    let cards: Vec<_> = fs::read_dir("/sys/bus/pci/devices")
        .map(|d| d.flatten().map(|e| e.path()).collect())
        .unwrap_or_else(|_| Vec::new())
        .into_iter()
        .filter(|p: &std::path::PathBuf| fs::read_to_string(p.join("class")).is_ok_and(|c| c.starts_with("0x03")))
        .collect();
    !cards.is_empty() && cards.iter().all(|p| p.join("drm").exists())
}

/// Is process `pid` this program (and not a later one with its number)?
pub fn is_us(pid: i32) -> bool {
    pid > 1 && fs::read_to_string(format!("/proc/{pid}/comm")).is_ok_and(|c| c.trim() == "zyvon-qr")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_code_is_in_the_middle_and_the_logo_above_it() {
        for (w, h) in [(640, 480), (1024, 768), (1366, 768), (1920, 1080), (2560, 1440), (3840, 2160), (1080, 1920)] {
            let l = layout(w, h);
            assert!((w - l.qr_side) / 2 == l.qr_x && (h - l.qr_side) / 2 == l.qr_y);
            let logo = l.unit * LOGO_UNITS;
            let top = (l.qr_y - logo) / 2;
            assert!(top > 0 && top + logo < l.qr_y, "{w}x{h}: {top} {logo} {}", l.qr_y);
            assert!(qr::modules(l.version) * 3 <= l.qr_side, "{w}x{h}");
        }
        assert_eq!(layout(1920, 1080).version, qr::MAX_VERSION);
        assert_eq!(layout(3840, 2160).version, qr::MAX_VERSION);
    }

    #[test]
    fn running_jobs_only() {
        let t = "  1 multi-user.target       start waiting\n 45 cups.service start running\n\
                 46 zyvon-bootscreen-end.service start running\nNo jobs running.\n";
        assert_eq!(running_jobs(t), ["cups.service"]);
    }
}
