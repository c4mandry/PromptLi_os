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

/// Read the configured site URL (from install.json via *state*, else the
/// default) so machines enrolled against a custom --site keep updating from
/// that host.
fn site_url(state: Option<&InstallState>) -> String {
    match state {
        Some(s) if !s.site_url.trim().is_empty() => s.site_url.clone(),
        _ => crate::common::DEFAULT_SITE_URL.to_string(),
    }
}

/// Look up the latest zyvon OS version from the website. Returns None when
/// the endpoint is unreachable (offline → never blocks a plain apt update).
fn latest_zyvon_version(state: Option<&InstallState>) -> Option<(String, String)> {
    let current = crate::common::distro_version();
    let edition = current.split('.').next().unwrap_or("1").to_string();
    let manifest = crate::http_client::fetch_latest(&site_url(state), &edition)?;
    let latest = manifest["version"].as_str().map(|s| s.to_string())?;
    Some((latest, current))
}

/// Check whether a newer zyvon release exists than the installed version.
/// EDITION-SAFE: the major version is the edition (1 Fun / 2 Server /
/// 3 Stable / 4 TikTok) — a manifest from a different major must NEVER be
/// applied (it would replace the shell/config with another edition's).
fn newer_release_available(state: Option<&InstallState>) -> Option<(String, String)> {
    let (latest, current) = latest_zyvon_version(state)?;
    if !same_edition(&latest, &current) {
        return None; // different edition — never cross-update
    }
    if crate::common::compare_version(&latest, &current) == std::cmp::Ordering::Greater {
        Some((latest, current))
    } else {
        None
    }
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
        .map(|t| !t.lines().any(|l| l.trim() == "ID=zyvon"))
        .unwrap_or(true);
    if !broken {
        println!("✓ /etc/os-release is already the zyvon one — nothing to fix.");
        return Ok(0);
    }

    // Preferred: the branded guard copy shipped since 1.35.0.
    if std::path::Path::new("/etc/zyvon/zyvon-os-release").is_file() {
        if proc::run("/usr/local/bin/zyvon-os-release-restore", &[]).is_ok() {
            println!("✓ Restored /etc/os-release from the zyvon guard copy.");
            return Ok(0);
        }
    }

    // Fallback for older installs: patch the key fields from the version we
    // detected (profile.d). The edition name is preserved when possible.
    let variant = std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|t| {
            t.lines()
                .find(|l| l.starts_with("VARIANT="))
                .map(|l| l.trim().to_string())
        })
        .unwrap_or_else(|| "VARIANT=\"Fun\"".to_string());
    let pretty = format!("PRETTY_NAME=\"zyvon OS {current} (Fun)\"");
    let content = format!(
        "NAME=\"zyvon OS\"\n{pretty}\nVERSION_ID=\"{current}\"\nVERSION=\"{current} (Fun)\"\nID=zyvon\nID_LIKE=debian\n{variant}\n"
    );
    std::fs::write(osrel, content)?;
    println!("✓ /etc/os-release repaired (version {current}).");
    println!("   Now run:  sudo pkx -Syu");
    Ok(0)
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

    // Count upgradable packages without committing anything.
    let out = proc::run_capture_combined(
        "sh",
        &[
            "-c",
            "apt-get -s upgrade 2>/dev/null | grep -c '^Inst ' || true",
        ],
    );
    let count = out.trim();
    if let Ok(n) = count.parse::<u32>() {
        if n > 0 {
            println!("{n} package(s) can be upgraded. Run `sudo pkx -Syu`.");
        } else {
            println!("zyvon OS is up to date.");
        }
    }

    // Report a newer zyvon release, best-effort (offline → silent).
    if let Some((latest, current)) = newer_release_available(state.as_ref()) {
        println!();
        println!("A newer zyvon OS release is available: {latest} (installed {current}).");
        println!("Run `sudo pkx -Syu` to upgrade.");
    }
    Ok(0)
}

pub fn run_apply(state: Option<InstallState>, _dest: &str) -> io::Result<i32> {
    // 1. apt upgrade first (the base Debian packages).
    println!("Updating zyvon OS (apt-get upgrade) ...");
    let code = run_apt(&["upgrade", "-y"])?;

    // 2. Then the zyvon release layer, if a newer release exists.
    // The manifest is fetched once and reused for both the version check
    // and the payload download, so a manifest swap mid-update can't race.
    let site = site_url(state.as_ref());
    let edition = crate::common::distro_version()
        .split('.')
        .next()
        .unwrap_or("1")
        .to_string();
    let manifest = crate::http_client::fetch_latest(&site, &edition);

    let newer = match manifest.as_ref().and_then(|m| m["version"].as_str()) {
        Some(latest) => {
            let current = crate::common::distro_version();
            // Edition guard: never apply a manifest from another major.
            if same_edition(latest, &current)
                && crate::common::compare_version(latest, &current)
                    == std::cmp::Ordering::Greater
            {
                Some((latest.to_string(), current))
            } else {
                None
            }
        }
        None => None,
    };

    match newer {
        Some((latest, current)) => {
            println!();
            println!("Upgrading zyvon OS {current} -> {latest} ...");
            let r = apply_release(&latest, &site, manifest.as_ref());
            if code == 0 {
                if let Err(e) = r {
                    eprintln!("warning: zyvon release upgrade failed: {e}");
                    eprintln!("       apt packages were updated; run `sudo pkx -Syu` again to retry the release upgrade.");
                    return Ok(0);
                }
                println!("✓ zyvon OS updated to {latest}. Reboot to finish.");
            } else if let Err(e) = r {
                eprintln!("zyvon release upgrade failed: {e}");
            }
        }
        None => {
            // Distinguish "truly up to date" from "the edition guard blocked
            // us because the installed version looks broken" — the latter
            // happens when base-files clobbered /etc/os-release and must
            // never be silent.
            let current = crate::common::distro_version();
            let manifest_ver = manifest
                .as_ref()
                .and_then(|m| m["version"].as_str())
                .unwrap_or("");
            if !manifest_ver.is_empty() && !same_edition(manifest_ver, &current) {
                eprintln!();
                eprintln!("! The installed version reads '{current}', which doesn't match the");
                eprintln!("   {manifest_ver} release edition. /etc/os-release was probably overwritten");
                eprintln!("   by a Debian package (base-files).");
                eprintln!("   Fix it with:  sudo zyvon-update --fix-identity");
            } else if code == 0 {
                println!("✓ zyvon OS updated. Reboot if the kernel was upgraded.");
            }
        }
    }
    Ok(code)
}

/// Apply the new release layer: prefer the small update payload; fall back
/// to the full ISO for releases built before the payload existed.
fn apply_release(
    version: &str,
    site: &str,
    manifest: Option<&serde_json::Value>,
) -> io::Result<()> {
    let has_payload = manifest
        .and_then(|m| m["update_filename"].as_str())
        .map(|f| !f.is_empty())
        .unwrap_or(false);

    if has_payload {
        apply_update_payload(version, site, manifest.unwrap())
    } else {
        apply_from_iso(version, site)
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
        use std::os::unix::fs::MetadataExt;
        // An ISO may still be mounted here after an error.
        let mnt = self.path("mnt");
        if let (Ok(m), Ok(d)) = (std::fs::metadata(&mnt), std::fs::metadata(&self.0))
            && m.dev() != d.dev()
        {
            let _ = proc::run("umount", &[&mnt.to_string_lossy()]);
        }
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Download *url* to *dest* (curl, else wget). Ok only when one of them
/// succeeded: a failed download never leaves a file that gets used.
fn download(url: &str, dest: &Path) -> io::Result<()> {
    let d = dest.to_string_lossy();
    let tries: [(&str, Vec<&str>); 2] = [
        ("curl", vec!["-fL", "--retry", "2", "-o", &d, url]),
        ("wget", vec!["-O", &d, url]),
    ];
    for (cmd, args) in tries {
        if let Ok(o) = std::process::Command::new(proc::resolve_cmd(cmd)).args(&args).output() {
            let mut log = String::from_utf8_lossy(&o.stdout).into_owned();
            log.push_str(&String::from_utf8_lossy(&o.stderr));
            if !log.trim().is_empty() {
                eprintln!("{}", log.trim_end());
            }
            if o.status.success() && dest.is_file() {
                return Ok(());
            }
        }
    }
    Err(io::Error::new(io::ErrorKind::NotFound, format!("download failed: {url}")))
}

fn sha256_of(file: &Path) -> String {
    proc::run("sha256sum", &[&file.to_string_lossy()])
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_string()
        })
        .unwrap_or_default()
}

/// Fast path: download the small tar.zst payload and extract it over `/`.
/// This is what makes a release update take seconds instead of ~18 minutes.
fn apply_update_payload(
    version: &str,
    site: &str,
    manifest: &serde_json::Value,
) -> io::Result<()> {
    let work = WorkDir::new_in(Path::new("/var/tmp"), "zyvon-update")?;
    let tarball = work.path("update.tar.zst");
    let expected_sha = manifest["update_sha256"].as_str().unwrap_or("").to_string();

    println!("Downloading zyvon OS {version} update payload ...");
    // The server serves per-edition payloads: the major version is the
    // edition, and /api/os/update?edition=N reads the matching manifest.
    let edition = crate::common::distro_version()
        .split('.')
        .next()
        .unwrap_or("1")
        .to_string();
    let url = format!("{}/api/os/update?edition={edition}", site);
    download(&url, &tarball).map_err(|e| {
        io::Error::new(io::ErrorKind::NotFound, format!("update payload: {e}"))
    })?;

    // Verify the sha256 when the manifest carries one (corruption guard).
    if !expected_sha.is_empty() {
        let got = sha256_of(&tarball);
        if got != expected_sha {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "update payload sha256 mismatch — download corrupted?",
            ));
        }
        println!("  [✓] sha256 verified");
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
    let out = proc::run_capture_combined(
        "tar",
        &["--zstd", "-xf", &tarball.to_string_lossy(), "-C", "/"],
    );
    if !out.is_empty() {
        eprintln!("{out}");
    }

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

    finish_release_layer();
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

/// Legacy path: download the full ISO and unsquashfs the zyvon-owned
/// paths. Used only when the manifest has no update payload (releases
/// before 1.32.0).
fn apply_from_iso(version: &str, site: &str) -> io::Result<()> {
    let work = WorkDir::new_in(Path::new("/var/tmp"), "zyvon-update")?;
    let iso_file = work.path("zyvon.iso");
    let mnt_dir = work.path("mnt");
    let osrel_dir = work.path("osrel");
    let (iso, mnt, osrel) = (
        iso_file.to_string_lossy(),
        mnt_dir.to_string_lossy(),
        osrel_dir.to_string_lossy(),
    );

    println!("Downloading zyvon OS {version} ISO (no update payload for this release) ...");
    let iso_path = format!("{}/api/os/iso", site);
    download(&iso_path, &iso_file)
        .map_err(|e| io::Error::new(io::ErrorKind::NotFound, format!("ISO: {e}")))?;

    println!("Extracting zyvon layer from ISO ...");
    proc::run_capture_combined("sh", &["-c", &format!("mkdir -p {mnt} && mount -o loop,ro {iso} {mnt} 2>/dev/null || true")]);
    let sq = format!("{mnt}/live/filesystem.squashfs");
    if !std::path::Path::new(&sq).is_file() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "filesystem.squashfs not found in ISO"));
    }

    // Unsquash the zyvon-owned paths into / (overwrites in place).
    // /etc/os-release is handled separately below so the fast/norm mode
    // suffix survives the upgrade.
    let paths = "opt/zyvon etc/fastfetch etc/skel etc/zyvon/bashrc \
                 etc/zyvon/autostart.d \
                 etc/profile.d/zyvon-version.sh etc/profile.d/zyvon-path.sh \
                 etc/zyvon/zyvon-os-release \
                 etc/apt/apt.conf.d/99zyvon-os-release \
                 usr/lib/systemd/system/zyvon-os-release.service \
                 etc/systemd/system/multi-user.target.wants/zyvon-os-release.service \
                 usr/local/bin/pacman \
                 usr/local/bin/zyvon usr/local/bin/zyvon-term usr/local/bin/zyvon-kb \
                 usr/local/bin/zyvon-fast usr/local/bin/zyvon-norm \
                 usr/local/bin/zyvon-v usr/local/bin/zyvon-os-release-restore \
                 usr/local/bin/zyvon-install usr/local/bin/zyvon-update \
                 usr/local/bin/zyvon-getty usr/local/bin/locakhost \
                 usr/local/bin/pkx usr/local/bin/mist usr/share/makedeb/makedeb-rs \
                 boot lib/modules";
    let out = proc::run_capture_combined(
        "sh",
        &["-c", &format!("unsquashfs -f -no-progress -d / {sq} {paths} 2>&1")],
    );
    if !out.is_empty() {
        eprintln!("{out}");
    }

    // Update the version in /etc/os-release while preserving the fast/norm
    // mode suffix (zyvon-fast/norm append it INSIDE the quotes of
    // PRETTY_NAME and VERSION).
    let _ = proc::run_capture_combined(
        "sh",
        &[
            "-c",
            &format!(
                "unsquashfs -f -no-progress -d {osrel} {sq} etc/os-release 2>/dev/null && \
                 MODE=$(sed -n 's/^PRETTY_NAME=\".* \\(fast\\|norm\\)\"$/\\1/p' /etc/os-release | tail -1); \
                 cp -f {osrel}/etc/os-release /etc/os-release; \
                 if [ -n \"$MODE\" ]; then \
                   sed -i -E 's|^(PRETTY_NAME=\"[^\"]*)|\\1 '\"$MODE\"'|; s|^(VERSION=\"[^\"]*)|\\1 '\"$MODE\"'|' /etc/os-release; \
                 fi"
            ),
        ],
    );

    finish_release_layer();

    // The work dir (ISO, mount, os-release copy) is unmounted and removed
    // when `work` is dropped.
    Ok(())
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
    fn edition_guard() {
        assert!(same_edition("1.34.1", "1.40.0"));
        assert!(same_edition("2.0.4", "2.1.0"));
        assert!(!same_edition("1.34.1", "2.0.4"));
        assert!(!same_edition("3.0.0", "4.0.0"));
        assert!(!same_edition("1.0.0", "10.0.0")); // leading digits differ
    }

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
