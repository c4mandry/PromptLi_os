//! Does this boot give a system that can be used? Only things that make it
//! useless count: one failed service among many is what the QR code is for.

use crate::log::Log;
use crate::record::{Record, State};
use crate::sys;
use std::fs;
use std::path::Path;

/// GRUB counts the starts here that never got to a login
/// (/etc/grub.d/02_zyvon_bootcheck, written by zyvon-boot-tune).
const GRUBENV: &str = "/boot/grub/grubenv";

/// How many starts in a row, this one included, have not worked so far. At 3
/// GRUB has already taken the kernel before the newest one.
pub fn unfinished_starts() -> u32 {
    let text = fs::read(GRUBENV).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    sys::conf_value(&text, "zyvon_fails").and_then(|v| v.parse().ok()).unwrap_or(0)
}

/// This start works: GRUB begins to count from the start again. On edition 4
/// the next start may be a new kernel's one trial without GRUB; GRUB does not
/// see that one, so it is counted in advance (as zyvon-boot does).
pub fn started() {
    let trial = fs::read_to_string("/var/lib/zyvon/boot/state").is_ok_and(|s| s.trim() == "trial");
    let n = unfinished_starts();
    if trial && n != 1 {
        sys::run_quiet("grub-editenv", &[GRUBENV, "set", "zyvon_fails=1"]);
    } else if !trial && n > 0 {
        sys::run_quiet("grub-editenv", &[GRUBENV, "unset", "zyvon_fails"]);
    }
}

/// Started from the live USB: there is no installed system to repair, and no
/// other kernel. What went wrong is in the QR code, and that is all.
pub fn live() -> bool {
    Path::new("/run/live/medium").exists()
}

/// Why the recovery screen opens, one reason per line.
const PROBLEMS: &str = "/run/zyvon/problems";
/// The process that shows the recovery screen.
const OPEN: &str = "/run/zyvon/recovery.pid";
/// So many failed services are no accident any more.
const MANY: usize = 12;

/// `systemctl show` for several units, with what `parse_states` needs.
fn states(units: &[&str]) -> Vec<(String, String)> {
    let mut args = vec!["show", "-p", "Id,LoadState,ActiveState,UnitFileState", "--no-pager"];
    args.extend(units);
    parse_states(&sys::output_any("systemctl", &args))
}

/// (unit, "active" / "failed" / …), "missing" for a unit that is not there,
/// "off" for one that does not run because somebody has switched it off.
fn parse_states(text: &str) -> Vec<(String, String)> {
    text.split("\n\n")
        .filter_map(|block| {
            let get = |k: &str| block.lines().find_map(|l| l.strip_prefix(k)).unwrap_or("");
            let id = get("Id=");
            let state = match (get("LoadState="), get("ActiveState="), get("UnitFileState=")) {
                ("not-found", _, _) => "missing",
                ("masked", _, _) | (_, "inactive", "disabled") => "off",
                (_, state, _) => state,
            };
            (!id.is_empty()).then(|| (id.to_string(), state.to_string()))
        })
        .collect()
}

/// The system disk cannot be written (its errors made the kernel stop
/// writing, or the check of the disk failed).
fn root_read_only(mounts: &str, fstab: &str) -> bool {
    let has = |options: &str, o: &str| options.split(',').any(|x| x == o);
    let Some(root) = mounts.lines().rev().map(|l| l.split_whitespace().collect::<Vec<_>>()).find(|f| f.get(1) == Some(&"/"))
    else {
        return false;
    };
    if root.len() < 4 || matches!(root[2], "overlay" | "squashfs" | "tmpfs" | "iso9660") {
        return false;
    }
    let meant = fstab
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>())
        .any(|f| f.len() >= 4 && !f[0].starts_with('#') && f[1] == "/" && has(f[3], "ro"));
    has(root[3], "ro") && !meant
}

/// With less room than this programs begin to fail: they cannot save their
/// files, and a desktop may not even start.
const FULL_MB: u64 = 50;
const FULL_FILES: u64 = 200;

/// Is the disk with `path` full? /home only where it is a disk of its own.
pub fn full(path: &str) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let device = |p: &str| fs::metadata(p).map(|m| m.dev()).ok();
    if live() || (path != "/" && device(path) == device("/")) {
        return None;
    }
    let (mb, files) = sys::free(path)?;
    full_text(if path == "/" { "The system disk" } else { "The disk of /home" }, mb, files)
}

fn full_text(disk: &str, mb: u64, files: u64) -> Option<String> {
    if mb < FULL_MB {
        Some(format!("{disk} is full ({mb} MB free): programs cannot save their files. Make room, with sudo pkx clean for a start"))
    } else if files < FULL_FILES {
        Some(format!("{disk} takes no more files, there are too many small ones on it. Delete some, with sudo pkx clean for a start"))
    } else {
        None
    }
}

/// Here systemd-pstore puts what the kernel has left in the memory of a UEFI
/// PC's firmware when it crashed.
const CRASHES: &str = "/var/lib/systemd/pstore";

/// Did Linux crash before this start? (The PC restarts by itself then, and
/// nobody has seen why.) Asked at the login, for the files of this boot.
pub fn crash() -> Option<String> {
    // (both are cut to whole seconds)
    let booted = sys::now().saturating_sub(sys::uptime() as u64 + 2);
    let new = |p: &Path| {
        let t = fs::metadata(p).ok()?.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
        (t.as_secs() >= booted).then(|| fs::read(p).ok()).flatten()
    };
    let inside = |d: &Path| fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).collect::<Vec<_>>();
    // <time>/<number>/dmesg.txt
    let texts = inside(Path::new(CRASHES)).into_iter().flat_map(|d| inside(&d)).filter_map(|d| new(&d.join("dmesg.txt")));
    let why = texts.into_iter().find_map(|t| crash_text(&String::from_utf8_lossy(&t)))?;
    Some(format!("Linux crashed before this start ({why}). Its last messages are in {CRASHES}"))
}

fn crash_text(dmesg: &str) -> Option<String> {
    let l = dmesg.lines().find(|l| l.contains("Kernel panic - not syncing: "))?;
    Some(l[l.find("Kernel panic")?..].replace("Kernel panic - not syncing: ", "kernel panic: ").trim().to_string())
}

fn failed_units() -> Vec<String> {
    sys::output_any("systemctl", &["list-units", "--failed", "--no-legend", "--plain", "--no-pager"])
        .lines()
        .filter_map(|l| l.split_whitespace().next().map(str::to_string))
        .collect()
}

/// Nobody can log in when one of these did not start.
const NEEDED: [&str; 4] =
    ["dbus-broker.service", "dbus.service", "systemd-logind.service", "systemd-user-sessions.service"];

/// Do the messages so far say that services failed, so that it is worth
/// asking systemd? (Asking costs the login a tenth of a second.)
pub fn suspicious(log: &Log) -> bool {
    let failed: Vec<&str> = log
        .lines
        .iter()
        .filter(|l| l.source == "systemd" && l.is_error())
        .filter_map(|l| l.text.strip_prefix("Failed to start "))
        .collect();
    failed.len() >= MANY || failed.iter().any(|t| NEEDED.iter().any(|n| t.starts_with(n)))
}

/// What makes the login useless; asked right before it appears. `ask`: also
/// systemd, for what has failed.
pub fn before_login(ask: bool) -> Vec<String> {
    let mut out = Vec::new();
    if live() {
        return out;
    }
    let read = |p: &str| fs::read_to_string(p).unwrap_or_default();
    if root_read_only(&read("/proc/self/mounts"), &read("/etc/fstab")) {
        out.push("The system disk is read-only: it has errors, or its check failed".to_string());
    }
    if ask {
        let failed = failed_units();
        for unit in failed.iter().filter(|u| NEEDED.contains(&u.as_str())) {
            out.push(format!("{unit} does not start, and a login needs it"));
        }
        if failed.len() >= MANY {
            out.push(format!("{} services did not start", failed.len()));
        }
    }
    out
}

#[derive(Debug, PartialEq)]
pub enum Login {
    /// It is there, or somebody is already using the PC.
    Works,
    /// Not yet.
    Waiting,
    /// The recovery screen is in its place.
    Recovery,
    /// It cannot start.
    Broken(String),
}

/// The login on the screen, some seconds after it should be there.
pub fn login() -> Login {
    if recovery_open() {
        return Login::Recovery;
    }
    let used = fs::read_dir("/run/systemd/sessions")
        .map(|d| d.flatten().any(|e| !e.file_name().to_string_lossy().ends_with(".ref")))
        .unwrap_or(false);
    if used || sys::on_console(1) {
        return Login::Works;
    }
    let others = sys::output_any(
        "systemctl",
        &["list-units", "--state=active,activating", "--no-legend", "--plain", "--no-pager", "getty@*", "serial-getty@*"],
    );
    login_of(&states(&[GATE, "getty@tty1.service", "display-manager.service", "duxdm.service", "console-getty.service"]), &others)
}

/// Before it the recovery screen can open, and the login waits behind it.
const GATE: &str = "zyvon-bootscreen-end.service";

fn login_of(units: &[(String, String)], other_consoles: &str) -> Login {
    let alive = |s: &str| matches!(s, "active" | "activating" | "reloading");
    let (gate, logins): (Vec<_>, Vec<_>) = units.iter().partition(|(u, _)| u == GATE);
    if gate.iter().any(|(_, s)| s == "activating") {
        return Login::Recovery;
    }
    if logins.iter().any(|(_, s)| alive(s)) || !other_consoles.trim().is_empty() {
        return Login::Works;
    }
    if let Some((u, _)) = logins.iter().find(|(_, s)| s == "failed") {
        return Login::Broken(format!("There is no login: {u} does not start"));
    }
    // Whoever switches off the only login on the screen wants none there (a
    // server that is reached over the network).
    let is = |unit: &str, state: &str| logins.iter().any(|(u, s)| u == unit && s == state);
    if is("getty@tty1.service", "off") && is("display-manager.service", "missing") { Login::Works } else { Login::Waiting }
}

pub fn note(problems: &[String]) {
    let _ = fs::create_dir_all(crate::boot::RUN);
    let _ = sys::write_atomic(Path::new(PROBLEMS), &(problems.join("\n") + "\n"), 0o644);
}

pub fn reasons() -> Vec<String> {
    fs::read_to_string(PROBLEMS).unwrap_or_default().lines().filter(|l| !l.is_empty()).map(str::to_string).collect()
}

/// The recovery screen opens in this process …
pub fn opened(problems: &[String]) {
    let _ = fs::create_dir_all(crate::boot::RUN);
    let _ = sys::write_atomic(Path::new(OPEN), &std::process::id().to_string(), 0o644);
    if !problems.is_empty() {
        note(problems);
    }
}

/// … and the user has chosen to go on.
pub fn closed() {
    let _ = fs::remove_file(PROBLEMS);
    let _ = fs::remove_file(OPEN);
}

fn recovery_open() -> bool {
    fs::read_to_string(OPEN).ok().and_then(|p| p.trim().parse().ok()).is_some_and(crate::boot::is_us)
}

/// Put the reasons into this boot's record.
pub fn noted(r: &mut Record) {
    let why = reasons();
    if !why.is_empty() {
        r.problems = why;
        r.state = State::Bad;
    }
}

/// Open the recovery screen on tty1, in place of the login that is not there.
pub fn open_recovery(problems: &[String]) {
    if live() {
        return;
    }
    note(problems);
    sys::run_quiet("systemctl", &["start", "--no-block", "zyvon-recovery.service"]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_only_root_counts_unless_it_is_meant() {
        let rw = "sysfs /sys sysfs rw 0 0\n/dev/sda2 / ext4 rw,relatime 0 0\n";
        let ro = "/dev/sda2 / ext4 ro,relatime,errors=remount-ro 0 0\n";
        let live = "overlay / overlay ro 0 0\n";
        assert!(!root_read_only(rw, "") && root_read_only(ro, "UUID=1 / ext4 errors=remount-ro 0 1\n"));
        assert!(!root_read_only(ro, "UUID=1 / ext4 ro,noatime 0 1\n"));
        assert!(root_read_only(ro, "#UUID=1 / ext4 ro 0 1\n"));
        assert!(!root_read_only(live, ""));
    }

    #[test]
    fn a_crash() {
        let t = "Panic#1 Part1\n<6>[   87.9] sysrq: Trigger a crash\n\
                 <0>[   88.1] Kernel panic - not syncing: VFS: Unable to mount root fs on unknown-block(0,0) \n\
                 <4>[   88.2] CPU: 1 UID: 0 PID: 812 Comm: sh\n\
                 <0>[   88.3] ---[ end Kernel panic - not syncing: VFS: Unable to mount root fs on unknown-block(0,0) ]---\n";
        assert_eq!(crash_text(t).unwrap(), "kernel panic: VFS: Unable to mount root fs on unknown-block(0,0)");
        // A program's error in the kernel (an "oops") did not stop the PC.
        assert_eq!(crash_text("Oops#1 Part1\n<1>[  5.0] BUG: kernel NULL pointer dereference\n"), None);
    }

    #[test]
    fn a_full_disk() {
        let t = |mb, files| full_text("The system disk", mb, files).unwrap_or_default();
        assert!(t(0, 9_000_000).starts_with("The system disk is full (0 MB free)"));
        assert!(t(49, u64::MAX).contains("(49 MB free)"));
        assert!(t(9_000, 3).contains("no more files"));
        assert!(t(50, 200).is_empty() && t(900_000, u64::MAX).is_empty());
        // It counts as an error, and not as a note.
        let mut l = Log::default();
        assert!(l.add(1, 3, "disk", &t(0, 0)) && l.errors() == 1);
        assert!(sys::free("/").is_some_and(|(_, files)| files > 0) && sys::free("/no/such").is_none());
    }

    #[test]
    fn when_to_ask_systemd() {
        let mut l = Log::default();
        for i in 0..MANY - 1 {
            l.add(i as u64, 3, "systemd", &format!("Failed to start s{i}.service - Nothing."));
        }
        l.add(99, 3, "kernel", "Failed to start x.service");
        assert!(!suspicious(&l));
        l.add(100, 3, "systemd", "Failed to start last.service - Nothing.");
        assert!(suspicious(&l));
        let mut l = Log::default();
        l.add(1, 3, "systemd", "Failed to start systemd-logind.service - User Login Management.");
        assert!(suspicious(&l));
    }

    #[test]
    fn is_there_a_login() {
        let u = |list: &[(&str, &str)]| -> Vec<(String, String)> {
            list.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
        };
        let ok = u(&[(GATE, "active"), ("getty@tty1.service", "active")]);
        assert_eq!(login_of(&ok, ""), Login::Works);
        // The recovery screen is open in front of it.
        assert_eq!(login_of(&u(&[(GATE, "activating"), ("getty@tty1.service", "inactive")]), ""), Login::Recovery);
        assert_eq!(login_of(&u(&[(GATE, "active"), ("getty@tty1.service", "inactive")]), ""), Login::Waiting);
        let bad = u(&[(GATE, "active"), ("getty@tty1.service", "failed"), ("duxdm.service", "missing")]);
        assert!(matches!(login_of(&bad, ""), Login::Broken(w) if w.contains("getty@tty1")));
        assert_eq!(login_of(&bad, "getty@tty2.service loaded active running Getty on tty2\n"), Login::Works);
        // A desktop's login instead of the text one
        let dm = u(&[(GATE, "active"), ("getty@tty1.service", "failed"), ("display-manager.service", "active")]);
        assert_eq!(login_of(&dm, ""), Login::Works);
        // Nobody wants a login on the screen; but one that is set up has to come.
        let off = |dm: &str| u(&[(GATE, "active"), ("getty@tty1.service", "off"), ("display-manager.service", dm)]);
        assert_eq!(login_of(&off("missing"), ""), Login::Works);
        assert_eq!(login_of(&off("inactive"), ""), Login::Waiting);
        assert!(matches!(login_of(&off("failed"), ""), Login::Broken(_)));
    }

    #[test]
    fn unit_states() {
        let block = |id: &str, load: &str, active: &str, file: &str| {
            format!("Id={id}\nLoadState={load}\nActiveState={active}\nUnitFileState={file}\n")
        };
        let t = [
            block("dbus.service", "loaded", "active", "static"),
            block("x.service", "not-found", "inactive", ""),
            block("getty@tty1.service", "loaded", "inactive", "enabled"),
            block("a.service", "masked", "inactive", "masked"),
            block("b.service", "loaded", "inactive", "disabled"),
            block("c.service", "loaded", "active", "disabled"),
        ];
        let states: Vec<String> = parse_states(&t.join("\n")).into_iter().map(|(_, s)| s).collect();
        assert_eq!(states, ["active", "missing", "inactive", "off", "off", "active"]);
    }
}
