//! Shared constants and types for the zyvon OS installer + updater.

use serde::{Deserialize, Serialize};

/// Where the live ISO mounts its read-only squashfs filesystem.
/// live-boot exposes the boot medium under /run/live/medium, and the
/// compressed root at /run/live/rootfs (or /lib/live/mount/rootfs).
pub const LIVE_SQUASHFS_PATHS: &[&str] = &[
    "/run/live/medium/live/filesystem.squashfs",
    "/lib/live/mount/medium/live/filesystem.squashfs",
    // Booted with toram=filesystem.squashfs: only that file is copied to
    // RAM, at the root of the medium.
    "/run/live/medium/filesystem.squashfs",
    // The running system's read-only layer, mounted (copied with rsync).
    // /run/live/rootfs itself only holds that mount: rsync -x of it copied
    // an empty directory.
    "/run/live/rootfs/filesystem.squashfs",
    "/run/live/rootfs",
    "/lib/live/mount/rootfs",
];

/// Default website base URL used for enrollment.
pub const DEFAULT_SITE_URL: &str = "https://zyvon.download";

// The running OS version. Looked up in order of authority:
//   1. /etc/profile.d/zyvon-version.sh — written at install time and
//      refreshed by every release payload. Survives a base-files-clobbered
//      os-release and works under sudo.
//   2. /etc/zyvon/zyvon-os-release — the branded guard copy.
//   3. ZYVON_VERSION env (set at login from file 1). Only a fallback: it
//      keeps the version of the moment you logged in, so after an update
//      it is stale until the next login (`--check` then reported the
//      release just installed as new, and a root shell re-applied it).
//   4. /etc/os-release VERSION_ID (clobbered by base-files on upgrade).
// Without this chain, a clobbered os-release made the updater compute an
// edition like "13" from the Debian version — the edition guard then
// blocked ALL updates silently ("pacman -Syu does nothing").

/// Parse `ZYVON_VERSION=<ver>` from a profile.d-style shell file.
pub fn version_from_profile_sh(content: &str) -> Option<String> {
    for line in content.lines() {
        if let Some(v) = line.split("ZYVON_VERSION=").nth(1) {
            let v = v.trim().trim_end_matches(';').trim_matches('"');
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

pub fn distro_version() -> String {
    let read = |p: &str| std::fs::read_to_string(p).ok();
    version_from_sources(
        read("/etc/profile.d/zyvon-version.sh").as_deref(),
        read("/etc/zyvon/zyvon-os-release").as_deref(),
        std::env::var("ZYVON_VERSION").ok().as_deref(),
        read("/etc/os-release").as_deref(),
    )
}

/// The value of `KEY=` in an os-release style file, quotes removed.
pub fn os_release_value(content: &str, key: &str) -> Option<String> {
    content.lines().find_map(|line| {
        let v = line.strip_prefix(key)?.strip_prefix('=')?;
        let v = v.trim().trim_matches('"').trim_matches('\'');
        (!v.is_empty()).then(|| v.to_string())
    })
}

/// The edition number of this machine (VARIANT_ID=edition-N), from the
/// guard copy first: Debian's base-files can overwrite /etc/os-release.
pub fn local_edition() -> Option<String> {
    ["/etc/zyvon/zyvon-os-release", "/etc/os-release"]
        .iter()
        .filter_map(|p| std::fs::read_to_string(p).ok())
        .find_map(|c| edition_of_os_release(&c))
}

/// `N` of `VARIANT_ID=edition-N` in an os-release style file.
pub fn edition_of_os_release(content: &str) -> Option<String> {
    let v = os_release_value(content, "VARIANT_ID")?;
    let n = v.strip_prefix("edition-")?;
    (!n.is_empty() && n.chars().all(|c| c.is_ascii_digit())).then(|| n.to_string())
}

/// The order of authority described above (pure, for the tests).
fn version_from_sources(
    profile_sh: Option<&str>,
    guard_os_release: Option<&str>,
    env: Option<&str>,
    os_release: Option<&str>,
) -> String {
    if let Some(v) = profile_sh.and_then(version_from_profile_sh) {
        return v;
    }
    if let Some(v) = guard_os_release.and_then(|c| os_release_value(c, "VERSION_ID")) {
        return v;
    }
    if let Some(v) = env.map(str::trim).filter(|v| !v.is_empty()) {
        return v.to_string();
    }
    if let Some(v) = os_release.and_then(|c| os_release_value(c, "VERSION_ID")) {
        return v;
    }
    "1.0.0".to_string()
}

/// Compare two dotted `major.minor.patch` version strings.
/// Returns std::cmp::Ordering. Numeric comparison (so 1.10.0 > 1.9.0); any
/// non-numeric segment is treated as 0.
pub fn compare_version(a: &str, b: &str) -> std::cmp::Ordering {
    let parse = |v: &str| -> Vec<u64> {
        v.split('.')
            .map(|p| p.parse::<u64>().unwrap_or(0))
            .collect()
    };
    let va = parse(a);
    let vb = parse(b);
    let n = va.len().max(vb.len());
    for i in 0..n {
        let x = va.get(i).copied().unwrap_or(0);
        let y = vb.get(i).copied().unwrap_or(0);
        if x != y {
            return x.cmp(&y);
        }
    }
    std::cmp::Ordering::Equal
}

/// Machine state written onto the installed system after a successful install.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallState {
    /// zyvon OS version that was installed.
    pub version: String,
    /// Base URL of the website (enrollment callback host).
    pub site_url: String,
    /// Enrollment token issued by the server on registration.
    pub token: String,
    /// Machine identifier (hostname + random machine-id).
    pub machine_id: String,
    /// Install timestamp (RFC3339).
    pub installed_at: String,
}

/// A disk as discovered via lsblk.
#[derive(Debug, Clone)]
pub struct Disk {
    pub name: String,
    pub size_bytes: u64,
    pub model: String,
    pub removable: bool,
    /// How it is attached: "usb", "nvme", "sata", … (empty in most VMs).
    pub tran: String,
    /// What is on it now, e.g. `2 partitions: vfat "EFI", ext4`.
    pub contents: String,
    /// Why it cannot be installed to (in use, read-only, too small).
    pub unusable: Option<String>,
}

impl Disk {
    pub fn usable(&self) -> bool {
        self.unusable.is_none()
    }

    /// "Samsung SSD 980, NVMe" — model and connection, for the disk list.
    pub fn kind(&self) -> String {
        let bus = match self.tran.as_str() {
            "" if self.name.starts_with("vd") => "virtio".to_string(),
            "" if self.name.starts_with("mmcblk") => "SD/eMMC".to_string(),
            "nvme" => "NVMe".to_string(),
            t => t.to_ascii_uppercase(),
        };
        let mut parts: Vec<String> = Vec::new();
        if !self.model.is_empty() {
            parts.push(self.model.clone());
        }
        if !bus.is_empty() {
            parts.push(bus);
        }
        if self.removable && self.tran != "usb" {
            parts.push("removable".to_string());
        }
        parts.join(", ")
    }

    /// "nvme0n1, 476.9 GB, Samsung SSD 980, NVMe — 2 partitions: vfat, ext4"
    pub fn describe(&self) -> String {
        let kind = self.kind();
        let kind = if kind.is_empty() { String::new() } else { format!(", {kind}") };
        format!("{}, {}{kind} — {}", self.name, self.size_human(), self.contents)
    }

    pub fn size_human(&self) -> String {
        let mut v = self.size_bytes as f64;
        let units = ["B", "KB", "MB", "GB", "TB"];
        let mut i = 0;
        while v >= 1024.0 && i < units.len() - 1 {
            v /= 1024.0;
            i += 1;
        }
        if i == 0 {
            format!("{:.0} {}", v, units[i])
        } else {
            format!("{:.1} {}", v, units[i])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_ordering() {
        assert_eq!(compare_version("1.23.0", "1.23.0"), std::cmp::Ordering::Equal);
        assert_eq!(compare_version("1.24.0", "1.23.3"), std::cmp::Ordering::Greater);
        assert_eq!(compare_version("1.9.0", "1.10.0"), std::cmp::Ordering::Less);
        assert_eq!(compare_version("2.0.0", "1.99.99"), std::cmp::Ordering::Greater);
        assert_eq!(compare_version("1.23.3", "1.23.10"), std::cmp::Ordering::Less);
    }

    #[test]
    fn profile_d_version_parsing() {
        assert_eq!(
            version_from_profile_sh("export ZYVON_VERSION=1.35.0\n"),
            Some("1.35.0".to_string())
        );
        assert_eq!(
            version_from_profile_sh("export ZYVON_VERSION=\"2.0.4\";\n"),
            Some("2.0.4".to_string())
        );
        assert_eq!(version_from_profile_sh("export PROMPTLI_VERSION=1.35.0\n"), None);
        assert_eq!(version_from_profile_sh("PATH=/usr/bin\n"), None);
        assert_eq!(version_from_profile_sh("export ZYVON_VERSION=\n"), None);
        assert_eq!(version_from_profile_sh(""), None);
    }

    #[test]
    fn version_file_beats_a_stale_login_env() {
        // Updated to 1.42.1 in this session; the shell still exports 1.42.0.
        let sh = "export ZYVON_VERSION=1.42.1\n";
        assert_eq!(version_from_sources(Some(sh), None, Some("1.42.0"), None), "1.42.1");
        let guard = "NAME=\"zyvon OS\"\nVERSION_ID=\"2.6.1\"\nVARIANT_ID=edition-2\n";
        assert_eq!(version_from_sources(None, Some(guard), Some("2.6.0"), None), "2.6.1");
        // The env only fills in when the files say nothing.
        assert_eq!(version_from_sources(None, None, Some(" 3.6.1 "), None), "3.6.1");
        let debian = "PRETTY_NAME=\"Debian GNU/Linux 13 (trixie)\"\nVERSION_ID=\"13\"\n";
        assert_eq!(version_from_sources(None, None, Some(""), Some(debian)), "13");
        assert_eq!(version_from_sources(None, None, None, None), "1.0.0");
    }

    #[test]
    fn os_release_parsing() {
        let c = "VERSION=\"4.7.1 (Fast) norm\"\nVERSION_ID=\"4.7.1\"\nVARIANT_ID=edition-4\n";
        assert_eq!(os_release_value(c, "VERSION_ID").as_deref(), Some("4.7.1"));
        assert_eq!(os_release_value(c, "VERSION").as_deref(), Some("4.7.1 (Fast) norm"));
        assert_eq!(os_release_value(c, "ID"), None);
    }

    #[test]
    fn edition_from_os_release() {
        let c = "NAME=\"zyvon OS\"\nVERSION_ID=\"4.7.1\"\nVARIANT_ID=edition-4\n";
        assert_eq!(edition_of_os_release(c).as_deref(), Some("4"));
        assert_eq!(edition_of_os_release("VARIANT_ID=\"edition-2\"\n").as_deref(), Some("2"));
        assert_eq!(edition_of_os_release("VARIANT_ID=server\n"), None);
        assert_eq!(edition_of_os_release("VARIANT_ID=edition-\n"), None);
        assert_eq!(edition_of_os_release("ID=debian\nVERSION_ID=\"13\"\n"), None);
    }
}
