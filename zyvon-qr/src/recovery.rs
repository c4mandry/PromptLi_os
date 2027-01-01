//! The recovery screen: how to go on when a boot went wrong, or when the
//! user asked for it (`zyvon-recovery`, which wants the account's password).
//! It is the only place left to choose how the PC starts.

use crate::log::Log;
use crate::record::{self, Record, State};
use crate::source::Kmsg;
use crate::ui::{List, Ui};
use crate::{boot, health, sys};
use std::fs;
use std::io::Write;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Stdio;

/// GRUB's count of starts that never worked, when it takes the older kernel.
pub const LAST_CHANCE: u32 = 3;
/// `zyvon-recovery` leaves this for the next boot.
const FLAG: &str = "/var/lib/zyvon/recovery-next";
const REPAIR: &str = "/usr/local/lib/zyvon/repair";
const TITLE: &str = "zyvon recovery";

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    /// The user asked for it; the login waits behind it.
    Asked,
    /// Before the login: something it needs is broken.
    Bad,
    /// Later, on tty1: there is no login, or the start hangs.
    Later,
    /// systemd's emergency and rescue modes.
    Emergency,
    /// The disk with the system was not found.
    Initramfs,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Action {
    GoOn,
    Restart,
    TextLogin,
    KeepKernel,
    Kernels,
    Systems,
    Errors,
    Repair,
    Shell,
    Firmware,
    PowerOff,
}

/// What `run` ends with, for the initramfs script.
pub const EXIT_SHELL: i32 = 3;

/// Before the login appears: is there a reason to show the recovery screen?
/// Then the console goes to the login.
pub fn gate() -> i32 {
    let asked = Path::new(FLAG).exists();
    if asked {
        let _ = fs::remove_file(FLAG);
    }
    if !asked && display_manager().is_some() {
        boot::wait_for_graphics();
    }
    let ask = boot::hand_over();
    let bad = if asked { Vec::new() } else { health::before_login(ask) };
    if !bad.is_empty() {
        health::note(&bad);
    }
    // From here on the console is the login's.
    sys::systemd_lines(false);
    boot::letters();
    if asked {
        return run(Mode::Asked, &[]);
    }
    if !bad.is_empty() || health::unfinished_starts() >= LAST_CHANCE {
        return run(Mode::Bad, &bad);
    }
    0
}

pub fn run(mode: Mode, reasons: &[String]) -> i32 {
    if mode == Mode::Initramfs {
        boot::text(false);
    } else {
        boot::hand_over();
        boot::letters();
    }
    let mut why = if reasons.is_empty() { health::reasons() } else { reasons.to_vec() };
    let mut record = this_boot(&why, mode);
    if mode == Mode::Emergency {
        // What systemd says about it is better than "a disk or a service".
        let exact = blockers(&record.log);
        if !exact.is_empty() && !why.is_empty() {
            why = exact;
            record.problems = why.clone();
        }
        let _ = record.save();
    }
    let twice = mode == Mode::Bad && health::unfinished_starts() >= LAST_CHANCE;
    if mode != Mode::Initramfs {
        // Linux came up far enough to show this: GRUB need not help.
        health::started();
        health::opened(&why);
    }
    let shown = record.clone();
    let text = Box::new(move |max| shown.log.qr_text(&shown.head(), max));
    sys::show_vt(1);
    let Some(mut ui) = Ui::open(text) else { return 1 };
    let quiet = Quiet::new(mode);
    let newest = if twice { newer_kernel() } else { None };
    let code = Screen { ui: &mut ui, mode, why, record, twice, newest }.go();
    drop(quiet);
    ui.leave();
    code
}

/// This boot's messages: what the boot screen's service has written so far,
/// or the kernel's buffer where there is no such file.
fn this_boot(why: &[String], mode: Mode) -> Record {
    let id = sys::boot_id();
    let mut r = record::of(&id).unwrap_or_else(|| {
        let mut log = Log::default();
        if mode != Mode::Initramfs {
            crate::list::read_journal(&id, f64::MAX, &mut log);
        }
        if let Some(mut k) = Kmsg::open() {
            for m in k.read_new() {
                log.add(m.at_us, m.prio, &m.source, &m.text);
            }
        }
        let started = sys::now().saturating_sub(sys::uptime() as u64);
        Record { id, kernel: sys::kernel(), version: sys::os_version(), started, log, ..Record::default() }
    });
    r.problems = why.to_vec();
    if !why.is_empty() {
        r.state = State::Bad;
    }
    r
}

/// What kept the start from going on, from systemd's messages: it writes
/// "Failed to mount data.mount - /data." and the like.
fn blockers(log: &Log) -> Vec<String> {
    type Say = fn(&str) -> String;
    let says: [(&str, Say); 4] = [
        ("Timed out waiting for device ", |d| format!("{d} was not found (it is in /etc/fstab)")),
        ("Failed to mount ", |d| format!("{d} could not be mounted (it is in /etc/fstab)")),
        ("Failed to start systemd-fsck", |d| format!("{d}: it found errors that it does not repair by itself")),
        // Only when nothing says why
        ("Dependency failed for ", |d| format!("{d}: something that it needs did not work")),
    ];
    let mut v: Vec<String> = Vec::new();
    for (i, (start, say)) in says.iter().enumerate() {
        for l in log.lines.iter().filter(|l| l.source == "systemd" && l.text.starts_with(start)) {
            let what = l.text.split_once(" - ").map_or(&l.text[start.len()..], |x| x.1).trim_end_matches('.');
            if v.len() < 3 && (i < 3 || v.is_empty()) {
                v.push(say(what));
            }
        }
    }
    v
}

/// While the screen is open nothing else writes on it: no status lines from
/// systemd, no kernel messages.
struct Quiet {
    printk: String,
    systemd: bool,
}

impl Quiet {
    fn new(mode: Mode) -> Quiet {
        let printk = fs::read_to_string("/proc/sys/kernel/printk").unwrap_or_default();
        let _ = fs::write("/proc/sys/kernel/printk", "1");
        let systemd = mode != Mode::Initramfs;
        if systemd {
            sys::systemd_lines(false);
        }
        Quiet { printk, systemd }
    }
}

impl Drop for Quiet {
    fn drop(&mut self) {
        let _ = fs::write("/proc/sys/kernel/printk", self.printk.trim());
        if self.systemd {
            sys::systemd_lines(true);
        }
    }
}

struct Screen<'a> {
    ui: &'a mut Ui,
    mode: Mode,
    why: Vec<String>,
    record: Record,
    /// The two starts before this one never got to a login …
    twice: bool,
    /// … and they were with this newer kernel.
    newest: Option<String>,
}

impl Screen<'_> {
    fn intro(&self) -> Vec<String> {
        let mut t = Vec::new();
        if self.twice {
            t.push("The last two starts did not get as far as the login.".to_string());
            if let Some(n) = &self.newest {
                t.push(format!("They were with Linux {n}. This is Linux {}, the one before it.", sys::kernel()));
            } else if sys::start_files_before() {
                t.push("This one uses the start files (initramfs) from before the last update, and from now on they stay.".into());
            }
            if self.why.is_empty() {
                return t;
            }
            t.push(String::new());
        }
        match self.mode {
            Mode::Asked => t.push("How should this PC start?".to_string()),
            Mode::Later if self.record.login.is_none() => t.push("zyvon has not finished starting:".into()),
            Mode::Emergency if self.why.is_empty() => {
                return vec!["Only the basics of zyvon are running now (rescue mode).".into()];
            }
            _ => t.push("This start did not work:".into()),
        }
        t.extend(self.why.iter().map(|w| format!("- {w}")));
        if self.mode == Mode::Initramfs {
            t.push(String::new());
            t.push("Was there an update just before? Then restart the PC until it works: the third start in a row takes the files from before it.".into());
        }
        if self.mode != Mode::Asked && self.why.is_empty() {
            t.push(self.record.log.counts(false));
        }
        t
    }

    fn actions(&self) -> Vec<(Action, String)> {
        use Action::*;
        let mut v: Vec<(Action, String)> = Vec::new();
        let mut add = |a, s: &str| v.push((a, s.to_string()));
        match self.mode {
            Mode::Asked => add(GoOn, "Start zyvon"),
            Mode::Bad if self.why.is_empty() => add(GoOn, "Go on to the login"),
            Mode::Bad => add(GoOn, "Go on to the login all the same"),
            Mode::Later => add(GoOn, "Try to show the login"),
            Mode::Emergency => add(GoOn, "Try to go on starting"),
            Mode::Initramfs if system_disk().is_some() && !self.why.iter().any(|w| w.contains("(initramfs)")) => {
                add(Repair, "Check and repair the system disk");
            }
            Mode::Initramfs => {}
        }
        if self.newest.is_some() {
            add(KeepKernel, &format!("Stay with this Linux kernel ({})", sys::kernel()));
        }
        add(Restart, "Restart the PC");
        if self.mode == Mode::Initramfs {
            add(Errors, "Errors and warnings of this start");
            add(Shell, "Command line");
            add(PowerOff, "Turn the PC off");
            return v;
        }
        add(Repair, "Check and repair");
        add(Errors, "Errors and warnings of this start");
        if matches!(self.mode, Mode::Asked | Mode::Bad) && display_manager().is_some() {
            add(TextLogin, "Start with a plain text login, without a desktop");
        }
        if grub_can_choose() && kernels().len() > 1 {
            add(Kernels, "Start with another Linux kernel");
        }
        if !systems().is_empty() || worth_a_search() {
            add(Systems, "Start another system");
        }
        add(Shell, "Command line (asks for a password)");
        if firmware_setup() {
            add(Firmware, "Firmware settings (BIOS/UEFI)");
        }
        add(PowerOff, "Turn the PC off");
        v
    }

    fn go(&mut self) -> i32 {
        let intro = self.intro();
        let mut start = 0;
        // Nobody at the keyboard: start zyvon, or start the PC once more (the
        // third start in a row takes older start files or an older kernel).
        // A repair never starts by itself.
        let again = self.mode == Mode::Initramfs && self.actions()[0].0 == Action::Restart;
        let mut countdown = (self.mode == Mode::Asked || again).then_some(60);
        self.ui.enter();
        loop {
            let actions = self.actions();
            let items: Vec<String> = actions.iter().map(|a| a.1.clone()).collect();
            let list = List { title: TITLE, intro: &intro, items: &items, start, countdown: countdown.take(), back: false };
            let Some(n) = self.ui.select(&list) else { continue };
            start = n;
            match actions[n].0 {
                Action::GoOn => return self.go_on(),
                Action::Restart => return self.power("reboot"),
                Action::PowerOff => return self.power("poweroff"),
                Action::Firmware => {
                    sys::run_quiet("systemctl", &["reboot", "--firmware-setup"]);
                    return self.wait_for_the_end();
                }
                Action::TextLogin => {
                    for u in ["display-manager.service", "duxdm.service"] {
                        sys::run_quiet("systemctl", &["mask", "--runtime", "--now", u]);
                    }
                    sys::run_quiet("systemctl", &["start", "--no-block", "getty@tty1.service"]);
                    return 0;
                }
                Action::Errors => {
                    let title = format!("Errors and warnings of this start ({})", self.record.log.counts(false));
                    self.ui.pager(&title, &self.record.log.full_text());
                }
                Action::Repair => {
                    match system_disk().filter(|_| self.mode == Mode::Initramfs) {
                        // -y: yes to every repair it proposes. Without it the
                        // system does not start at all.
                        Some(disk) => self.child("/usr/sbin/fsck", &["-fy", &disk]),
                        None => self.child(REPAIR, &[]),
                    }
                    self.ui.pause();
                }
                Action::Shell if self.mode == Mode::Initramfs => return EXIT_SHELL,
                Action::Shell => self.shell(),
                Action::KeepKernel => {
                    let Some(n) = self.newest.take() else { continue };
                    if sys::run_quiet("/usr/local/sbin/zyvon-boot-tune", &["keep-kernel"]) {
                        self.say(&format!("Linux {n} is left out until a newer one is installed."));
                    } else {
                        self.say("That did not work: sudo zyvon-boot-tune keep-kernel says why.");
                    }
                    start = 0;
                }
                Action::Kernels => {
                    if let Some(id) = self.choose("Start with another Linux kernel", &kernels()) {
                        // Edition 4 starts without GRUB: this one time through it.
                        sys::run_quiet("/usr/local/bin/zyvon-boot", &["grub-next"]);
                        if sys::run_quiet("grub-reboot", &[&id]) {
                            return self.power("reboot");
                        }
                        self.say("GRUB did not take that choice.");
                    }
                }
                Action::Systems => {
                    if systems().is_empty() {
                        self.ui.put("\x1b[0m\x1b[H\x1b[2J\r\n  Looking for other systems on the disks ...\r\n");
                        search_systems();
                    }
                    if systems().is_empty() {
                        self.say("No other system was found on the disks of this PC.");
                    } else if let Some(id) = self.choose("Start another system", &systems()) {
                        let ok = match id.strip_prefix("efi:") {
                            Some(n) => sys::run_quiet("efibootmgr", &["-q", "-n", n]),
                            None => sys::run_quiet("grub-reboot", &[&id]),
                        };
                        if ok {
                            return self.power("reboot");
                        }
                        self.say("The PC's firmware did not take that choice.");
                    }
                }
            }
        }
    }

    fn choose(&mut self, title: &str, list: &[(String, String)]) -> Option<String> {
        let mut items: Vec<String> = list.iter().map(|k| k.0.clone()).collect();
        items.push("Back".into());
        let n = self.ui.select(&List { title, intro: &[], items: &items, start: 0, countdown: None, back: true })?;
        list.get(n).map(|k| k.1.clone())
    }

    /// The boot goes on: to the login, or a second time from the start.
    fn go_on(&mut self) -> i32 {
        health::closed();
        self.ui.leave();
        match self.mode {
            Mode::Asked | Mode::Bad | Mode::Initramfs => {}
            Mode::Emergency => {
                sys::run_quiet("systemctl", &["daemon-reload"]);
                sys::run_quiet("systemctl", &["reset-failed"]);
                sys::run_quiet("systemctl", &["--no-block", "default"]);
            }
            Mode::Later => {
                sys::run_quiet("systemctl", &["reset-failed"]);
                // The login that belongs here, and what lets users log in:
                // now, whatever else the start is still waiting for.
                let unit = display_manager().unwrap_or("getty@tty1.service");
                for u in ["systemd-user-sessions.service", unit] {
                    sys::run_quiet("systemctl", &["start", "--no-block", "--job-mode=ignore-dependencies", u]);
                }
            }
        }
        0
    }

    fn power(&mut self, what: &str) -> i32 {
        self.ui.leave();
        if self.mode == Mode::Initramfs {
            unsafe {
                libc::sync();
                libc::reboot(if what == "reboot" { libc::RB_AUTOBOOT } else { libc::RB_POWER_OFF });
            }
            return 1;
        }
        // --force where the services that would stop in order are not there
        if !sys::run_quiet("systemctl", &["--no-block", what]) {
            sys::run_quiet("systemctl", &["--force", what]);
        }
        self.wait_for_the_end()
    }

    /// The PC is going down: nothing else may start on this console until
    /// systemd ends this program.
    fn wait_for_the_end(&mut self) -> i32 {
        self.ui.leave();
        sys::sleep_ms(90_000);
        0
    }

    fn say(&mut self, text: &str) {
        self.ui.put(&format!("\x1b[0m\x1b[H\x1b[2J\r\n  {text}\r\n"));
        self.ui.pause();
    }

    /// Run a program on this console, with the keyboard.
    fn child(&mut self, prog: &str, args: &[&str]) {
        self.ui.put("\x1b[0m\x1b[H\x1b[2J\x1b[?25h");
        let _ = fs::write("/proc/sys/kernel/printk", "3");
        let fd = self.ui.tty.as_raw_fd();
        let copy = || unsafe { Stdio::from(OwnedFd::from_raw_fd(libc::dup(fd))) };
        let mut c = sys::command(prog);
        c.args(args).stdin(copy()).stdout(copy()).stderr(copy());
        c.env_clear()
            .env("PATH", "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin")
            .env("HOME", "/root")
            .env("USER", "root")
            .env("LOGNAME", "root")
            .env("SHELL", "/bin/bash")
            .env("TERM", "linux");
        unsafe {
            c.pre_exec(|| {
                // Its own session with this console, so Ctrl+C reaches it.
                libc::setsid();
                libc::ioctl(0, libc::TIOCSCTTY, 1);
                Ok(())
            });
        }
        if c.status().is_err() {
            self.ui.put(&format!("  {prog} does not start here.\r\n"));
        }
        let _ = fs::write("/proc/sys/kernel/printk", "1");
        self.ui.reopen();
        self.ui.put("\x1b[?25l");
    }

    /// A root shell for an administrator: root itself has no password on
    /// zyvon, so it is the account's.
    fn shell(&mut self) {
        let admins = administrators();
        let mut intro = "The command line can change everything on this PC, so it asks for the password of an \
                         administrator. \"exit\" brings you back to the recovery screen."
            .to_string();
        for wrong in 0..3 {
            let name = match admins.as_slice() {
                [one] => one.clone(),
                _ => match self.ui.ask("Command line", &intro, "Account:", true) {
                    Some(n) => n.trim().to_string(),
                    None => return,
                },
            };
            let Some(pw) = self.ui.ask("Command line", &intro, &format!("Password of {name}:"), false) else { return };
            if (admins.contains(&name) || name == "root") && password_ok(&name, &pw) {
                return self.child("/bin/bash", &["-l"]);
            }
            sys::sleep_ms(1500 + 1500 * wrong);
            intro = "That was not the right one. Try again, or go back with Esc.".to_string();
        }
    }
}

/// Members of the group sudo.
fn administrators() -> Vec<String> {
    let text = fs::read_to_string("/etc/group").unwrap_or_default();
    text.lines()
        .filter_map(|l| l.strip_prefix("sudo:"))
        .flat_map(|l| l.rsplit(':').next().unwrap_or("").split(',').map(str::to_string).collect::<Vec<_>>())
        .filter(|n| !n.is_empty())
        .collect()
}

/// Ask PAM's own helper (it knows every kind of password hash and starts no
/// login session, which would wait for services that do not run here).
fn password_ok(name: &str, password: &str) -> bool {
    if password.is_empty() || name.contains(|c: char| c.is_whitespace() || c == ':') {
        return false;
    }
    let helper = ["/usr/sbin/unix_chkpwd", "/sbin/unix_chkpwd"].into_iter().find(|p| Path::new(p).exists());
    let Some(helper) = helper else { return false };
    let child = sys::command(helper)
        .args([name, "nonull"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut c) = child else { return false };
    if let Some(mut i) = c.stdin.take() {
        let _ = i.write_all(password.as_bytes());
        let _ = i.write_all(&[0]);
    }
    c.wait().is_ok_and(|s| s.success())
}

/// In the initramfs: the disk with the system on it, if the PC has found it.
fn system_disk() -> Option<String> {
    let d = crate::disk::device(&std::env::var("ROOT").ok()?)?;
    d.exists().then(|| d.display().to_string())
}

/// The login screen that is switched on (duxdm, gdm, …). While duxdm is,
/// another one stays off, whoever has the general name.
fn display_manager() -> Option<&'static str> {
    [("multi-user.target.wants/duxdm.service", "duxdm.service"), ("display-manager.service", "display-manager.service")]
        .iter()
        .find(|(link, _)| Path::new("/etc/systemd/system").join(link).exists())
        .map(|(_, unit)| *unit)
}

// ── What else this PC can start ───────────────────────────────────

/// GRUB can be told a one-time choice only where it can also take it back:
/// /boot on ext4 or FAT.
fn grub_can_choose() -> bool {
    Path::new("/boot/grub/grub.cfg").exists()
        && Path::new("/boot/grub/grubenv").exists()
        && sys::output("grub-probe", &["--target=fs", "/boot/grub"]).is_some_and(|t| matches!(t.trim(), "ext2" | "fat"))
}

/// (title, ID path) of every entry in a grub.cfg.
fn grub_entries(cfg: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut submenu: Option<String> = None;
    let id = |l: &str| {
        let rest = &l[l.find("menuentry_id_option")?..];
        rest.split('\'').nth(1).map(str::to_string)
    };
    for l in cfg.lines() {
        let t = l.trim_start();
        if l.starts_with('}') {
            submenu = None;
        } else if t.starts_with("submenu ") {
            submenu = id(t);
        } else if t.starts_with("menuentry ")
            && let (Some(title), Some(i)) = (t.split('\'').nth(1), id(t))
        {
            out.push((title.to_string(), submenu.as_ref().map_or(i.clone(), |s| format!("{s}>{i}"))));
        }
    }
    out
}

fn grub_cfg() -> Vec<(String, String)> {
    grub_entries(&fs::read_to_string("/boot/grub/grub.cfg").unwrap_or_default())
}

/// "Linux 7.3.8-zyvon", without the recovery variants (this screen is that).
/// Last of all the newest one with the initramfs from before the last update,
/// while that is there.
fn kernels() -> Vec<(String, String)> {
    let all = grub_cfg();
    let mut v = kernels_of(&all, &sys::kernel());
    let kept = v.first().and_then(|k| version(&k.0)).is_some_and(|n| Path::new(&format!("/boot/initrd.img-{n}.bak")).exists());
    if kept && all.iter().any(|(_, i)| i == BEFORE) {
        v.push(("The start files (initramfs) from before the last update".into(), BEFORE.into()));
    }
    v
}

/// The version in "Linux 7.3.8-zyvon (the one running now)".
fn version(title: &str) -> Option<&str> {
    title.strip_prefix("Linux ")?.split(' ').next()
}

/// GRUB's entry for that (/etc/grub.d/11_zyvon_before).
const BEFORE: &str = "zyvon-before";

/// The newest kernel here, when another one is running. GRUB's list begins
/// with it.
fn newer_kernel() -> Option<String> {
    let first = kernels().into_iter().next()?.0;
    let v = version(&first)?.to_string();
    (v != sys::kernel()).then_some(v)
}

fn kernels_of(entries: &[(String, String)], running: &str) -> Vec<(String, String)> {
    entries
        .iter()
        .filter(|(t, i)| !i.contains("-recovery-") && !i.contains("osprober-") && t.contains(", with "))
        .map(|(t, i)| {
            let name = t.rsplit(", with ").next().unwrap_or(t).to_string();
            let here = name.strip_prefix("Linux ") == Some(running);
            (if here { format!("{name} (the one running now)") } else { name }, i.clone())
        })
        .collect()
}

fn uefi() -> bool {
    Path::new("/sys/firmware/efi").exists()
}

/// Other systems: from the firmware's list on UEFI, from GRUB's on BIOS.
fn systems() -> Vec<(String, String)> {
    if uefi() {
        let text = sys::output("/usr/local/sbin/zyvon-boot-tune", &["others"]).unwrap_or_default();
        return text
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .map(|(n, label)| (label.to_string(), format!("efi:{n}")))
            .collect();
    }
    grub_cfg().into_iter().filter(|(_, i)| i.starts_with("osprober-") && !i.contains('>')).collect()
}

/// On a BIOS PC, GRUB knows another system only after a search on all disks.
/// That takes some seconds, so it waits until somebody asks: is there a
/// partition that could hold one?
fn worth_a_search() -> bool {
    !uefi() && grub_can_choose() && {
        let disks = sys::output("lsblk", &["-Pno", "TYPE,FSTYPE,UUID,MOUNTPOINTS"]).unwrap_or_default();
        strange_partition(&disks, &fs::read_to_string("/etc/fstab").unwrap_or_default())
    }
}

/// GRUB's list with the other systems in it, this one time: zyvon has the
/// search switched off, and grub-mkconfig listens to its settings only.
fn search_systems() {
    const DIR: &str = "/etc/default/grub.d";
    let once = Path::new(DIR).join("zz-zyvon-search.cfg");
    let _ = fs::create_dir_all(DIR);
    let _ = fs::write(&once, "# zyvon-recovery: for one update-grub only\nGRUB_DISABLE_OS_PROBER=false\n");
    sys::run_quiet("update-grub", &[]);
    let _ = fs::remove_file(once);
}

/// A partition with a file system that this system does not use.
fn strange_partition(lsblk: &str, fstab: &str) -> bool {
    lsblk.lines().any(|l| {
        let get = |k: &str| l.split_once(&format!("{k}=\"")).and_then(|(_, r)| r.split('"').next()).unwrap_or("");
        let system = ["ntfs", "ext2", "ext3", "ext4", "btrfs", "xfs", "f2fs", "vfat"].contains(&get("FSTYPE"));
        get("TYPE") == "part" && system && get("MOUNTPOINTS").is_empty() && !fstab.contains(get("UUID"))
    })
}

/// Can the firmware's settings be opened from here?
fn firmware_setup() -> bool {
    let f = "/sys/firmware/efi/efivars/OsIndicationsSupported-8be4df61-93ca-11d2-aa0d-00e098032b8c";
    // 4 bytes of attributes, then the value; bit 0: "boot to the settings"
    fs::read(f).is_ok_and(|b| b.len() > 4 && b[4] & 1 == 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CFG: &str = "\
menuentry 'zyvon OS' --class zyvon --class gnu-linux $menuentry_id_option 'gnulinux-simple-UU' {
\tlinux /boot/vmlinuz-7.3.8-zyvon root=UUID=UU ro quiet
}
submenu 'Advanced options for zyvon OS' $menuentry_id_option 'gnulinux-advanced-UU' {
\tmenuentry 'zyvon OS, with Linux 7.3.8-zyvon' --class gnu $menuentry_id_option 'gnulinux-7.3.8-zyvon-advanced-UU' {
\t}
\tmenuentry 'zyvon OS, with Linux 7.3.8-zyvon (recovery mode)' $menuentry_id_option 'gnulinux-7.3.8-zyvon-recovery-UU' {
\t}
\tmenuentry 'zyvon OS, with Linux 7.2.1-zyvon' --class gnu $menuentry_id_option 'gnulinux-7.2.1-zyvon-advanced-UU' {
\t}
}
menuentry 'Windows 10 (on /dev/sda1)' --class windows $menuentry_id_option 'osprober-chain-1234' {
}
submenu 'Advanced options for Debian (on /dev/sdb2)' $menuentry_id_option 'osprober-gnulinux-advanced-VV' {
\tmenuentry 'Debian, with Linux 6.12.1 (on /dev/sdb2)' $menuentry_id_option 'osprober-gnulinux-/vmlinuz-6.12.1--VV' {
\t}
}
menuentry 'UEFI Firmware Settings' $menuentry_id_option 'uefi-firmware' {
}
if [ -f \"/boot/initrd.img-7.3.8-zyvon.bak\" ]; then
menuentry 'zyvon OS, start files from before the last update' --class zyvon $menuentry_id_option 'zyvon-before' {
\tinitrd /boot/initrd.img-7.3.8-zyvon.bak
}
fi
";

    #[test]
    fn what_stopped_the_start() {
        let mut l = Log::default();
        l.add(1, 3, "systemd", "Dependency failed for local-fs.target - Local File Systems.");
        assert_eq!(blockers(&l), ["Local File Systems: something that it needs did not work"]);
        l.add(2, 3, "systemd", "Timed out waiting for device dev-disk-by\\x2duuid-1.device - /dev/disk/by-uuid/1.");
        l.add(3, 3, "kernel", "Failed to mount nothing");
        l.add(4, 3, "systemd", "Failed to mount data.mount - /data.");
        assert_eq!(
            blockers(&l),
            ["/dev/disk/by-uuid/1 was not found (it is in /etc/fstab)", "/data could not be mounted (it is in /etc/fstab)"]
        );
    }

    #[test]
    fn partitions_of_other_systems() {
        let ours = "TYPE=\"disk\" FSTYPE=\"\" UUID=\"\" MOUNTPOINTS=\"\"\n\
                    TYPE=\"part\" FSTYPE=\"ext4\" UUID=\"aa-1\" MOUNTPOINTS=\"/\"\n\
                    TYPE=\"part\" FSTYPE=\"swap\" UUID=\"bb-2\" MOUNTPOINTS=\"\"\n\
                    TYPE=\"part\" FSTYPE=\"ext4\" UUID=\"cc-3\" MOUNTPOINTS=\"\"\n";
        let fstab = "UUID=aa-1 / ext4 defaults 0 1\nUUID=cc-3 /data ext4 noauto 0 0\n";
        assert!(!strange_partition(ours, fstab));
        let windows = "TYPE=\"part\" FSTYPE=\"ntfs\" UUID=\"0A1B\" MOUNTPOINTS=\"\"\n";
        assert!(strange_partition(&format!("{ours}{windows}"), fstab));
    }

    #[test]
    fn grubs_entries() {
        let e = grub_entries(CFG);
        assert_eq!(e.len(), 8);
        assert_eq!(e[7].1, BEFORE);
        assert_eq!(e[1].1, "gnulinux-advanced-UU>gnulinux-7.3.8-zyvon-advanced-UU");
        assert_eq!(e[4], ("Windows 10 (on /dev/sda1)".into(), "osprober-chain-1234".into()));
        let k = kernels_of(&e, "7.3.8-zyvon");
        assert_eq!(k.len(), 2);
        assert_eq!(k[0].0, "Linux 7.3.8-zyvon (the one running now)");
        assert_eq!(k[1], ("Linux 7.2.1-zyvon".into(), "gnulinux-advanced-UU>gnulinux-7.2.1-zyvon-advanced-UU".into()));
    }
}
