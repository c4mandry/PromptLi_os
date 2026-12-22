//! The `zyvon-update` command.
//!
//! zyvon OS has two update layers:
//!   1. Debian/apt packages (and AUR via the pacman wrapper) — the base OS.
//!   2. The zyvon release layer (config, scripts, installer, the
//!      OS version string) — shipped inside the ISO and updated from the
//!      website's `/api/os/latest` manifest.
//!
//!   zyvon-update --check   → apt update + report upgradable, AND report
//!                               whether a newer zyvon release exists.
//!   zyvon-update --apply   → apt upgrade, AND (if a newer zyvon
//!                               release exists) download + apply it.
//!
//! Since 1.32.0 the release layer is downloaded as a SMALL tar.zst payload
//! (`/api/os/update`) containing only the zyvon-owned paths — not the
//! full ~1.2 GB ISO. Releases that predate the payload fall back to the
//! ISO path automatically.

use crate::common::InstallState;
use crate::proc;
use std::io;
use std::path::{Path, PathBuf};

fn run_apt(args: &[&str]) -> io::Result<i32> {
    let code = proc::run_streaming("apt-get", args)?;
    Ok(code)
}

/// `apt-get upgrade` arguments. --with-new-pkgs: Debian's kernel packages
/// carry the ABI in their name (linux-image-6.12.122+deb13-amd64), so every
/// kernel update needs a NEW package and plain `apt-get upgrade` keeps
/// linux-image-amd64 back forever (editions 2 and 3 never got a kernel
/// fix). It still never removes anything. No questions in the middle of an
/// update: config files keep the local version, like pkx does.
const APT_UPGRADE: &[&str] = &[
    "-o",
    "Dpkg::Options::=--force-confdef",
    "-o",
    "Dpkg::Options::=--force-confold",
    "upgrade",
    "--with-new-pkgs",
    "-y",
];

/// pkx -Syu and the pacman wrapper run apt-get update + upgrade themselves
/// and then call `zyvon-update --apply` with ZYVON_APT_DONE=1.
fn apt_already_done() -> bool {
    std::env::var_os("ZYVON_APT_DONE").is_some_and(|v| v == "1")
}

fn run_apt_upgrade() -> io::Result<i32> {
    let status = std::process::Command::new(proc::resolve_cmd("apt-get"))
        .env("DEBIAN_FRONTEND", "noninteractive")
        .env("APT_LISTCHANGES_FRONTEND", "none")
        .args(APT_UPGRADE)
        .status()?;
    status
        .code()
        .ok_or_else(|| io::Error::other("apt-get was terminated by a signal"))
}

/// Read the configured site URL (from install.json via *state*, else the
/// default) so machines enrolled against a custom --site keep updating from
/// that host.
fn site_url(state: Option<&InstallState>) -> String {
    match state {
        Some(s) if !s.site_url.trim().is_empty() => s.site_url.clone(),
        _ => crate::common::DEFAULT_SITE_URL.to_string(),
    }
}

/// What the server's manifest means for this machine.
#[derive(Debug, PartialEq)]
enum Offer {
    /// A newer release of this edition.
    Newer(String),
    /// Nothing newer.
    Current,
    /// Another edition's release: never applied. (The major version is the
    /// edition, 1 Fun / 2 Server / 3 Stable / 4 Fast; it would replace the
    /// shell and the config with another edition's.)
    OtherEdition(String),
}

fn judge_offer(latest: &str, current: &str) -> Offer {
    if !same_edition(latest, current) {
        Offer::OtherEdition(latest.to_string())
    } else if crate::common::compare_version(latest, current) == std::cmp::Ordering::Greater {
        Offer::Newer(latest.to_string())
    } else {
        Offer::Current
    }
}

/// Does os-release text say this is zyvon? (Debian's base-files can
/// overwrite it.)
fn is_zyvon_os_release(text: &str) -> bool {
    text.lines().any(|l| l.trim() == "ID=zyvon")
}

/// Is a kernel installed that is newer than this boot?
fn new_kernel_waits() -> bool {
    let up = std::fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|t| t.split('.').next().and_then(|s| s.parse::<u64>().ok()));
    let Some(up) = up else { return false };
    let booted = std::time::SystemTime::now() - std::time::Duration::from_secs(up);
    kernel_since(Path::new("/boot"), booted)
}

fn kernel_since(boot: &Path, booted: std::time::SystemTime) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(entries) = std::fs::read_dir(boot) else { return false };
    let booted = booted
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    // The change time: a package's files keep the time they were built.
    entries.flatten().any(|e| {
        e.file_name().to_string_lossy().starts_with("vmlinuz-")
            && e.metadata().is_ok_and(|m| m.ctime() > booted)
    })
}

/// `zyvon-update --fix-identity` — repair a clobbered /etc/os-release.
/// Debian's base-files can overwrite the zyvon identity (ID/VERSION_ID),
/// which silently bricks the release-update path (wrong edition guard). This
/// restores it: run the shipped restore script when present, otherwise patch
/// os-release from the version recorded in the profile.d file.
pub fn run_fix_identity() -> io::Result<i32> {
    println!("Checking the zyvon OS identity ...");
    let current = crate::common::distro_version();
    println!("Detected version: {current}");

    let osrel = "/etc/os-release";
    let broken = std::fs::read_to_string(osrel)
        .map(|t| !is_zyvon_os_release(&t))
        .unwrap_or(true);
    if !broken {
        println!("✓ /etc/os-release is already the zyvon one — nothing to fix.");
        return Ok(0);
    }

    // Preferred: the branded guard copy shipped since 1.35.0.
    if std::path::Path::new("/etc/zyvon/zyvon-os-release").is_file()
        && proc::run("/usr/local/bin/zyvon-os-release-restore", &[]).is_ok()
    {
        println!("✓ Restored /etc/os-release from the zyvon guard copy.");
        return Ok(0);
    }

    // Fallback for older installs: rebuild the key fields from the version
    // detected (profile.d). Its major number is the edition.
    std::fs::write(osrel, fallback_os_release(&current))?;
    println!("✓ /etc/os-release repaired (version {current}).");
    println!("   Now run:  sudo pkx -Syu");
    Ok(0)
}

/// A minimal zyvon /etc/os-release for `version`. The edition follows the
/// major version (it was always "Fun", and without VARIANT_ID a Server was
/// treated as a desktop: zyvon-boot-tune then dropped its serial console).
fn fallback_os_release(version: &str) -> String {
    let edition = version.split('.').next().unwrap_or("1");
    let name = match edition {
        "2" => "Server",
        "3" => "Stable",
        "4" => "Fast",
        _ => "Fun",
    };
    format!(
        "PRETTY_NAME=\"zyvon OS {version} ({name})\"\nNAME=\"zyvon OS\"\nVERSION_ID=\"{version}\"\n\
         VERSION=\"{version} ({name})\"\nID=zyvon\nID_LIKE=debian\nVARIANT=\"{name}\"\n\
         VARIANT_ID=edition-{edition}\n"
    )
}

pub fn run_check(state: Option<InstallState>) -> io::Result<i32> {
    // Refreshing the package lists needs root; as a normal user the check
    // uses the lists from the last refresh (apt's daily timer keeps them
    // fresh) instead of failing on apt's lock.
    let root = std::fs::read_to_string("/proc/self/status")
        .map(|s| s.lines().any(|l| l.starts_with("Uid:") && l.split_whitespace().nth(2) == Some("0")))
        .unwrap_or(false);
    if root {
        println!("Checking for package updates (apt-get update) ...");
        let code = run_apt(&["update"])?;
        if code != 0 {
            return Ok(code);
        }
    } else {
        println!("Checking for updates (package lists from the last refresh) ...");
    }

    // Count upgradable packages without committing anything (the same
    // upgrade --apply does, new kernel packages included).
    let out = proc::run_capture_combined(
        "sh",
        &[
            "-c",
            "apt-get -s upgrade --with-new-pkgs 2>/dev/null | grep -c '^Inst ' || true",
        ],
    );
    let packages = out.trim().parse::<u32>().unwrap_or(0);
    if packages > 0 {
        println!("{packages} package(s) can be upgraded. Run `sudo pkx -Syu`.");
    }

    let current = crate::common::distro_version();
    let edition = current.split('.').next().unwrap_or("1");
    match crate::http_client::fetch_latest(&site_url(state.as_ref()), edition) {
        Ok(m) => match judge_offer(m["version"].as_str().unwrap_or(""), &current) {
            Offer::Newer(latest) => {
                println!("A newer zyvon OS release is available: {latest} (installed {current}).");
                println!("Run `sudo pkx -Syu` to upgrade.");
            }
            Offer::Current if packages == 0 => println!("zyvon OS is up to date ({current})."),
            _ => {}
        },
        // Offline is no failure of the check of the packages above.
        Err(e) => println!("Could not check for a new zyvon release: {e}."),
    }
    Ok(0)
}

pub fn run_apply(state: Option<InstallState>, _dest: &str) -> io::Result<i32> {
    // 1. apt upgrade first (the base Debian packages), unless pkx or the
    // pacman wrapper ran exactly that just before calling us: they set
    // ZYVON_APT_DONE=1, and a second pass would only repeat the work.
    let code = if apt_already_done() {
        0
    } else {
        println!("Updating zyvon OS (apt-get upgrade) ...");
        run_apt_upgrade()?
    };

    // 2. Then the zyvon release layer, if a newer release exists.
    // The manifest is fetched once and reused for both the version check
    // and the payload download, so a manifest swap mid-update can't race.
    let site = site_url(state.as_ref());
    let current = crate::common::distro_version();
    let edition = current.split('.').next().unwrap_or("1").to_string();
    let manifest = match crate::http_client::fetch_latest(&site, &edition) {
        Ok(m) => m,
        Err(e) => {
            // Never "updated" over a check that did not happen.
            eprintln!("Could not check for a new zyvon release: {e}.");
            if code == 0 {
                eprintln!("The Debian packages are up to date; run `sudo pkx -Syu` again later for zyvon itself.");
            }
            return Ok(if code == 0 { 1 } else { code });
        }
    };

    match judge_offer(manifest["version"].as_str().unwrap_or(""), &current) {
        Offer::Newer(latest) => {
            println!();
            println!("Upgrading zyvon OS {current} -> {latest} ...");
            let r = apply_release(&latest, &site, &manifest);
            if code == 0 {
                if let Err(e) = r {
                    eprintln!("warning: zyvon release upgrade failed: {e}");
                    eprintln!("       apt packages were updated; run `sudo pkx -Syu` again to retry the release upgrade.");
                    // Not 0: pkx and the pacman wrapper report the failed
                    // release layer, and scripts must see it too.
                    return Ok(1);
                }
                println!("✓ zyvon OS updated to {latest}. Reboot to finish.");
            } else if let Err(e) = r {
                eprintln!("zyvon release upgrade failed: {e}");
            }
        }
        Offer::Current => {
            if code == 0 {
                println!("✓ zyvon OS is up to date ({current}).");
                if new_kernel_waits() {
                    println!("  A new kernel is installed: reboot to use it.");
                }
            }
        }
        Offer::OtherEdition(offered) => {
            eprintln!();
            let ours = std::fs::read_to_string("/etc/os-release")
                .map(|t| is_zyvon_os_release(&t))
                .unwrap_or(false);
            if ours {
                eprintln!("! {site} offered zyvon OS {offered}, another edition than the installed {current}.");
                eprintln!("   Nothing was changed. Run `sudo pkx -Syu` again later.");
            } else {
                // base-files clobbered /etc/os-release: must never be silent.
                eprintln!("! The installed version reads '{current}', which doesn't match the");
                eprintln!("   {offered} release edition. /etc/os-release was probably overwritten");
                eprintln!("   by a Debian package (base-files).");
                eprintln!("   Fix it with:  sudo zyvon-update --fix-identity");
            }
            return Ok(if code == 0 { 1 } else { code });
        }
    }
    Ok(code)
}

/// Apply the new release layer from the small update payload.
fn apply_release(
    version: &str,
    site: &str,
    manifest: &serde_json::Value,
) -> io::Result<()> {
    // Releases before 1.32.0 had no payload; nothing that old is offered
    // any more. Never fall back to downloading a whole ISO.
    if manifest["update_filename"].as_str().is_none_or(str::is_empty) {
        return Err(io::Error::other(format!(
            "zyvon OS {version} has no update payload; install it from its ISO"
        )));
    }
    apply_update_payload(version, site, manifest)
}

/// Files of a release payload that say which version is installed. They go
/// in LAST, after everything else is in place and the post-update steps
/// ran: a download or extraction that stops half-way (power cut, full
/// disk) keeps the old version number, so the next `pkx -Syu` applies the
/// release again instead of reporting "up to date" over a half-updated
/// system. (tar used to write them first, and its errors were ignored.)
const VERSION_MARKERS: &[&str] = &[
    "etc/profile.d/zyvon-version.sh",
    "etc/zyvon/zyvon-os-release",
    "etc/os-release",
    "etc/lsb-release",
    "etc/issue",
    "etc/issue.net",
    "etc/motd",
];

/// One entry of `tar -tv`: its type ('-' file, 'd' dir, 'l' symlink, …)
/// and its name as stored in the archive.
#[derive(Debug, Clone, PartialEq)]
struct Member {
    kind: char,
    name: String,
}

/// Parse `LC_ALL=C tar -tv` output:
/// `-rw-r--r-- root/root 13656576 2026-12-21 22:05 boot/vmlinuz-7.3.8-zyvon`.
fn parse_tar_listing(listing: &str) -> Vec<Member> {
    listing
        .lines()
        .filter_map(|line| {
            let kind = line.chars().next()?;
            let mut rest = line;
            // Skip mode, owner, size, date, time.
            for _ in 0..5 {
                rest = rest.trim_start();
                rest = &rest[rest.find(char::is_whitespace)?..];
            }
            let mut name = rest.trim_start().to_string();
            if kind == 'l'
                && let Some(i) = name.find(" -> ")
            {
                name.truncate(i);
            }
            if kind == 'h'
                && let Some(i) = name.find(" link to ")
            {
                name.truncate(i);
            }
            (!name.is_empty()).then_some(Member { kind, name })
        })
        .collect()
}

fn tar_error(what: &str, out: &std::process::Output) -> io::Error {
    let err = String::from_utf8_lossy(&out.stderr);
    let tail: Vec<&str> = err.lines().rev().take(3).collect();
    let tail: Vec<&str> = tail.into_iter().rev().collect();
    io::Error::other(format!("{what}: {}", tail.join(" / ")))
}

fn tar_cmd() -> std::process::Command {
    let mut c = std::process::Command::new(proc::resolve_cmd("tar"));
    c.env("LC_ALL", "C");
    c
}

fn payload_members(tarball: &Path) -> io::Result<Vec<Member>> {
    let out = tar_cmd().args(["--zstd", "-tvf"]).arg(tarball).output()?;
    if !out.status.success() {
        return Err(tar_error("the update payload cannot be read", &out));
    }
    Ok(parse_tar_listing(&String::from_utf8_lossy(&out.stdout)))
}

fn has_member(members: &[Member], name: &str) -> Option<String> {
    members
        .iter()
        .find(|m| m.name == name || m.name.strip_prefix("./") == Some(name))
        .map(|m| m.name.clone())
}

/// The content of one file of the payload, if it has it.
fn payload_text(tarball: &Path, members: &[Member], name: &str) -> Option<String> {
    let stored = has_member(members, name)?;
    let out = tar_cmd().args(["--zstd", "-xOf"]).arg(tarball).arg(&stored).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Is this payload the release the manifest announced, for this edition?
/// The checksum only proves the file arrived as the server sent it; this
/// catches the server sending another edition's or another version's
/// payload (a wrong latest-N.json, a release published mid-update).
fn check_payload(
    version_sh: Option<&str>,
    os_release: Option<&str>,
    expected_version: &str,
    local_edition: Option<&str>,
) -> Result<(), String> {
    let got = version_sh
        .and_then(crate::common::version_from_profile_sh)
        .ok_or("it has no etc/profile.d/zyvon-version.sh (not a zyvon release payload)")?;
    if got != expected_version {
        return Err(format!(
            "it is version {got}, the release manifest announced {expected_version}"
        ));
    }
    let payload_edition = os_release.and_then(crate::common::edition_of_os_release);
    if let (Some(p), Some(l)) = (payload_edition.as_deref(), local_edition)
        && p != l
    {
        return Err(format!("it is for edition {p}, this machine is edition {l}"));
    }
    Ok(())
}

/// Flush written files to the disk: everything for the real root, only the
/// filesystem of `root` otherwise (the tests).
fn sync_disks(root: &Path) {
    let mut c = std::process::Command::new(proc::resolve_cmd("sync"));
    if root != Path::new("/") {
        c.arg("-f").arg(root);
    }
    let _ = c.status();
}

/// Install everything but the version markers. Fails, and changes nothing
/// at all, when tar reports any error: a full disk, a damaged archive, …
fn extract_payload(tarball: &Path, root: &Path) -> io::Result<()> {
    let mut select = vec!["--anchored".to_string()];
    for m in VERSION_MARKERS {
        select.push(format!("--exclude={m}"));
        select.push(format!("--exclude=./{m}"));
    }
    install_staged(tarball, root, &select, "extracting the update payload failed")
}

/// The version markers, last of all.
fn extract_markers(tarball: &Path, root: &Path, members: &[Member]) -> io::Result<()> {
    let present: Vec<String> = VERSION_MARKERS
        .iter()
        .filter_map(|m| has_member(members, m))
        .collect();
    if present.is_empty() {
        return Ok(());
    }
    install_staged(tarball, root, &present, "writing the new version failed")
}

/// Extract into a private directory on the same filesystem as `root`,
/// flush that to the disk, and only then rename each file over the old one.
///
/// Extracting straight over the system is not safe against a power cut:
/// tar unlinks the old file and writes a new one, and ext4 writes the new
/// data up to 30 s later. A power cut in that window left zero-length files
/// (pkx, zyvon-update, /etc/os-release, …: a test VM cut 32 s into an
/// update had 59 of them). A rename is atomic and its data is already on
/// the disk: after a power cut every file is either the old or the new one.
///
/// `select` goes to tar after the archive: excludes, or member names.
fn install_staged(tarball: &Path, root: &Path, select: &[String], what: &str) -> io::Result<()> {
    let stage = stage_dir(root)?;
    let out = tar_cmd()
        .args(["--zstd", "-xf"])
        .arg(tarball)
        .arg("-C")
        .arg(&stage.0)
        .args(select)
        .output()?;
    if !out.status.success() {
        return Err(tar_error(what, &out));
    }
    sync_disks(&stage.0); // the new files are on the disk …
    move_tree(&stage.0, root)?; // … before any old one is replaced
    sync_disks(root); // and the renames are too
    Ok(())
}

const STAGE_PREFIX: &str = ".zyvon-stage";

/// A fresh private staging directory on the filesystem of `root`:
/// root/var/tmp when that is the same filesystem (it is on a normal
/// install), else root itself. Stages a power cut left behind go first.
fn stage_dir(root: &Path) -> io::Result<WorkDir> {
    use std::os::unix::fs::MetadataExt;
    let var_tmp = root.join("var/tmp");
    let base = match (std::fs::metadata(&var_tmp), std::fs::metadata(root)) {
        (Ok(v), Ok(r)) if v.is_dir() && v.dev() == r.dev() => var_tmp,
        _ => root.to_path_buf(),
    };
    remove_stale_stages(&base, std::time::Duration::from_secs(3600));
    WorkDir::new_in(&base, STAGE_PREFIX)
}

/// Remove staging directories older than `age` (left by a power cut or a
/// kill; a running update's own stage is younger). Only real directories
/// owned by this user, never what a symlink points to.
fn remove_stale_stages(base: &Path, age: std::time::Duration) {
    use std::os::unix::fs::MetadataExt;
    let Ok(me) = std::fs::metadata("/proc/self") else { return };
    let Ok(entries) = std::fs::read_dir(base) else { return };
    for e in entries.flatten() {
        if !e.file_name().to_string_lossy().starts_with(&format!("{STAGE_PREFIX}.")) {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(e.path()) else { continue };
        let old = meta
            .modified()
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|d| d > age);
        if meta.is_dir() && meta.uid() == me.uid() && old {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// Move the extracted tree `from` over `to`: directories are created (or
/// kept, like a symlinked /lib), everything else is renamed into place.
fn move_tree(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let src = entry.path();
        let dst = to.join(entry.file_name());
        let meta = std::fs::symlink_metadata(&src)?;
        if !meta.is_dir() {
            place(&src, &dst, &meta)?;
            continue;
        }
        // A directory that exists (also through a symlink, such as
        // /lib -> usr/lib) is kept as it is. (Its mode too: tar creates
        // the parents of /etc/zyvon/bashrc with the umask, and that must
        // never end up on /etc.)
        match std::fs::metadata(&dst) {
            Ok(d) if d.is_dir() => {}
            Ok(_) => {
                return Err(io::Error::other(format!(
                    "{} is in the way of a directory of the update",
                    dst.display()
                )));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                std::fs::create_dir(&dst)?;
                std::os::unix::fs::chown(&dst, Some(meta.uid()), Some(meta.gid()))?;
                std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(meta.mode() & 0o7777))?;
            }
            Err(e) => return Err(e),
        }
        move_tree(&src, &dst)?;
    }
    Ok(())
}

/// Rename one staged file (or symlink) over `dst`. When `dst` is on
/// another filesystem (a separate /boot, say), copy it next to `dst`,
/// flush it, and rename that.
fn place(src: &Path, dst: &Path, meta: &std::fs::Metadata) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let named = |e: io::Error| io::Error::new(e.kind(), format!("{}: {e}", dst.display()));
    match std::fs::rename(src, dst) {
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {}
        Err(e) => return Err(named(e)),
    }
    let name = dst.file_name().unwrap_or_default().to_string_lossy();
    let tmp = dst.with_file_name(format!(".{name}.zyvon-new"));
    let _ = std::fs::remove_file(&tmp);
    let copied = (|| {
        if meta.file_type().is_symlink() {
            std::os::unix::fs::symlink(std::fs::read_link(src)?, &tmp)?;
            std::os::unix::fs::lchown(&tmp, Some(meta.uid()), Some(meta.gid()))?;
        } else if meta.is_file() {
            std::fs::copy(src, &tmp)?; // the data and the mode
            std::os::unix::fs::chown(&tmp, Some(meta.uid()), Some(meta.gid()))?;
            std::fs::File::open(&tmp)?.sync_all()?;
        } else {
            return Err(io::Error::other("not a file or a symlink"));
        }
        std::fs::rename(&tmp, dst)
    })();
    if copied.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    copied.map_err(named)
}

/// Download `url` to `dest` through `dest.part`, so a failed or stopped
/// download never leaves a file that looks complete. curl gives up on a
/// connection that stands still for 45 s and tries three times; wget only
/// when there is no curl (after curl it repeated the whole wait: a stalled
/// server took 8 minutes to report).
fn download(url: &str, dest: &Path) -> io::Result<()> {
    use std::process::Command;
    let part = PathBuf::from(format!("{}.part", dest.display()));
    let _ = std::fs::remove_file(&part);
    let _ = std::fs::remove_file(dest);
    let curl = Command::new(proc::resolve_cmd("curl"))
        .args([
            "-fL",
            "--retry",
            "2",
            "--connect-timeout",
            "20",
            "--speed-limit",
            "1024",
            "--speed-time",
            "45",
            "--progress-bar",
            "-o",
        ])
        .arg(&part)
        .arg(url)
        .status();
    let why = match curl {
        Ok(s) if s.success() => None,
        Ok(s) => Some(curl_reason(s.code())),
        Err(_) => {
            let wget = Command::new(proc::resolve_cmd("wget"))
                .args(["-q", "--show-progress", "--timeout=45", "--tries=3", "-O"])
                .arg(&part)
                .arg(url)
                .status();
            match wget {
                Ok(s) if s.success() => None,
                Ok(_) => Some("wget failed".to_string()),
                Err(_) => Some("there is no curl or wget".to_string()),
            }
        }
    };
    if let Some(why) = why {
        let _ = std::fs::remove_file(&part);
        return Err(io::Error::other(format!("downloading {url} failed: {why}")));
    }
    std::fs::rename(&part, dest)
}

/// curl's exit status in words.
fn curl_reason(code: Option<i32>) -> String {
    match code {
        Some(5..=7) => "the server cannot be reached".to_string(),
        Some(18 | 52 | 56 | 92) => "the connection was cut".to_string(),
        Some(22) => "the server answered with an error".to_string(),
        Some(23) => "the file could not be written (disk full?)".to_string(),
        Some(28) => "the connection stood still".to_string(),
        Some(35 | 51 | 58 | 60) => "no secure connection to the server".to_string(),
        Some(n) => format!("curl error {n}"),
        None => "stopped".to_string(),
    }
}

fn sha256_of(path: &Path) -> io::Result<String> {
    let out = std::process::Command::new(proc::resolve_cmd("sha256sum"))
        .arg(path)
        .output()?;
    if !out.status.success() {
        return Err(io::Error::other("sha256sum failed"));
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase())
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// Free bytes on the filesystem holding `path` (df -P), None if unknown.
fn free_bytes(path: &Path) -> Option<u64> {
    let out = std::process::Command::new(proc::resolve_cmd("df"))
        .args(["-P", "-B1"])
        .arg(path)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines().nth(1)?.split_whitespace().nth(3)?.parse().ok()
}

const MIB: u64 = 1024 * 1024;

/// Room an update of `size` compressed bytes needs: the download in
/// /var/tmp, and on / the unpacked files plus an initramfs for a new
/// kernel (the 1.42/4.7 payloads: 124 MB unpack to 150 MB; the small
/// edition 2/3 ones to at most 2.3x of a few MB). Returns (where, needed,
/// free) for the first place that is short.
fn space_shortfall(
    size: u64,
    var_tmp_free: u64,
    root_free: u64,
    same_fs: bool,
) -> Option<(&'static str, u64, u64)> {
    let need_var = size + 64 * MIB;
    let need_root = size.saturating_mul(2) + 128 * MIB;
    if same_fs {
        let need = need_var + need_root;
        return (root_free < need).then_some(("/", need, root_free));
    }
    if var_tmp_free < need_var {
        return Some(("/var/tmp", need_var, var_tmp_free));
    }
    (root_free < need_root).then_some(("/", need_root, root_free))
}

fn check_free_space(size: u64) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let var_tmp = Path::new("/var/tmp");
    let root = Path::new("/");
    let (Some(var_free), Some(root_free)) = (free_bytes(var_tmp), free_bytes(root)) else {
        return Ok(()); // cannot tell: do not block the update
    };
    let same_fs = match (std::fs::metadata(var_tmp), std::fs::metadata(root)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev(),
        _ => true,
    };
    match space_shortfall(size, var_free, root_free, same_fs) {
        None => Ok(()),
        Some((place, need, free)) => Err(io::Error::other(format!(
            "not enough free disk space on {place}: the update needs {} MB, {} MB are free \
             (sudo pkx clean frees the package cache)",
            need / MIB,
            free / MIB
        ))),
    }
}

/// A fresh private directory under *base* (mode 0700, new name each time),
/// removed again when dropped. Downloads never go to a fixed name in
/// world-writable /var/tmp: any local user could create that file first
/// (root's download then fails and their file is used), or swap it between
/// the sha256 check and the extraction.
struct WorkDir(PathBuf);

impl WorkDir {
    fn new_in(base: &Path, prefix: &str) -> io::Result<WorkDir> {
        use std::os::unix::fs::DirBuilderExt;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        for i in 0..100u32 {
            let dir = base.join(format!("{prefix}.{}.{stamp:x}.{i}", std::process::id()));
            // mkdir fails on anything already there (a symlink too).
            match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => return Ok(WorkDir(dir)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::other("no private work directory could be created"))
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Fast path: download the small tar.zst payload and extract it over `/`.
/// This is what makes a release update take seconds instead of ~18 minutes.
fn apply_update_payload(
    version: &str,
    site: &str,
    manifest: &serde_json::Value,
) -> io::Result<()> {
    // Never extract an unverified archive over / as root: a manifest with
    // no checksum is refused (every release manifest since 1.32 has one).
    let expected_sha = manifest["update_sha256"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if !is_sha256(&expected_sha) {
        return Err(io::Error::other(
            "the release manifest has no checksum for the update payload; not applying it",
        ));
    }
    let size = manifest["update_size_bytes"].as_u64().unwrap_or(0);
    if size > 0 {
        check_free_space(size)?;
    }

    if size > 0 {
        println!("Downloading zyvon OS {version} update payload ({} MB) ...", size.div_ceil(MIB));
    } else {
        println!("Downloading zyvon OS {version} update payload ...");
    }
    // The server serves per-edition payloads: the major version is the
    // edition, and /api/os/update?edition=N reads the matching manifest.
    let edition = crate::common::distro_version()
        .split('.')
        .next()
        .unwrap_or("1")
        .to_string();
    let url = format!("{}/api/os/update?edition={edition}", site.trim_end_matches('/'));
    let work = WorkDir::new_in(Path::new("/var/tmp"), "zyvon-update")?;
    let tarball_path = work.path("update.tar.zst");
    let tarball = tarball_path.as_path();
    download(&url, tarball)?;

    let got = sha256_of(tarball)?;
    if got != expected_sha {
        let _ = std::fs::remove_file(tarball);
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "update payload sha256 mismatch — download corrupted?",
        ));
    }
    println!("  [✓] sha256 verified");

    let members = payload_members(tarball)?;
    let checked = check_payload(
        payload_text(tarball, &members, "etc/profile.d/zyvon-version.sh").as_deref(),
        payload_text(tarball, &members, "etc/os-release").as_deref(),
        version,
        crate::common::local_edition().as_deref(),
    );
    if let Err(why) = checked {
        let _ = std::fs::remove_file(tarball);
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("refusing the update payload: {why}"),
        ));
    }

    // Remember the fast/norm mode BEFORE /etc/os-release gets overwritten.
    let mode = proc::run_capture_combined(
        "sh",
        &[
            "-c",
            "sed -n 's/^PRETTY_NAME=\".* \\(fast\\|norm\\)\"$/\\1/p' /etc/os-release | tail -1 | tr -d '\\n'",
        ],
    );

    println!("Applying update payload ...");
    if let Err(e) = extract_payload(tarball, Path::new("/")) {
        let _ = std::fs::remove_file(tarball);
        return Err(e);
    }

    finish_release_layer();

    // Only now: the new version number.
    let marked = extract_markers(tarball, Path::new("/"), &members);
    let _ = std::fs::remove_file(tarball);
    marked?;

    // Re-insert the fast/norm suffix INSIDE the quotes (the suffix must
    // never be appended after the closing quote — a shipped bug once).
    let suffix = mode.trim();
    if !suffix.is_empty() {
        let suf = format!(" {suffix}");
        let _ = proc::run_capture_combined(
            "sh",
            &[
                "-c",
                &format!(
                    "sed -i -E 's|^(PRETTY_NAME=\"[^\"]*)|\\1{suf}|; s|^(VERSION=\"[^\"]*)|\\1{suf}|' /etc/os-release"
                ),
            ],
        );
    }
    sync_disks(Path::new("/"));
    Ok(())
}

/// Post-extraction steps shared by the payload and ISO paths: binary
/// permissions, the libalpm symlink + pacman db dirs AUR helpers need, and
/// the initramfs/grub rebuild when the payload carried a newer kernel.
fn finish_release_layer() {
    proc::run_capture_combined(
        "sh",
        &["-c", "chmod +x /usr/local/bin/pacman /usr/local/bin/pkx /usr/local/bin/zyvon* /usr/local/bin/locakhost 2>/dev/null || true; \
                   ALPM=$(find /usr/lib -name 'libalpm.so.*' 2>/dev/null | head -1); \
                   if [ -n \"$ALPM\" ] && [ ! -e \"${ALPM%.so.*}.so\" ] && [ ! -e /usr/lib/x86_64-linux-gnu/libalpm.so ]; then \
                       ln -sf \"$ALPM\" /usr/lib/x86_64-linux-gnu/libalpm.so; \
                   fi; \
                   mkdir -p /var/lib/pacman/local /var/lib/pacman/sync; \
                   [ -x /usr/local/bin/pacman ] && /usr/local/bin/pacman --zyvon-selfheal >/dev/null 2>&1 || true"],
    );
    // ^ the pacman wrapper's selfheal installs the native-AUR integration
    //   (makepkg shim, apt hooks, libalpm local db + zyvon-debian sync repo,
    //   Debian makepkg git.sh fix) on machines updated from older releases.

    // Forced core tools: pkx and zyvon-v must exist after EVERY update.
    // If the payload lacked them (old machine, partial download), warn
    // loudly instead of silently leaving the user without a package manager.
    proc::run_capture_combined(
        "sh",
        &[
            "-c",
            "for t in /usr/local/bin/pkx /usr/local/bin/zyvon-v; do \
                 [ -x \"$t\" ] || echo \"WARNING: $t missing after update\"; \
             done; \
             [ -x /usr/local/bin/zyvon-os-release-restore ] && /usr/local/bin/zyvon-os-release-restore || true",
        ],
    );

    // Kernel updates: when the release layer ships a NEWER kernel than the
    // running one, build its initramfs (the live initrd is live-boot only)
    // and refresh the bootloader so `pacman -Syu` upgrades the kernel too.
    proc::run_capture_combined(
        "sh",
        &[
            "-c",
            "NEWKREL=$(ls /boot/vmlinuz-* 2>/dev/null | sed 's|.*/vmlinuz-||' | sort -V | tail -1); \
             [ -n \"$NEWKREL\" ] && [ \"$NEWKREL\" != \"$(uname -r)\" ] && { \
                 echo \"New kernel $NEWKREL found - building initramfs...\"; \
                 update-initramfs -c -k \"$NEWKREL\" 2>&1 || true; \
                 update-grub 2>&1 || true; \
             } || true",
        ],
    );

    // New/changed unit drop-ins from the payload (sshd host keys): reload,
    // and bring sshd up if it is enabled — it failed on every boot before
    // (no host keys in the image). Open SSH sessions survive a restart.
    proc::run_capture_combined(
        "sh",
        &[
            "-c",
            "systemctl daemon-reload 2>/dev/null; \
             if systemctl is-enabled --quiet ssh 2>/dev/null; then \
                 systemctl reset-failed ssh 2>/dev/null; systemctl restart ssh 2>&1 || true; \
             fi",
        ],
    );

    // Console fixes for machines installed from older media:
    // - every user's ~/.zshrc is a copy of the old /etc/zsh/zshrc, whose
    //   "RED STDERR" block piped stderr through a background loop (output
    //   out of order, no \r in raw mode = diagonal lines). Delete exactly
    //   that block (its marker comment through its closing `fi`).
    // - the console mouse (gpm) was missing on editions 2 and 4.
    // - only critical kernel messages on the console (sysctl payload).
    proc::run_capture_combined(
        "sh",
        &[
            "-c",
            r#"for f in /root/.zshrc /home/*/.zshrc /etc/skel/.zshrc; do
                   [ -f "$f" ] || continue
                   grep -q '^# --- RED STDERR' "$f" || continue
                   sed -i '/^# --- RED STDERR/,/^fi$/d' "$f"
                   echo "removed the stderr filter from $f"
               done
               # (absolute paths: sudo/su can leave /usr/sbin off PATH, and
               # `command -v gpm` then said "missing" on a machine that had it)
               if [ ! -x /usr/sbin/gpm ]; then
                   DEBIAN_FRONTEND=noninteractive apt-get install -y -q \
                       -o Dpkg::Options::=--force-confold gpm 2>&1 | tail -n 2 || true
               fi
               if [ -x /usr/sbin/gpm ]; then
                   systemctl enable gpm >/dev/null 2>&1
                   systemctl restart gpm 2>/dev/null
                   systemctl is-active --quiet gpm \
                       && echo "console mouse: on (move the mouse to show the pointer)" \
                       || echo "WARNING: console mouse (gpm) did not start - run: zyvon-mouse"
               else
                   echo "WARNING: gpm could not be installed - run: zyvon-mouse"
               fi
               sysctl -q -p /etc/sysctl.d/90-zyvon.conf 2>/dev/null
               # Console font with braille (the logo); applied from the next
               # boot, the running console (maybe an SSH session) is left alone.
               if [ -f /usr/share/consolefonts/zyvon16.psf.gz ]; then
                   for f in /etc/vconsole.conf /etc/tmpfiles.d/debian.conf; do
                       [ -f "$f" ] && sed -i 's/FONT=Uni2-Terminus16/FONT=zyvon16/' "$f"
                   done
                   grep -q '^FONT=' /etc/vconsole.conf 2>/dev/null \
                       || echo 'FONT=zyvon16' >> /etc/vconsole.conf
                   if [ -f /etc/default/console-setup ]; then
                       sed -i '/^FONT=/d' /etc/default/console-setup
                       echo 'FONT="zyvon16.psf.gz"' >> /etc/default/console-setup
                       setupcon --force --save-only 2>/dev/null
                   fi
               fi
               true"#,
        ],
    );

    // Shell: zsh (with Oh My Zsh + starship) took ~900 ms to start every
    // shell on editions 1 and 3; bash with /etc/zyvon/bashrc starts in
    // ~15 ms and is already part of every Debian system. Every account on
    // zsh moves to bash, each home's ~/.bashrc loads the zyvon setup, the
    // zsh history is carried over once, then zsh and its add-ons are purged.
    proc::run_capture_combined(
        "sh",
        &[
            "-c",
            r#"ED=$(sed -n 's/^VARIANT_ID=edition-//p' /etc/os-release 2>/dev/null)
               if [ -f /etc/zyvon/bashrc ] && { [ "$ED" = 1 ] || [ "$ED" = 3 ]; }; then
                   for h in /root /home/*; do
                       [ -d "$h" ] || continue
                       # Everything in a home is read and written as its
                       # owner, never as root: a symlink left in a home
                       # would aim root's writes (and the old chown) at any
                       # file, e.g. /etc/shadow or /etc/ld.so.preload.
                       uid=$(stat -c %u "$h"); gid=$(stat -c %g "$h")
                       if [ "$uid" = 0 ]; then
                           [ "$h" = /root ] || continue
                           as=""
                       else
                           as="setpriv --reuid=$uid --regid=$gid --clear-groups --"
                       fi
                       if ! $as grep -qs '/etc/zyvon/bashrc' "$h/.bashrc"; then
                           if $as test -f "$h/.bashrc"; then
                               printf '\n# zyvon OS: shared bash setup (prompt, history, completion)\n[ -f /etc/zyvon/bashrc ] && . /etc/zyvon/bashrc\n' \
                                   | $as tee -a "$h/.bashrc" >/dev/null
                           else
                               $as cp /etc/skel/.bashrc "$h/.bashrc"
                           fi
                       fi
                       if ! $as test -f "$h/.profile" && ! $as test -f "$h/.bash_profile" && [ -f /etc/skel/.profile ]; then
                           $as cp /etc/skel/.profile "$h/.profile"
                       fi
                       if $as test -s "$h/.zsh_history" && ! $as test -s "$h/.bash_history"; then
                           $as cat "$h/.zsh_history" | tr -d '\000' | sed -E 's/^: [0-9]+:[0-9]+;//' \
                               | awk 'length($0) < 4096' | $as tee "$h/.bash_history" >/dev/null
                       fi
                   done
                   dpkg -s bash-completion >/dev/null 2>&1 || \
                       DEBIAN_FRONTEND=noninteractive apt-get install -y -q bash-completion >/dev/null 2>&1
               fi
               awk -F: '$7 ~ /zsh$/ {print $1}' /etc/passwd | while read -r u; do
                   usermod -s /bin/bash "$u" 2>/dev/null && echo "login shell of $u: zsh -> bash"
               done
               sed -i 's|^SHELL=.*zsh$|SHELL=/bin/bash|' /etc/default/useradd 2>/dev/null
               if dpkg -s zsh >/dev/null 2>&1 || [ -d /usr/share/oh-my-zsh ]; then
                   DEBIAN_FRONTEND=noninteractive apt-get purge -y -q zsh zsh-common \
                       zsh-autosuggestions zsh-syntax-highlighting >/dev/null 2>&1
                   rm -rf /usr/share/oh-my-zsh /usr/local/bin/starship /etc/skel/.zshrc
                   echo "removed zsh, Oh My Zsh and starship - bash is the shell now (log out and back in)"
               fi
               true"#,
        ],
    );

    // Edition 4 (Fast): direct boot + hidden GRUB + the hold-a-key recovery
    // window (no-op on other editions). Runs before the update-grub below
    // so the hidden-menu defaults land in the regenerated grub.cfg.
    proc::run_capture_combined(
        "sh",
        &[
            "-c",
            "[ -x /usr/local/bin/zyvon-boot ] || exit 0; \
             systemctl daemon-reload 2>/dev/null; \
             /usr/local/bin/zyvon-boot setup 2>&1 || true",
        ],
    );

    // Boot branding: force GRUB_DISTRIBUTOR to zyvon OS (installs made
    // from older media can carry a baked-in Debian value), drop the
    // " GNU/Linux" suffix 10_linux appends to menu entries, and regenerate
    // grub.cfg so the next boot shows zyvon — never Debian.
    proc::run_capture_combined(
        "sh",
        &[
            "-c",
            r#"GRUBF=/etc/default/grub
               if grep -q '^GRUB_DISTRIBUTOR=' "$GRUBF" 2>/dev/null; then
                   sed -i -E 's|^GRUB_DISTRIBUTOR=.*|GRUB_DISTRIBUTOR="zyvon OS"|' "$GRUBF"
               else
                   echo 'GRUB_DISTRIBUTOR="zyvon OS"' >> "$GRUBF"
               fi
               if [ -f /etc/grub.d/10_linux ]; then
                   sed -i 's|OS="${GRUB_DISTRIBUTOR} GNU/Linux"|OS="${GRUB_DISTRIBUTOR}"|' /etc/grub.d/10_linux
               fi
               update-grub 2>&1 || true"#,
        ],
    );

    // zyvon-migrate also builds added kernel modules (NVIDIA's driver) for a
    // new kernel: minutes in which nothing would be printed.
    if modules_built_here(Path::new("/var/lib/dkms")) {
        println!("Checking the drivers built on this PC (for a new kernel this takes a few minutes) ...");
    }
    // zyvon-migrate (shipped in the payload): removes the old promptli /
    // zyvun names, moves edition 2 from dash to bash, forces the new logo
    // on once, cleans up the old kernel, … It also runs at every boot
    // (zyvon-migrate.service), so machines updated by an OLDER updater
    // get the same result after their reboot.
    let out = proc::run_capture_combined(
        "sh",
        &["-c", "[ -x /usr/local/sbin/zyvon-migrate ] && /usr/local/sbin/zyvon-migrate 2>&1 || true"],
    );
    if !out.trim().is_empty() {
        println!("{}", out.trim_end());
    }
}

/// Does DKMS build modules on this machine (/var/lib/dkms/<name>/<version>)?
fn modules_built_here(dkms: &Path) -> bool {
    let dirs = |p: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(p)
            .map(|d| d.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect())
            .unwrap_or_default()
    };
    dirs(dkms).iter().any(|m| !dirs(m).is_empty())
}

/// Do two version strings belong to the same edition? The major version IS
/// the edition — releases must never cross this boundary.
fn same_edition(a: &str, b: &str) -> bool {
    a.split('.').next().unwrap_or("") == b.split('.').next().unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workdir_is_private_fresh_and_removed() {
        use std::os::unix::fs::PermissionsExt;
        let base = std::env::temp_dir();
        let a = WorkDir::new_in(&base, "zyvon-wd-test").unwrap();
        let b = WorkDir::new_in(&base, "zyvon-wd-test").unwrap();
        assert_ne!(a.0, b.0);
        let meta = std::fs::symlink_metadata(&a.0).unwrap();
        assert!(meta.is_dir());
        assert_eq!(meta.permissions().mode() & 0o777, 0o700);
        std::fs::write(a.path("payload"), "x").unwrap();
        let p = a.0.clone();
        drop(a);
        assert!(!p.exists());
    }

    #[test]
    fn failed_download_is_an_error_even_if_the_file_exists() {
        let w = WorkDir::new_in(&std::env::temp_dir(), "zyvon-dl-test").unwrap();
        let src = w.path("src");
        std::fs::write(&src, "payload").unwrap();
        let dest = w.path("dest");
        // A file already at the destination (planted, or an old one) must
        // not count as a download.
        std::fs::write(&dest, "planted").unwrap();
        let missing = format!("file://{}", w.path("missing").display());
        assert!(download(&missing, &dest).is_err());
        let ok = format!("file://{}", src.display());
        assert!(download(&ok, &dest).is_ok());
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "payload");
    }

    #[test]
    fn edition_guard() {
        assert!(same_edition("1.34.1", "1.40.0"));
        assert!(same_edition("2.0.4", "2.1.0"));
        assert!(!same_edition("1.34.1", "2.0.4"));
        assert!(!same_edition("3.0.0", "4.0.0"));
        assert!(!same_edition("1.0.0", "10.0.0")); // leading digits differ
    }

    #[test]
    fn identity_fallback_keeps_the_edition() {
        let server = fallback_os_release("2.6.1");
        assert!(server.contains("VARIANT_ID=edition-2\n"), "{server}");
        assert!(server.contains("PRETTY_NAME=\"zyvon OS 2.6.1 (Server)\""), "{server}");
        assert_eq!(crate::common::edition_of_os_release(&server).as_deref(), Some("2"));
        assert_eq!(crate::common::os_release_value(&server, "VERSION_ID").as_deref(), Some("2.6.1"));
        assert!(fallback_os_release("4.7.1").contains("(Fast)"));
        assert!(fallback_os_release("1.42.1").contains("VARIANT=\"Fun\""));
    }

    #[test]
    fn tar_listing_parsing() {
        let listing = "\
drwxr-xr-x root/root         0 2026-12-21 22:17 etc/\n\
-rw-r--r-- root/root        28 2026-12-21 22:17 etc/profile.d/zyvon-version.sh\n\
lrwxrwxrwx root/root         0 2026-12-21 22:17 etc/systemd/system/multi-user.target.wants/a.service -> /usr/lib/systemd/system/a.service\n\
hrw-r--r-- root/root         0 2026-12-21 22:17 usr/bin/b link to usr/bin/a\n\
-rw-r--r-- root/root  13656576 2026-12-13 22:24 boot/vmlinuz-7.3.8-zyvon\n\
-rw-r--r-- root/root         5 2026-12-13 22:24 opt/zyvon/a file with spaces\n";
        let m = parse_tar_listing(listing);
        let names: Vec<(char, &str)> = m.iter().map(|m| (m.kind, m.name.as_str())).collect();
        assert_eq!(
            names,
            vec![
                ('d', "etc/"),
                ('-', "etc/profile.d/zyvon-version.sh"),
                ('l', "etc/systemd/system/multi-user.target.wants/a.service"),
                ('h', "usr/bin/b"),
                ('-', "boot/vmlinuz-7.3.8-zyvon"),
                ('-', "opt/zyvon/a file with spaces"),
            ]
        );
        assert_eq!(has_member(&m, "boot/vmlinuz-7.3.8-zyvon").as_deref(), Some("boot/vmlinuz-7.3.8-zyvon"));
        let dotted = parse_tar_listing("-rw-r--r-- root/root 1 2026-12-21 22:17 ./etc/os-release\n");
        assert_eq!(has_member(&dotted, "etc/os-release").as_deref(), Some("./etc/os-release"));
        assert_eq!(has_member(&m, "etc/os-release"), None);
    }

    #[test]
    fn dkms_modules_are_noticed() {
        let t = TestDir::new("dkms");
        let d = t.0.join("dkms");
        assert!(!modules_built_here(&d));
        write(&d.join("mok.key"), "x");
        assert!(!modules_built_here(&d));
        write(&d.join("nvidia/620.70.10/source/dkms.conf"), "x");
        assert!(modules_built_here(&d));
    }

    #[test]
    fn offers() {
        assert_eq!(judge_offer("1.43.0", "1.42.1"), Offer::Newer("1.43.0".to_string()));
        assert_eq!(judge_offer("1.43.0", "1.43.0"), Offer::Current);
        assert_eq!(judge_offer("1.42.1", "1.43.0"), Offer::Current);
        assert_eq!(judge_offer("4.8.0", "1.43.0"), Offer::OtherEdition("4.8.0".to_string()));
        assert!(is_zyvon_os_release("NAME=\"zyvon OS\"\nID=zyvon\n"));
        assert!(!is_zyvon_os_release("ID=debian\nID_LIKE=zyvon\n"));
    }

    #[test]
    fn a_kernel_installed_after_the_boot_is_noticed() {
        let t = TestDir::new("kernel");
        let now = std::time::SystemTime::now();
        let hour = std::time::Duration::from_secs(3600);
        assert!(!kernel_since(&t.0, now - hour));
        write(&t.0.join("config-6.12"), "x");
        assert!(!kernel_since(&t.0, now - hour));
        write(&t.0.join("vmlinuz-6.12"), "x");
        assert!(kernel_since(&t.0, now - hour));
        assert!(!kernel_since(&t.0, now + hour));
    }

    #[test]
    fn payload_must_match_the_announced_release() {
        let sh = "export ZYVON_VERSION=4.7.2\n";
        let os4 = "VERSION_ID=\"4.7.2\"\nVARIANT_ID=edition-4\n";
        assert_eq!(check_payload(Some(sh), Some(os4), "4.7.2", Some("4")), Ok(()));
        // Cannot tell the edition (old machine or payload): the version decides.
        assert_eq!(check_payload(Some(sh), Some(os4), "4.7.2", None), Ok(()));
        assert_eq!(check_payload(Some(sh), None, "4.7.2", Some("4")), Ok(()));
        assert!(check_payload(Some(sh), Some(os4), "4.7.3", Some("4")).is_err());
        assert!(check_payload(Some(sh), Some(os4), "4.7.2", Some("1")).is_err());
        assert!(check_payload(None, Some(os4), "4.7.2", Some("4")).is_err());
        assert!(check_payload(Some("PATH=/bin\n"), Some(os4), "4.7.2", Some("4")).is_err());
    }

    #[test]
    fn free_space_needed() {
        let size = 124 * MIB;
        let plenty = 10 * 1024 * MIB;
        assert_eq!(space_shortfall(size, plenty, plenty, false), None);
        assert_eq!(space_shortfall(size, plenty, plenty, true), None);
        // /var/tmp on its own small filesystem.
        let (place, need, free) = space_shortfall(size, 100 * MIB, plenty, false).unwrap();
        assert_eq!((place, need, free), ("/var/tmp", size + 64 * MIB, 100 * MIB));
        // Root nearly full.
        let (place, _, _) = space_shortfall(size, plenty, 300 * MIB, false).unwrap();
        assert_eq!(place, "/");
        // One filesystem: the download and the unpacked files add up.
        assert!(space_shortfall(size, 500 * MIB, 500 * MIB, true).is_some());
        assert!(space_shortfall(size, 500 * MIB, 500 * MIB, false).is_none());
        // A full 4 GB install (about 700 MB free) can still update.
        assert!(space_shortfall(size, 700 * MIB, 700 * MIB, true).is_none());
    }

    #[test]
    fn checksums() {
        assert!(is_sha256(&"a".repeat(64)));
        assert!(!is_sha256(&"a".repeat(63)));
        assert!(!is_sha256(&format!("{}g", "a".repeat(63))));
        assert!(!is_sha256(""));
    }

    /// A scratch directory under $TMPDIR, removed when dropped.
    struct TestDir(PathBuf);
    impl TestDir {
        fn new(tag: &str) -> Self {
            use std::sync::atomic::{AtomicUsize, Ordering};
            static N: AtomicUsize = AtomicUsize::new(0);
            let n = N.fetch_add(1, Ordering::SeqCst);
            let p = std::env::temp_dir()
                .join(format!("zyvon-update-test-{}-{tag}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            TestDir(p)
        }
    }
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    const OLD_SH: &str = "export ZYVON_VERSION=1.42.1\n";
    const NEW_SH: &str = "export ZYVON_VERSION=1.42.2\n";
    const NEW_OS: &str = "VERSION_ID=\"1.42.2\"\nVARIANT_ID=edition-1\n";

    /// A payload laid out like the real ones: the version files come first.
    fn make_payload(dir: &Path) -> PathBuf {
        let src = dir.join("src");
        write(&src.join("etc/profile.d/zyvon-version.sh"), NEW_SH);
        write(&src.join("etc/os-release"), NEW_OS);
        write(&src.join("etc/zyvon/zyvon-os-release"), NEW_OS);
        for m in ["etc/lsb-release", "etc/issue", "etc/issue.net", "etc/motd"] {
            write(&src.join(m), "zyvon OS 1.42.2\n");
        }
        write(&src.join("boot/vmlinuz-7.3.8-zyvon"), &"new kernel\n".repeat(4096));
        write(&src.join("usr/local/bin/pkx"), "new pkx\n");
        write(&src.join("usr/lib/zyvon/new-dir/file"), "in a new directory\n");
        std::os::unix::fs::symlink("pkx", src.join("usr/local/bin/pacman-pkx")).unwrap();
        let tarball = dir.join("payload.tar.zst");
        let out = tar_cmd()
            .args(["--zstd", "-cf"])
            .arg(&tarball)
            .arg("-C")
            .arg(&src)
            .args(VERSION_MARKERS)
            .args(["boot", "usr"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        tarball
    }

    fn make_root(dir: &Path) -> PathBuf {
        let root = dir.join("root");
        for m in VERSION_MARKERS {
            write(&root.join(m), OLD_SH);
        }
        write(&root.join("boot/vmlinuz-7.3.8-zyvon"), "old kernel\n");
        write(&root.join("usr/local/bin/pkx"), "old pkx\n");
        std::fs::create_dir_all(root.join("var/tmp")).unwrap();
        root
    }

    /// Nothing but the system files: no staging directory left anywhere.
    fn assert_no_stage_left(root: &Path) {
        for dir in [root.to_path_buf(), root.join("var/tmp")] {
            let left: Vec<_> = std::fs::read_dir(&dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|n| n.starts_with(STAGE_PREFIX))
                .collect();
            assert!(left.is_empty(), "{left:?} left in {}", dir.display());
        }
    }

    #[test]
    fn version_files_are_written_last() {
        let t = TestDir::new("order");
        let tarball = make_payload(&t.0);
        let root = make_root(&t.0);
        let members = payload_members(&tarball).unwrap();
        assert_eq!(
            payload_text(&tarball, &members, "etc/profile.d/zyvon-version.sh").as_deref(),
            Some(NEW_SH)
        );

        extract_payload(&tarball, &root).unwrap();
        // Everything else is new, the version is still the old one.
        assert_eq!(read(&root.join("usr/local/bin/pkx")), "new pkx\n");
        assert_eq!(read(&root.join("boot/vmlinuz-7.3.8-zyvon")), "new kernel\n".repeat(4096));
        for m in VERSION_MARKERS {
            assert_eq!(read(&root.join(m)), OLD_SH, "{m} written too early");
        }
        // No temporary file left next to the kernel.
        let leftovers: Vec<_> = std::fs::read_dir(root.join("boot"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n != "vmlinuz-7.3.8-zyvon")
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        assert_no_stage_left(&root);

        extract_markers(&tarball, &root, &members).unwrap();
        assert_eq!(read(&root.join("etc/profile.d/zyvon-version.sh")), NEW_SH);
        assert_eq!(read(&root.join("etc/os-release")), NEW_OS);
        assert_eq!(read(&root.join("etc/zyvon/zyvon-os-release")), NEW_OS);
    }

    #[test]
    fn a_damaged_payload_fails_and_keeps_the_old_version() {
        let t = TestDir::new("damaged");
        let tarball = make_payload(&t.0);
        let root = make_root(&t.0);
        // Cut the archive: what a full disk or a stopped download leaves.
        let bytes = std::fs::read(&tarball).unwrap();
        let cut = t.0.join("cut.tar.zst");
        std::fs::write(&cut, &bytes[..bytes.len() / 2]).unwrap();

        assert!(extract_payload(&cut, &root).is_err());
        for m in VERSION_MARKERS {
            assert_eq!(read(&root.join(m)), OLD_SH);
        }
        // Nothing at all was replaced: the files tar did manage to read
        // stayed in the stage, and the stage is gone.
        assert_eq!(read(&root.join("usr/local/bin/pkx")), "old pkx\n");
        assert_eq!(read(&root.join("boot/vmlinuz-7.3.8-zyvon")), "old kernel\n");
        assert_no_stage_left(&root);
        assert!(payload_members(&cut).is_err());
    }

    #[test]
    fn files_are_renamed_into_place_never_rewritten() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let t = TestDir::new("rename");
        let tarball = make_payload(&t.0);
        let root = make_root(&t.0);
        // A hard link keeps the old inode reachable: rewriting the file in
        // place (what leaves it empty after a power cut) would show here.
        let old = t.0.join("old-pkx");
        std::fs::hard_link(root.join("usr/local/bin/pkx"), &old).unwrap();
        let old_ino = std::fs::metadata(&old).unwrap().ino();

        extract_payload(&tarball, &root).unwrap();
        assert_eq!(read(&old), "old pkx\n");
        let new = std::fs::metadata(root.join("usr/local/bin/pkx")).unwrap();
        assert_ne!(new.ino(), old_ino);
        assert_eq!(read(&root.join("usr/local/bin/pkx")), "new pkx\n");
        // New directories, symlinks.
        assert_eq!(read(&root.join("usr/lib/zyvon/new-dir/file")), "in a new directory\n");
        let d = std::fs::metadata(root.join("usr/lib/zyvon/new-dir")).unwrap();
        assert!(d.is_dir());
        let src_dir = std::fs::metadata(t.0.join("src/usr/lib/zyvon/new-dir")).unwrap();
        assert_eq!(d.permissions().mode() & 0o7777, src_dir.permissions().mode() & 0o7777);
        assert_eq!(
            std::fs::read_link(root.join("usr/local/bin/pacman-pkx")).unwrap(),
            Path::new("pkx")
        );
    }

    #[test]
    fn a_symlinked_directory_is_kept() {
        // merged /usr: lib -> usr/lib; payloads carry lib/modules/...
        let t = TestDir::new("symdir");
        let src = t.0.join("src");
        write(&src.join("lib/modules/7.3.8-zyvon/modules.dep"), "new dep\n");
        let tarball = t.0.join("payload.tar.zst");
        let out = tar_cmd()
            .args(["--zstd", "-cf"])
            .arg(&tarball)
            .arg("-C")
            .arg(&src)
            .arg("lib")
            .output()
            .unwrap();
        assert!(out.status.success());
        let root = make_root(&t.0);
        write(&root.join("usr/lib/modules/7.3.8-zyvon/modules.dep"), "old dep\n");
        std::os::unix::fs::symlink("usr/lib", root.join("lib")).unwrap();

        extract_payload(&tarball, &root).unwrap();
        assert!(std::fs::symlink_metadata(root.join("lib")).unwrap().file_type().is_symlink());
        assert_eq!(read(&root.join("usr/lib/modules/7.3.8-zyvon/modules.dep")), "new dep\n");
    }

    #[test]
    fn stale_stages_go_fresh_ones_stay() {
        let t = TestDir::new("stale");
        let base = t.0.join("var/tmp");
        let stale = base.join(format!("{STAGE_PREFIX}.1.ab.0"));
        let fresh = base.join(format!("{STAGE_PREFIX}.2.cd.0"));
        let other = base.join("someone-elses");
        for d in [&stale, &fresh, &other] {
            write(&d.join("usr/local/bin/pkx"), "x");
        }
        let hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(7200);
        std::fs::File::open(&stale).unwrap().set_modified(hour_ago).unwrap();
        std::fs::File::open(&other).unwrap().set_modified(hour_ago).unwrap();

        remove_stale_stages(&base, std::time::Duration::from_secs(3600));
        assert!(!stale.exists());
        assert!(fresh.exists());
        assert!(other.exists());
    }

    #[test]
    fn compare_numeric_not_lexicographic() {
        use crate::common::compare_version;
        assert_eq!(
            compare_version("1.10.0", "1.9.0"),
            std::cmp::Ordering::Greater
        );
        assert_eq!(
            compare_version("1.2.3", "1.2.3"),
            std::cmp::Ordering::Equal
        );
    }
}
