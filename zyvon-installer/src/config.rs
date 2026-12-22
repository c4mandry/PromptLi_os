//! Installer configuration: the fully-resolved values the wizard produces and
//! the install step consumes. This is the single source of truth shared between
//! the interactive TUI and the non-interactive `--<flag>` path.

use crate::disk::PartitionScheme;

/// Everything the installer needs to know about the incoming machine.
#[derive(Debug, Clone)]
pub struct Config {
    /// Target disk name (e.g. "sda", "nvme0n1"). Empty = not chosen yet.
    pub disk: String,
    /// The chosen disk as the user saw it: size, model, what is on it.
    pub disk_info: String,
    /// Partition layout: UEFI/GPT or BIOS/MBR.
    pub layout: PartitionScheme,
    /// Create a swap partition? (auto-sized; skipped on tiny disks)
    pub swap: bool,
    /// Hostname.
    pub hostname: String,
    /// Primary user account name.
    pub username: String,
    /// Primary user password (cleartext; written via chpasswd).
    pub password: String,
    /// Root password (empty = same as user / locked sudo).
    pub root_password: String,
    /// Console keymap (e.g. "et", "us", "fi").
    pub keymap: String,
    /// System timezone (e.g. "Europe/Tallinn").
    pub timezone: String,
    /// Enrollment site URL.
    pub site_url: String,
    /// Drivers to install: the groups on the medium (wifi, bluetooth,
    /// audio: deselected ones are removed) and downloads (nvidia, video, …).
    pub drivers: Vec<String>,
    /// Nobody chose yet: what the hardware needs (see drivers::Found).
    pub drivers_auto: bool,
    /// --drivers all: everything found, also what is only optional.
    pub drivers_all: bool,
    /// Enable sshd on the installed system (server edition default).
    pub ssh: bool,
    /// Set when the interactive TUI has installed the system.
    pub installed: bool,
    /// Why the install the TUI ran failed.
    pub install_error: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        // Server edition (VARIANT_ID=edition-2): sshd on by default — a
        // server image should be reachable immediately after install.
        let server_edition = std::fs::read_to_string("/etc/os-release")
            .map(|t| t.lines().any(|l| l.trim() == "VARIANT_ID=edition-2"))
            .unwrap_or(false);
        // Auto-detect the firmware the live medium booted under.
        // /sys/firmware/efi exists only on a UEFI boot. Defaulting to GPT/EFI
        // on a BIOS-booted medium writes no MBR boot code at all — the
        // installed system would be unbootable. Match the live boot mode.
        let uefi_boot = std::path::Path::new("/sys/firmware/efi").exists();
        Config {
            disk: String::new(),
            disk_info: String::new(),
            layout: if uefi_boot {
                PartitionScheme::Efi
            } else {
                PartitionScheme::Bios
            },
            swap: true,
            hostname: "zyvon".to_string(),
            username: "zyvon".to_string(),
            password: "zyvon".to_string(),
            root_password: String::new(),
            keymap: "us".to_string(),
            timezone: "UTC".to_string(),
            site_url: crate::common::DEFAULT_SITE_URL.to_string(),
            drivers: vec!["wifi".to_string()],
            drivers_auto: true,
            drivers_all: false,
            ssh: server_edition,
            installed: false,
            install_error: None,
        }
    }
}

/// Summary line for a single setting, shown on the review screen and in the
/// side panel of the main menu.
pub fn summary_rows(c: &Config) -> Vec<(String, String)> {
    let layout = match c.layout {
        PartitionScheme::Efi => "UEFI  (GPT: ESP + root)".to_string(),
        PartitionScheme::Bios => "BIOS   (MBR: root [+ swap])".to_string(),
    };
    let swap = if c.swap { "auto-sized (yes)" } else { "none" };
    let root_pw = if c.root_password.is_empty() {
        "disabled (sudo via user)".to_string()
    } else {
        "set".to_string()
    };
    vec![
        (
            "Disk".to_string(),
            if c.disk_info.is_empty() { c.disk.clone() } else { c.disk_info.clone() },
        ),
        ("Partitioning".to_string(), layout),
        ("Swap".to_string(), swap.to_string()),
        ("Hostname".to_string(), c.hostname.clone()),
        ("User".to_string(), c.username.clone()),
        ("Root password".to_string(), root_pw),
        ("Keymap".to_string(), c.keymap.clone()),
        ("Timezone".to_string(), c.timezone.clone()),
        (
            "Drivers".to_string(),
            if c.drivers.is_empty() {
                "none".to_string()
            } else {
                c.drivers.join(", ")
            },
        ),
        ("SSH".to_string(), if c.ssh { "on" } else { "off" }.to_string()),
        ("Update server".to_string(), c.site_url.clone()),
    ]
}
