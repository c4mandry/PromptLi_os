//! In the initramfs: wait for the disk with the system on it, and for
//! nothing else.
//!
//! Debian's initramfs waits until every device of the PC has answered: USB
//! adapters, touchpads, empty SATA ports, a card reader. That can take two
//! seconds after the system's own disk was ready. They are all found again
//! by the real system, which looks for them while it starts everything
//! else.

use crate::sys;
use std::path::{Path, PathBuf};

/// udev removes this file when it has nothing more to do.
const QUEUE: &str = "/run/udev/queue";

/// "UUID=…", "LABEL=…", "/dev/sda2" → the name udev gives the device.
/// None for anything that is not one plain device.
pub fn device(spec: &str) -> Option<PathBuf> {
    let by = |kind: &str, v: &str| (!v.is_empty()).then(|| PathBuf::from(format!("/dev/disk/by-{kind}/{v}")));
    match spec.split_once('=') {
        Some(("UUID", v)) => by("uuid", v),
        Some(("PARTUUID", v)) => by("partuuid", &v.to_lowercase()),
        Some(("LABEL", v)) => by("label", v),
        Some(_) => None,
        None => spec.starts_with("/dev/").then(|| PathBuf::from(spec)),
    }
}

/// 0: the devices are there. 1: the caller has to wait the usual way.
/// ROOT and resume are variables of the initramfs.
pub fn wait() -> i32 {
    let var = |n: &str| std::env::var(n).unwrap_or_default();
    let Some(root) = device(&var("ROOT")) else { return 1 };
    let mut need = vec![root];
    // A hibernated system is on the swap partition: starting without it
    // would throw that away.
    match var("resume").as_str() {
        "" => {}
        r => match device(r) {
            Some(d) => need.push(d),
            None => return 1,
        },
    }
    let start = sys::uptime();
    let mut idle = 0;
    while !need.iter().all(|d| d.exists()) {
        // udev is done and the disk is not there: the usual way knows what
        // to do about that.
        idle = if Path::new(QUEUE).exists() { 0 } else { idle + 1 };
        if (idle > 40 && sys::uptime() - start > 0.4) || sys::uptime() - start > 30.0 {
            return 1;
        }
        sys::sleep_ms(5);
    }
    0
}

/// After `udevadm control --exit`: wait until udev has really gone, with the
/// drivers it was loading. Nothing may work in the initramfs any more when
/// it is deleted. At most a minute, like Debian.
pub fn wait_for_udevs_end() -> i32 {
    let start = sys::uptime();
    while running("udev") {
        if sys::uptime() - start > 60.0 {
            return 1;
        }
        sys::sleep_ms(5);
    }
    0
}

/// Does a program run whose file has `name` in its path? (systemd-udevd is
/// a link to udevadm.)
fn running(name: &str) -> bool {
    std::fs::read_dir("/proc").is_ok_and(|d| {
        d.flatten()
            .filter(|e| e.file_name().to_string_lossy().bytes().all(|b| b.is_ascii_digit()))
            .any(|e| std::fs::read_link(e.path().join("exe")).is_ok_and(|x| x.to_string_lossy().contains(name)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_names() {
        let p = |s: &str| device(s).map(|p| p.display().to_string());
        assert_eq!(p("UUID=4a48c9bb-ba2c").as_deref(), Some("/dev/disk/by-uuid/4a48c9bb-ba2c"));
        assert_eq!(p("PARTUUID=AB-01").as_deref(), Some("/dev/disk/by-partuuid/ab-01"));
        assert_eq!(p("/dev/nvme0n1p3").as_deref(), Some("/dev/nvme0n1p3"));
        assert_eq!(p("ZFS=tank/root"), None);
        assert_eq!(p(""), None);
        assert_eq!(p("UUID="), None);
    }
}
