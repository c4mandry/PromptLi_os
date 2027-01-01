//! Install orchestration: unpack squashfs, configure system, bootloader.
//!
//! Everything runs offline against the live medium; the only network use is
//! the best-effort enrollment callback to the website (non-fatal on failure).

use crate::common::{InstallState, LIVE_SQUASHFS_PATHS};
use crate::disk::{partition_disk, umount, mount, PartitionResult, PartitionScheme};
use crate::http_client::enroll;
use crate::proc::{self, run};
use std::io;
use std::path::{Path, PathBuf};

pub struct InstallOptions {
    pub disk: String,
    pub layout: PartitionScheme,
    pub swap: bool,
    pub hostname: String,
    pub username: String,
    pub password: String,
    pub root_password: String,
    pub keymap: String,
    pub timezone: String,
    pub site_url: String,
    pub version: String,
    pub drivers: Vec<String>,
    pub ssh: bool,
}

/// Hardware driver groups and the packages they own. All groups ship in the
/// base image (not on the Server edition); the installer purges the ones the
/// user deselected (offline). What is downloaded: see drivers.rs.
pub const DRIVER_GROUPS: &[(&str, &[&str])] = &[
    ("wifi", &["wpasupplicant", "iw", "wireless-tools"]),
    ("bluetooth", &["bluez"]),
    ("audio", &["pipewire", "pipewire-pulse", "wireplumber", "alsa-utils"]),
];

/// Purge driver groups NOT present in *selected* (offline dpkg in chroot).
/// For groups that ARE selected, undo the base image's fast-boot masks for
/// their services (wpa_supplicant is masked by default), so the driver is
/// actually usable after the install.
fn apply_drivers(root: &Path, selected: &[String]) {
    for (group, packages) in DRIVER_GROUPS {
        let keep = selected.iter().any(|d| d == *group);
        if !keep {
            let list = packages.join(" ");
            let script = format!(
                "dpkg --purge --force-depends {list} 2>/dev/null || true; \
                 dpkg --purge {list} 2>/dev/null || true"
            );
            let _ = run("chroot", &[root.to_str().unwrap_or(""), "/bin/sh", "-c", &script]);
            continue;
        }
        for unit in group_services(group) {
            let p = root.join("etc/systemd/system").join(unit);
            // A mask is a symlink to /dev/null; remove it to unmask.
            if p.is_symlink() || p.exists() {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
}

/// systemd units that the base image masks for fast boot, per driver group.
fn group_services(group: &str) -> &'static [&'static str] {
    match group {
        "wifi" => &["wpa_supplicant.service"],
        "bluetooth" => &["bluetooth.service"],
        _ => &[],
    }
}

/// Fresh installs are NORM mode: drop the marker file and append ` norm`
/// (inside the quotes) to PRETTY_NAME/VERSION in /etc/os-release so
/// fastfetch shows "zyvon OS X.Y.Z (L1-433) norm". zyvon-fast swaps
/// this for ` fast` (and removes the marker); zyvon-norm restores it.
fn mark_norm_mode(root: &Path) {
    let marker = root.join("etc/zyvon/norm");
    if let Some(parent) = marker.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&marker, "norm\n");

    let osrel = root.join("etc/os-release");
    let Ok(content) = std::fs::read_to_string(&osrel) else {
        return;
    };
    let mut out = String::new();
    for line in content.lines() {
        if let Some(key) = ["PRETTY_NAME", "VERSION"]
            .iter()
            .find(|k| line.starts_with(&format!("{k}=")))
        {
            let mut val = line.split_once('=').map(|x| x.1).unwrap_or("").trim().to_string();
            val = val.trim_matches('"').to_string();
            for suffix in [" fast", " norm"] {
                val = val.strip_suffix(suffix).map(|s| s.to_string()).unwrap_or(val);
            }
            out.push_str(&format!("{key}=\"{val} norm\"\n"));
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    let _ = std::fs::write(&osrel, out);
}

/// Find the live squashfs/rootfs on this running system.
pub fn find_live_root() -> io::Result<PathBuf> {
    for p in LIVE_SQUASHFS_PATHS {
        let path = Path::new(p);
        if path.exists() {
            return Ok(path.to_path_buf());
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "could not locate the live filesystem (squashfs/rootfs)",
    ))
}

/// Where the new system is mounted while it is installed.
const TARGET_DIR: &str = "/mnt/zyvon-target";

/// A squashfs image file (unpacked with unsquashfs), as opposed to a
/// mounted root directory (copied with rsync), even when it is named
/// filesystem.squashfs.
fn is_squashfs_image(p: &Path) -> bool {
    p.is_file()
        && (p.extension().is_some_and(|e| e == "squashfs")
            || run("file", &[p.to_str().unwrap_or("")])
                .map(|o| String::from_utf8_lossy(&o.stdout).contains("Squashfs"))
                .unwrap_or(false))
}

/// Run the full install. `progress` is called between steps (the TUI renders it).
pub fn run_install(
    opts: &InstallOptions,
    progress: impl FnMut(&str),
) -> io::Result<InstallState> {
    let target_dir = Path::new(TARGET_DIR);
    // Refuse bad settings BEFORE the disk is wiped.
    check_options(opts, Path::new("/"))?;
    // An earlier attempt that failed may still have the disk mounted.
    release_target(target_dir);
    let result = install_steps(opts, target_dir, progress);
    if let Err(e) = &result {
        install_log(&format!("error: installation failed: {e}"));
        // Leave nothing mounted: a new attempt must find the disk free.
        release_target(target_dir);
    }
    result
}

/// Unmount the target and everything under it (best effort).
fn release_target(target_dir: &Path) {
    let _ = run("sync", &[]);
    let _ = run("umount", &["-R", target_dir.to_str().unwrap_or("")]);
}

fn install_steps(
    opts: &InstallOptions,
    target_dir: &Path,
    mut progress: impl FnMut(&str),
) -> io::Result<InstallState> {
    // Checked again right before the wipe: the disk must exist and must
    // not be in use (the live medium, mounted, swap, …).
    let disk = crate::disk::target_disk(&opts.disk)?;
    // The system to copy must be there before the disk is erased.
    let live_root = find_live_root()?;

    progress("Partitioning disk");
    let parts: PartitionResult = partition_disk(&disk, opts.layout, &opts.hostname, opts.swap)?;

    progress("Mounting root");
    mount(&parts.root, target_dir)?;

    if let Some(esp) = &parts.esp {
        progress("Mounting EFI");
        mount(esp, &target_dir.join("boot/efi"))?;
    }

    // ── Unpack the live root ──────────────────────────────
    progress("Extracting filesystem");
    if is_squashfs_image(&live_root) {
        // unsquashfs into the target. Force-overwrite to be idempotent.
        // Output is captured (not streamed) so it can't corrupt the TUI.
        run(
            "unsquashfs",
            &[
                "-f",
                "-no-progress",
                "-d",
                target_dir.to_str().unwrap_or(""),
                live_root.to_str().unwrap_or(""),
            ],
        )?;
    } else {
        // It's likely an already-unpacked rootfs (e.g. /run/live/rootfs) — copy.
        run(
            "rsync",
            &[
                "-aAXx",
                &format!("{}/", live_root.display()),
                target_dir.to_str().unwrap_or(""),
            ],
        )?;
    }

    // ── Basic system configuration ───────────────────────
    progress("Writing configuration");
    remove_live_only_files(target_dir);
    write_hostname(target_dir, &opts.hostname)?;
    write_fstab(target_dir, &parts)?;
    write_keymap(target_dir, &opts.keymap)?;
    write_timezone(target_dir, &opts.timezone)?;
    enable_serial_console(target_dir)?;
    create_user(
        target_dir,
        &opts.username,
        &opts.password,
        &opts.root_password,
    )?;

    // ── Hardware drivers (offline; purge deselected groups) ──
    progress("Applying driver selection");
    // The Wi-Fi network joined here comes along, with its tools.
    let mut chosen = opts.drivers.clone();
    if crate::drivers::wifi_in_use() {
        if !chosen.iter().any(|d| d == "wifi") {
            chosen.push("wifi".to_string());
        }
        crate::drivers::copy_wifi(target_dir);
    }
    apply_drivers(target_dir, &chosen);

    // ── sshd (--ssh / server edition): reachable out of the box ──
    // Without --ssh it is off, as the summary says, even when the image
    // has it enabled (the images up to 1.42.1/2.6.1/3.6.1/4.7.1 do:
    // Debian's postinst enables it in every edition).
    if opts.ssh {
        progress("Enabling sshd");
        enable_sshd(target_dir);
    } else {
        disable_sshd(target_dir);
    }

    // ── Fresh installs are NORM mode (fastfetch shows it) ──
    progress("Marking NORM mode");
    mark_norm_mode(target_dir);

    // ── Bootloader ────────────────────────────────────────
    progress("Installing bootloader");
    install_bootloader(target_dir, &parts)?;

    // ── Enable the update daemon/service on the target ────
    progress("Enabling updater");
    install_updater_files(target_dir)?;

    // ── Drivers from the internet (NVIDIA, …) ─────────────
    // After the bootloader: the system starts whatever happens here.
    let downloads = crate::drivers::downloads(&chosen);
    if !downloads.is_empty() {
        progress(&format!("Installing drivers: {}", downloads.join(", ")));
        let said = crate::drivers::install_into(
            target_dir,
            &downloads,
            // (\r: the line before this one is replaced)
            |p| progress(&format!("\r{p}")),
            install_log,
        );
        progress(&format!("\r{said}"));
    }

    // ── Enrollment callback to the website (best-effort) ──
    progress("Registering with server");
    let machine_id = read_machine_id(target_dir)?;
    let token = enroll(&opts.site_url, &opts.version, &opts.hostname, &machine_id)
        .unwrap_or_else(|e| {
            // The TUI owns the terminal while this runs (raw mode) — a
            // stray eprintln! would scribble ANSI-less text over the UI and
            // staircase the console. Log to a file instead.
            let _ = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open("/tmp/zyvon-install.log")
                .and_then(|mut f| {
                    use std::io::Write;
                    writeln!(f, "warning: enrollment failed: {e}")
                });
            String::new()
        });

    let state = InstallState {
        version: opts.version.clone(),
        site_url: opts.site_url.clone(),
        token,
        machine_id,
        installed_at: chrono_stamp(),
    };

    // Write state into the TARGET (so it lands on the installed system).
    let state_path = target_dir.join("etc/zyvon/install.json");
    if let Some(parent) = state_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&state_path, serde_json::to_string_pretty(&state)?)?;

    progress("Syncing");
    let _ = run("sync", &[]);

    // ── Unmount ───────────────────────────────────────────
    progress("Unmounting");
    if parts.esp.is_some() {
        umount(&target_dir.join("boot/efi"));
    }
    umount(target_dir);

    Ok(state)
}

fn write_hostname(root: &Path, hostname: &str) -> io::Result<()> {
    std::fs::write(root.join("etc/hostname"), format!("{hostname}\n"))?;
    let hosts = format!("127.0.0.1\tlocalhost\n127.0.1.1\t{hostname}\n");
    std::fs::write(root.join("etc/hosts"), hosts)?;
    Ok(())
}

fn write_fstab(root: &Path, parts: &PartitionResult) -> io::Result<()> {
    let root_uuid = blkid_uuid(&parts.root)?;
    let mut fstab = format!("UUID={root_uuid} / ext4 defaults,noatime 0 1\n");
    if let Some(esp) = &parts.esp {
        let esp_uuid = blkid_uuid(esp)?;
        // Mounted when something uses it (GRUB and kernel updates), not
        // during boot: no fsck + mount on the way to the login prompt.
        fstab.push_str(&format!(
            "UUID={esp_uuid} /boot/efi vfat umask=0077,noauto,x-systemd.automount,x-systemd.idle-timeout=60 0 2\n"
        ));
    }
    if let Some(swap) = &parts.swap {
        let swap_uuid = blkid_uuid(swap)?;
        // nofail: a swap partition that is gone never holds the boot.
        fstab.push_str(&format!("UUID={swap_uuid} none swap sw,nofail 0 0\n"));
    }
    std::fs::write(root.join("etc/fstab"), fstab)?;
    Ok(())
}

/// Console keymap: the login prompt stays US (console-setup's
/// /etc/default/keyboard); the chosen layout goes to /etc/zyvon/keymap,
/// which zyvon-kb loads from PAM after each console login.
fn write_keymap(root: &Path, keymap: &str) -> io::Result<()> {
    let keymap = keymap.trim();
    if keymap.is_empty() {
        return Ok(());
    }
    // Debian's console-setup ships /etc/vconsole.conf as a symlink to
    // /etc/default/keyboard; replace it with a real file or the keyboard
    // write below would clobber the KEYMAP we just set.
    let vconsole = root.join("etc/vconsole.conf");
    if let Ok(meta) = std::fs::symlink_metadata(&vconsole)
        && meta.file_type().is_symlink()
    {
        let _ = std::fs::remove_file(&vconsole);
    }
    // The LOGIN console stays on US/POSIX (predictable, dead-key-free) so the
    // password prompt can never be scrambled by a regional layout. The user's
    // chosen layout is applied AFTER login (zyvon-kb, run by PAM), so a
    // mismatch can't lock them out at the password prompt.
    std::fs::write(
        &vconsole,
        // zyvon16 has the braille cells the logo is drawn with.
        "KEYMAP=us\nFONT=zyvon16\n",
    )?;
    // Record the user's chosen layout as the post-login default.
    std::fs::create_dir_all(root.join("etc/zyvon"))?;
    std::fs::write(
        root.join("etc/zyvon/keymap"),
        format!("{keymap}\n"),
    )?;
    let keyboard = "XKBMODEL=\"pc105\"\nXKBLAYOUT=\"us\"\nXKBVARIANT=\"\"\nXKBOPTIONS=\"\"\n".to_string();
    std::fs::write(root.join("etc/default/keyboard"), keyboard)?;
    // Regenerate console-setup's cached keymap so keyboard-setup.service
    // loads the US layout at boot (consistent with the login console above).
    // --save-only: /dev is bind-mounted, and a plain --save would also load
    // the keymap and the 8x16 font on the installer's own console.
    run(
        "chroot",
        &[
            root.to_str().unwrap_or(""),
            "/bin/sh",
            "-c",
            "command -v setupcon >/dev/null 2>&1 && DEBIAN_FRONTEND=noninteractive setupcon --force --save-only 2>/dev/null || true",
        ],
    )?;
    // Also stop Debian's tmpfiles rule (usr/lib/tmpfiles.d/debian.conf) from
    // re-symlinking /etc/vconsole.conf to /etc/default/keyboard at boot; an
    // /etc/tmpfiles.d file with the SAME name shadows it entirely. Keep
    // Debian's other rules and keep vconsole.conf a real KEYMAP= file.
    std::fs::create_dir_all(root.join("etc/tmpfiles.d"))?;
    std::fs::write(
        root.join("etc/tmpfiles.d/debian.conf"),
        "# zyvon: shadows Debian's debian.conf — keeps the console keymap\n\
             # instead of re-symlinking /etc/vconsole.conf to default/keyboard.\n\
             L /run/shm - - - - /dev/shm\n\
             d /run/sendsigs.omit.d 0755 root root -\n\
             d /run/lock 1777 root root -\n\
             L+ /etc/mtab - - - - ../proc/self/mounts\n\
             L+ /etc/default/locale - - - - ../locale.conf\n\
             f /etc/vconsole.conf 0644 root root - KEYMAP=us\\nFONT=zyvon16\\n\n",
    )?;
    Ok(())
}

/// Set the system timezone via /etc/localtime symlink + /etc/timezone.
fn write_timezone(root: &Path, tz: &str) -> io::Result<()> {
    let tz = tz.trim();
    if tz.is_empty() {
        return Ok(());
    }
    let zoneinfo = root.join("usr/share/zoneinfo").join(tz);
    if !zoneinfo.exists() {
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open("/tmp/zyvon-install.log")
            .and_then(|mut f| {
                use std::io::Write;
                writeln!(f, "warning: unknown timezone {tz} - keeping UTC")
            });
        return Ok(());
    }
    let _ = std::fs::remove_file(root.join("etc/localtime"));
    std::os::unix::fs::symlink(format!("/usr/share/zoneinfo/{tz}"), root.join("etc/localtime"))?;
    std::fs::write(root.join("etc/timezone"), format!("{tz}\n"))?;
    Ok(())
}

/// Enable sshd on the installed system, fully offline: systemd enables a
/// unit by dropping a symlink into multi-user.target.wants — do that
/// directly instead of running systemctl inside the chroot. The host-key
/// generator is enabled alongside ssh.service (its unit name differs
/// between Debian releases: ssh-keygen.service / sshd-keygen.service) AND
/// the keys are generated right here: the target already has a machine-id
/// (enrollment), so the generator's ConditionFirstBoot would never fire.
fn enable_sshd(root: &Path) {
    let wants = root.join("etc/systemd/system/multi-user.target.wants");
    let _ = std::fs::create_dir_all(&wants);
    for unit in [
        "ssh.service",
        "ssh-keygen.service",
        "sshd-keygen.service",
    ] {
        let src = root.join("lib/systemd/system").join(unit);
        let link = wants.join(unit);
        if src.exists() && !link.exists() {
            // Absolute target: resolves against the installed system's /.
            let _ = std::os::unix::fs::symlink(format!("/lib/systemd/system/{unit}"), &link);
        }
    }
    // Generate the host keys now (first-boot conditions can't be relied
    // on — the machine-id is already written for enrollment).
    let _ = run(
        "chroot",
        &[root.to_str().unwrap_or(""), "/usr/bin/ssh-keygen", "-A"],
    );
}

/// Files that belong to the live session only. zyvon-live.conf stops SSH
/// password logins for the live account (its password is published); the
/// installed system has the user's own account and password instead.
const LIVE_ONLY_FILES: &[&str] = &["etc/ssh/sshd_config.d/zyvon-live.conf"];

fn remove_live_only_files(root: &Path) {
    for f in LIVE_ONLY_FILES {
        let _ = std::fs::remove_file(root.join(f));
    }
}

/// Turn sshd off on the target the way `systemctl disable ssh` does: remove
/// the links that start it. (Debian's upgrade scripts see the missing links
/// and keep it off.)
fn disable_sshd(root: &Path) {
    let sys = root.join("etc/systemd/system");
    for link in [
        "multi-user.target.wants/ssh.service",
        "sockets.target.wants/ssh.socket",
        "sshd.service",
    ] {
        let p = sys.join(link);
        if p.is_symlink() {
            let _ = std::fs::remove_file(&p);
        }
    }
}

/// Is there a real serial chip at ttyS0 (servers, IPMI, VMs)? On most PCs
/// the kernel lists the port as "uart:unknown": nothing is there.
fn has_serial_port() -> bool {
    match std::fs::read_to_string("/proc/tty/driver/serial") {
        Ok(t) => t
            .lines()
            .any(|l| l.starts_with("0:") && !l.contains("uart:unknown")),
        // Cannot tell: keep the serial console.
        Err(_) => true,
    }
}

/// Enable the serial console on the installed system where the machine has
/// one (servers, IPMI/headless/VPS consoles, VMs), alongside the screen.
/// PCs without a serial port get only the screen: GRUB then skips its
/// serial terminal and the kernel its serial console.
fn enable_serial_console(root: &Path) -> io::Result<()> {
    let grub_defaults = root.join("etc/default/grub");
    let mut content = std::fs::read_to_string(&grub_defaults).unwrap_or_default();

    fn ensure(content: &mut String, key: &str, value: &str) {
        let line = format!("{key}=\"{value}\"");
        let mut found = false;
        let mut out = String::new();
        for l in content.lines() {
            let trimmed = l.trim_start();
            let matched = trimmed.starts_with(key) && !trimmed.starts_with(&format!("{key}_"));
            if matched && !found {
                out.push_str(&line);
                out.push('\n');
                found = true;
            } else {
                out.push_str(l);
                out.push('\n');
            }
        }
        if !found {
            out.push_str(&line);
            out.push('\n');
        }
        *content = out;
    }

    if has_serial_port() {
        ensure(
            &mut content,
            "GRUB_CMDLINE_LINUX",
            // The LAST console= is /dev/console (emergency shell, boot status),
            // so the screen goes last; ttyS0 still gets kernel messages and a
            // login prompt.
            "console=ttyS0,115200 console=tty0",
        );
        ensure(&mut content, "GRUB_TERMINAL", "console serial");
        ensure(
            &mut content,
            "GRUB_SERIAL_COMMAND",
            "serial --speed=115200 --unit=0 --word=8 --parity=no --stop=1",
        );
    } else {
        // Text console: no graphics mode switch before Linux starts.
        ensure(&mut content, "GRUB_TERMINAL", "console");
    }
    // Branding: the menu title must say zyvon OS, never a Debian-era
    // default left over from an older live medium's /etc/default/grub.
    ensure(&mut content, "GRUB_DISTRIBUTOR", "zyvon OS");

    std::fs::write(&grub_defaults, content)?;
    Ok(())
}

fn blkid_uuid(dev: &str) -> io::Result<String> {
    let out = run("blkid", &["-s", "UUID", "-o", "value", dev])?;
    let uuid = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if uuid.is_empty() {
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("no UUID for {dev}")));
    }
    Ok(uuid)
}

/// The shell new user accounts get, per edition (the live system knows its
/// edition from os-release): 4 -> fish, 1/2/3 -> bash. Falls back to bash
/// when the edition is unknown.
fn edition_shell() -> &'static str {
    let ok4 = std::fs::read_to_string("/etc/os-release")
        .map(|t| t.lines().any(|l| l.trim() == "VARIANT_ID=edition-4"))
        .unwrap_or(false);
    if ok4 {
        return "/usr/bin/fish";
    }
    "/bin/bash"
}

/// Every setting that could make the install fail half-way, checked before
/// the disk is touched. `live_root` holds the time zone files the target
/// gets (the live system: the target is a copy of it).
fn check_options(opts: &InstallOptions, live_root: &Path) -> io::Result<()> {
    let bad = |msg: String| Err(io::Error::new(io::ErrorKind::InvalidInput, msg));
    if !valid_username(&opts.username) {
        return bad(format!(
            "invalid username {:?}: use lowercase letters, digits, _ or -, starting with a letter",
            opts.username
        ));
    }
    if !valid_hostname(&opts.hostname) {
        return bad(format!(
            "invalid hostname {:?}: use letters, digits and -, at most 63 characters",
            opts.hostname
        ));
    }
    if opts.password.is_empty() {
        return bad("the user password must not be empty".to_string());
    }
    // A password anyone can guess must never sit behind sshd: with SSH on
    // (Server edition, --ssh) refuse it, also BEFORE the disk is wiped.
    if opts.ssh
        && let Some(why) = weak_password(&opts.password, &opts.username)
    {
        return bad(format!(
            "SSH is on, so the password must be your own ({why}): set one with --password or in the Password step"
        ));
    }
    let keymap = opts.keymap.trim();
    if !keymap.is_empty() && !valid_keymap(keymap) {
        return bad(format!("invalid keymap {keymap:?}: a name such as us, de, fi or et"));
    }
    let tz = opts.timezone.trim();
    if !tz.is_empty() && !timezone_exists(live_root, tz) {
        return bad(format!("unknown timezone {tz:?}: use a name such as Europe/Tallinn or UTC"));
    }
    Ok(())
}

/// A host name: letters, digits and -, not starting or ending with -, at
/// most 63 characters; dotted names (host.example.com) are made of such
/// parts.
pub fn valid_hostname(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 253
        && h.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
}

/// A console keymap name: "us", "de", "et", "de-latin1", …
pub fn valid_keymap(k: &str) -> bool {
    !k.is_empty()
        && k.len() <= 32
        && k.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// Is `tz` a time zone of `root`'s /usr/share/zoneinfo ("UTC",
/// "Europe/Tallinn", "America/Argentina/Buenos_Aires")? Only plain names,
/// never a path out of that directory, and only real zone files.
pub fn timezone_exists(root: &Path, tz: &str) -> bool {
    use std::io::Read;
    let plain = !tz.is_empty()
        && tz.len() <= 64
        && tz.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part.chars().all(|c| c.is_ascii_alphanumeric() || "_+-".contains(c))
        });
    if !plain {
        return false;
    }
    let mut magic = [0u8; 4];
    std::fs::File::open(root.join("usr/share/zoneinfo").join(tz))
        .and_then(|mut f| f.read_exact(&mut magic))
        .is_ok()
        && &magic == b"TZif"
}

/// Debian's rule for login names (adduser's default NAME_REGEX), lowercase
/// only: a letter or _, then letters, digits, _ or -, at most 32 chars.
pub fn valid_username(u: &str) -> bool {
    let mut cs = u.chars();
    matches!(cs.next(), Some(c) if c.is_ascii_lowercase() || c == '_')
        && u.len() <= 32
        && cs.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
        && u != "root"
}

/// Passwords of the live accounts, current and older. They are published,
/// so they count as known to everyone.
const PRESET_PASSWORDS: &[&str] = &["zyvon", "zyvun", "promptli"];

/// Why *password* is one anyone can guess (empty, a published preset, or
/// the user name), or None when it is the user's own.
pub fn weak_password(password: &str, username: &str) -> Option<&'static str> {
    if password.is_empty() {
        Some("it is empty")
    } else if PRESET_PASSWORDS.iter().any(|p| password.eq_ignore_ascii_case(p)) {
        Some("it is the published preset")
    } else if password.eq_ignore_ascii_case(username) {
        Some("it is the user name")
    } else {
        None
    }
}

/// `chpasswd` inside the target, with "name:password" on stdin (never on a
/// command line, where a quote or `$` in the password would break it).
fn chpasswd(root: &Path, user: &str, password: &str) -> io::Result<()> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new(proc::resolve_cmd("chroot"))
        .args([root.to_str().unwrap_or(""), "chpasswd"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("chpasswd: no stdin"))?
        .write_all(format!("{user}:{password}\n").as_bytes())?;
    let out = child.wait_with_output()?;
    if out.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "chpasswd for {user} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}

fn create_user(
    root: &Path,
    username: &str,
    password: &str,
    root_password: &str,
) -> io::Result<()> {
    if !valid_username(username) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid username {username:?}"),
        ));
    }
    // The shell follows the edition. The name is validated above, so it is
    // safe inside the script; passwords only ever go through stdin.
    let shell = edition_shell();
    // The live image's own account (zyvon, password zyvon, in sudo) was
    // copied along with the rootfs: remove it (and older live names) unless
    // it IS the user's account, so the system has exactly the user created.
    let script = format!(
        "id {u} >/dev/null 2>&1 || useradd -m -s {shell} -G sudo,netdev,video {u}; \
         usermod -s {shell} -aG sudo,netdev,video {u}; \
         for lu in zyvon zyvun promptli; do \
           [ \"$lu\" = {u} ] && continue; \
           id \"$lu\" >/dev/null 2>&1 || continue; \
           userdel -r \"$lu\" 2>/dev/null || userdel \"$lu\"; \
           rm -rf \"/home/$lu\"; \
         done; true",
        u = username
    );
    run("chroot", &[root.to_str().unwrap_or(""), "/bin/sh", "-c", &script])?;
    chpasswd(root, username, password)?;
    if root_password.is_empty() {
        // Lock root (sudo via the primary user only).
        let _ = run("chroot", &[root.to_str().unwrap_or(""), "passwd", "-l", "root"]);
    } else {
        chpasswd(root, "root", root_password)?;
    }
    Ok(())
}

fn install_bootloader(root: &Path, parts: &PartitionResult) -> io::Result<()> {

    // grub-install needs the host's devices inside the target chroot
    // (the static /dev of the fresh root has no /dev/vda etc.).
    let mut mounted: Vec<std::path::PathBuf> = Vec::new();
    for m in ["/dev", "/proc", "/sys"] {
        let dst = root.join(m.trim_start_matches('/'));
        if proc::run("mount", &["--bind", m, dst.to_str().unwrap_or("")]).is_ok() {
            mounted.push(dst);
        }
    }

    // Boot speed, before GRUB is installed: small initramfs, no menu and no
    // wait, the live-USB packages gone, the EFI partition mounted on use
    // (zyvon-boot-tune; it only reads this machine, firmware entries are
    // made below from the live system). Not fatal: the system boots either way.
    let tune = run(
        "chroot",
        &[root.to_str().unwrap_or(""), "/usr/local/sbin/zyvon-boot-tune", "apply", "--quiet"],
    );
    if let Err(e) = &tune {
        install_log(&format!("warning: zyvon-boot-tune apply failed: {e}"));
    }

    let result = match parts.layout {
        PartitionScheme::Efi => {
            // grub-install for EFI uses the chroot; EFI dir mounted at /boot/efi.
            // The firmware entry is NOT made here: efivarfs is not mounted in
            // the chroot, and grub-install would name it "zyvon" (shim's
            // fallback then added a "debian" one). zyvon-boot-tune makes one
            // "zyvon OS" entry below. \EFI\BOOT\BOOTX64.EFI is written too,
            // so a firmware that lost its entries still finds the loader;
            // zyvon-boot-tune removes it where the firmware's menu shows it
            // next to "zyvon OS", once that has booted the PC.
            // GRUB there reads the grub.cfg next to it, and grub-install
            // writes that one only to \EFI\zyvon: without the copy, a disk
            // moved to another PC stopped at the "grub>" prompt.
            let script = "if [ -d /sys/firmware/efi ]; then \
                grub-install --target=x86_64-efi --efi-directory=/boot/efi \
                --bootloader-id=zyvon --force-extra-removable --no-nvram --recheck && \
                { [ ! -d /boot/efi/EFI/BOOT ] || \
                  cp /boot/efi/EFI/zyvon/grub.cfg /boot/efi/EFI/BOOT/grub.cfg || true; }; \
              else \
                grub-install --target=x86_64-efi --efi-directory=/boot/efi \
                --bootloader-id=zyvon --removable --no-nvram --recheck; \
              fi && update-grub";
            run("chroot", &[root.to_str().unwrap_or(""), "/bin/sh", "-c", script])
        }
        PartitionScheme::Bios => {
            let script = format!(
                "grub-install --target=i386-pc --recheck {disk} && update-grub",
                disk = parts.disk
            );
            run("chroot", &[root.to_str().unwrap_or(""), "/bin/sh", "-c", &script])
        }
    };

    // Unmount in reverse order (best-effort).
    for dst in mounted.iter().rev() {
        umount(dst);
    }

    // One firmware boot entry, "zyvon OS", made from the live system (where
    // efivarfs is mounted), first in the boot order; leftovers of earlier
    // installs on partitions that no longer exist go.
    if result.is_ok()
        && matches!(parts.layout, PartitionScheme::Efi)
        && Path::new("/sys/firmware/efi").exists()
    {
        let made = run(
            "/usr/local/sbin/zyvon-boot-tune",
            &["efi", "--install", root.to_str().unwrap_or("")],
        );
        match made {
            Ok(o) => install_log(&String::from_utf8_lossy(&o.stdout)),
            Err(e) => {
                install_log(&format!("warning: zyvon-boot-tune efi failed: {e}"));
                if let Some(esp) = &parts.esp {
                    let disk = parts.disk.as_str();
                    let part: String = esp
                        .chars()
                        .rev()
                        .take_while(|c| c.is_ascii_digit())
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect();
                    let _ = run(
                        "efibootmgr",
                        &["-q", "-c", "-d", disk, "-p", &part, "-L", "zyvon OS", "-l",
                          "\\EFI\\zyvon\\shimx64.efi"],
                    );
                }
            }
        }
    }
    result.map(|_| ())
}

/// Append a line to /tmp/zyvon-install.log (the TUI owns the terminal).
fn install_log(msg: &str) {
    use std::io::Write;
    if msg.trim().is_empty() {
        return;
    }
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("/tmp/zyvon-install.log")
        .and_then(|mut f| writeln!(f, "{}", msg.trim_end()));
}

fn install_updater_files(root: &Path) -> io::Result<()> {
    // Updates are `pkx -Syu` (= pacman -Syu = zyvon-update): apt for the
    // Debian packages, then the zyvon release payload. Debian's own apt
    // timers stay as on any Debian: apt-daily + apt-daily-upgrade are
    // enabled by default; just make sure they aren't masked (in case an
    // earlier build masked them).
    for masked in ["apt-daily.timer", "apt-daily-upgrade.timer"] {
        let p = root.join("etc/systemd/system").join(masked);
        // If it's a symlink to /dev/null (mask), remove it to unmask.
        if let Ok(meta) = std::fs::symlink_metadata(&p)
            && meta.file_type().is_symlink()
        {
            let dst = std::fs::read_link(&p).unwrap_or_default();
            if dst == std::path::Path::new("/dev/null") {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
    Ok(())
}

fn read_machine_id(root: &Path) -> io::Result<String> {
    let p = root.join("etc/machine-id");
    match std::fs::read_to_string(&p) {
        Ok(s) if !s.trim().is_empty() => Ok(s.trim().to_string()),
        _ => {
            // Generate one.
            let id = uuid_simple();
            std::fs::write(&p, &id)?;
            Ok(id)
        }
    }
}

fn uuid_simple() -> String {
    // Avoid extra deps: read from /proc/sys/kernel/random/uuid on the host,
    // then strip dashes. On failure, fall back to a timestamp+pid mix.
    if let Ok(u) = std::fs::read_to_string("/proc/sys/kernel/random/uuid") {
        return u.trim().replace('-', "");
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{now:x}")
}

fn chrono_stamp() -> String {
    proc::run_capture_combined("date", &["-u", "+%Y-%m-%dT%H:%M:%SZ"]).trim().to_string()
}

#[cfg(test)]
mod username_tests {
    use super::*;

    fn opts() -> InstallOptions {
        InstallOptions {
            disk: "vda".to_string(),
            layout: PartitionScheme::Efi,
            swap: true,
            hostname: "zyvon".to_string(),
            username: "zyvon".to_string(),
            password: "zyvon".to_string(),
            root_password: String::new(),
            keymap: "et".to_string(),
            timezone: "Europe/Tallinn".to_string(),
            site_url: String::new(),
            version: "1.42.2".to_string(),
            drivers: Vec::new(),
            ssh: false,
        }
    }

    /// A root with a few zone files (and things that are not zones).
    fn zone_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("zyvon-tz-test-{}-{tag}", std::process::id()));
        let z = root.join("usr/share/zoneinfo");
        std::fs::create_dir_all(z.join("Europe")).unwrap();
        std::fs::create_dir_all(z.join("America/Argentina")).unwrap();
        for f in ["UTC", "Europe/Tallinn", "America/Argentina/Buenos_Aires", "Etc/GMT+2"] {
            std::fs::create_dir_all(z.join(f).parent().unwrap()).unwrap();
            std::fs::write(z.join(f), b"TZif2\0\0\0").unwrap();
        }
        std::fs::write(z.join("zone.tab"), "# not a zone\n").unwrap();
        root
    }

    #[test]
    fn a_mounted_squashfs_is_copied_not_unpacked() {
        let dir = std::env::temp_dir().join(format!("zyvon-live-test-{}", std::process::id()));
        let mounted = dir.join("rootfs/filesystem.squashfs");
        std::fs::create_dir_all(&mounted).unwrap();
        let image = dir.join("medium/filesystem.squashfs");
        std::fs::create_dir_all(image.parent().unwrap()).unwrap();
        std::fs::write(&image, b"hsqs").unwrap();
        assert!(!is_squashfs_image(&mounted));
        assert!(is_squashfs_image(&image));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn host_names() {
        for h in ["zyvon", "web-01", "PC2", "a", "host.example.com", &"a".repeat(63)] {
            assert!(valid_hostname(h), "{h} should be valid");
        }
        for h in ["", "my host", "-a", "a-", "a_b", "a..b", ".a", "ü", &"a".repeat(64), "a;b"] {
            assert!(!valid_hostname(h), "{h:?} should be rejected");
        }
    }

    #[test]
    fn keymaps() {
        for k in ["us", "et", "de-latin1", "fr_CH".to_ascii_lowercase().as_str()] {
            assert!(valid_keymap(k), "{k}");
        }
        for k in ["", "us de", "../x", "US", "de;x"] {
            assert!(!valid_keymap(k), "{k:?}");
        }
    }

    #[test]
    fn time_zones() {
        let root = zone_root("names");
        for tz in ["UTC", "Europe/Tallinn", "America/Argentina/Buenos_Aires", "Etc/GMT+2"] {
            assert!(timezone_exists(&root, tz), "{tz}");
        }
        for tz in ["", "Europe", "Europe/Talinn", "zone.tab", "../../etc/passwd", "/UTC", "Europe//Tallinn", "UTC "] {
            assert!(!timezone_exists(&root, tz), "{tz:?}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn settings_are_checked_before_the_disk_is_touched() {
        let root = zone_root("options");
        assert!(check_options(&opts(), &root).is_ok());
        let with = |f: &dyn Fn(&mut InstallOptions)| {
            let mut o = opts();
            f(&mut o);
            check_options(&o, &root).unwrap_err().to_string()
        };
        assert!(with(&|o| o.hostname = "my host".into()).contains("hostname"));
        assert!(with(&|o| o.password.clear()).contains("password"));
        assert!(with(&|o| o.timezone = "Europe/Talinn".into()).contains("timezone"));
        assert!(with(&|o| o.keymap = "us de".into()).contains("keymap"));
        assert!(with(&|o| o.username = "Root".into()).contains("username"));
        // Empty keymap/timezone keep the defaults.
        let mut o = opts();
        o.keymap.clear();
        o.timezone.clear();
        assert!(check_options(&o, &root).is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn accepts_normal_names() {
        for u in ["ufi", "zyvon", "a", "_svc", "robert-p", "user_2", "abcdefghijklmnopqrstuvwxyz012345"] {
            assert!(valid_username(u), "{u} should be valid");
        }
    }

    #[test]
    fn rejects_bad_names() {
        for u in ["", "root", "Ufi", "1abc", "-abc", "a b", "a'b", "a;rm", "$(x)", "ü", "abcdefghijklmnopqrstuvwxyz0123456"] {
            assert!(!valid_username(u), "{u:?} should be rejected");
        }
    }
}

#[cfg(test)]
mod password_tests {
    use super::{disable_sshd, weak_password};

    #[test]
    fn guessable_passwords_are_weak() {
        for (pw, user) in [
            ("", "ufi"),
            ("zyvon", "zyvon"),
            ("zyvon", "ufi"),
            ("ZyVoN", "ufi"),
            ("zyvun", "ufi"),
            ("promptli", "ufi"),
            ("ufi", "ufi"),
            ("UFI", "ufi"),
        ] {
            assert!(weak_password(pw, user).is_some(), "{pw:?} for {user} should be weak");
        }
    }

    #[test]
    fn own_passwords_are_accepted() {
        for (pw, user) in [("correct horse", "zyvon"), ("zyvon2026!", "ufi"), ("ufi", "zyvon"), (" zyvon ", "ufi")] {
            assert_eq!(weak_password(pw, user), None, "{pw:?} for {user} should be accepted");
        }
    }

    #[test]
    fn disable_sshd_removes_only_the_ssh_links() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!("zyvon-sshd-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let sys = root.join("etc/systemd/system");
        std::fs::create_dir_all(sys.join("multi-user.target.wants")).unwrap();
        std::fs::create_dir_all(sys.join("sockets.target.wants")).unwrap();
        symlink("/usr/lib/systemd/system/ssh.service", sys.join("multi-user.target.wants/ssh.service")).unwrap();
        symlink("/usr/lib/systemd/system/ssh.socket", sys.join("sockets.target.wants/ssh.socket")).unwrap();
        symlink("/usr/lib/systemd/system/ssh.service", sys.join("sshd.service")).unwrap();
        symlink("/usr/lib/systemd/system/gpm.service", sys.join("multi-user.target.wants/gpm.service")).unwrap();

        disable_sshd(&root);

        assert!(!sys.join("multi-user.target.wants/ssh.service").is_symlink());
        assert!(!sys.join("sockets.target.wants/ssh.socket").is_symlink());
        assert!(!sys.join("sshd.service").is_symlink());
        assert!(sys.join("multi-user.target.wants/gpm.service").is_symlink());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn live_only_sshd_dropin_is_removed() {
        use super::remove_live_only_files;
        let root = std::env::temp_dir().join(format!("zyvon-live-sshd-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let d = root.join("etc/ssh/sshd_config.d");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("zyvon-live.conf"), "Match User zyvon\n").unwrap();
        std::fs::write(d.join("50-local.conf"), "Port 2222\n").unwrap();

        remove_live_only_files(&root);

        assert!(!d.join("zyvon-live.conf").exists());
        assert!(d.join("50-local.conf").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
